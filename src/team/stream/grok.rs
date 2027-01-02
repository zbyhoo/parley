//! Only public text, measured usage and a narrow tool envelope leave this decoder.
use super::{Activity, Stream, identifier};
use crate::team::{Usage, diagnostics, project};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct State {
    calls: HashMap<String, Call>,
    after_tool: bool,
    end: Option<Stop>,
    usage: Option<Usage>,
}

#[derive(Default)]
struct Call {
    name: String,
    kind: String,
    path: Option<String>,
    closed: bool,
    rejected: bool,
}

#[derive(PartialEq)]
enum Stop {
    Done,
    Cancelled,
    OutputLimit,
    Failed(&'static str),
}

const INVALID: &str = "Nieprawidłowy strumień odpowiedzi Groka.";

impl Stream {
    pub(super) fn grok_line(&mut self, a: &mut Activity) {
        if self.partial.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let frame = serde_json::from_slice::<Value>(&self.partial).unwrap_or_default();
        let kind = frame["type"].as_str();
        // Usage may arrive after an error. Keep the failure and never reopen text or tools.
        if !self.error.is_empty() && !matches!(kind, Some("usage" | "end")) {
            return;
        }
        if self.grok_expected.is_none() || self.grok.end.is_some() {
            if self.error.is_empty() {
                self.error = INVALID.into();
            }
            return;
        }
        if let Some(event @ ("text" | "thought" | "usage" | "available_commands")) = kind {
            a.trace.observe(&json!({"type":event}), project::now());
        }
        let (usage, tools) = (a.usage, a.tools);
        let mut chars = 0;
        match kind {
            Some("text") => {
                if let Some(text) = frame["data"].as_str() {
                    if !text.is_empty() && std::mem::take(&mut self.grok.after_tool) {
                        self.answer.clear();
                    }
                    self.answer.push_str(text);
                    chars = text.chars().count();
                    if chars > 0 {
                        a.note("pisze odpowiedź");
                    }
                } else {
                    self.error = INVALID.into();
                }
            }
            Some("tool_call" | "tool_call_update") => {
                self.grok.after_tool |= frame["type"] == "tool_call";
                self.grok_tool(&frame, a);
            }
            Some("usage" | "end") => {
                if frame["type"] == "end" {
                    if frame["sessionId"].as_str() != self.grok_expected.as_deref() {
                        self.changed_session = true;
                        self.error = "Grok nie potwierdził oczekiwanej sesji.".into();
                        return;
                    }
                    self.grok.end = Some(match frame["stopReason"].as_str() {
                        Some("end_turn") => Stop::Done,
                        Some("cancelled") => Stop::Cancelled,
                        Some("max_tokens") => Stop::OutputLimit,
                        Some("max_turns_reached" | "max_turn_requests") => {
                            Stop::Failed("Grok osiągnął limit tur.")
                        }
                        Some("refusal") => Stop::Failed("Grok odmówił odpowiedzi."),
                        Some("hook_blocked") => Stop::Failed("Hook Groka zablokował turę."),
                        Some("hook_stopped") => Stop::Failed("Hook Groka zatrzymał turę."),
                        _ => Stop::Failed("Nieznany powód zakończenia tury Groka."),
                    });
                }
                self.grok.usage = Usage::grok(&frame["usage"]).or(self.grok.usage);
                a.usage = self.grok.usage;
            }
            Some("error") => self.grok_error(&frame),
            None | Some("") => self.error = INVALID.into(),
            // Never inspect thought or available_commands payloads.
            _ => {}
        }
        if usage != a.usage || tools != a.tools {
            a.sample(usage != a.usage);
        }
        a.worked(a.tools.saturating_sub(tools), chars);
    }

    // Only classify error frames. Never echo the provider's raw diagnostic.
    fn grok_error(&mut self, frame: &Value) {
        let message = frame["message"].as_str().unwrap_or_default();
        let code = frame["code"].as_str().unwrap_or_default();
        let text = format!("{code} {message}")
            .to_ascii_lowercase()
            .replace('_', " ");
        let has = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
        self.error = if has(&[
            "not logged in",
            "not authenticated",
            "unauthenticated",
            "unauthorized",
            "authentication required",
            "authentication failed",
            "login required",
            "grok login",
            "no credentials",
            "invalid api key",
        ]) {
            "Grok wymaga zalogowania."
        } else if has(&[
            "usage limit",
            "quota exceeded",
            "insufficient quota",
            "quota exhausted",
            "out of credits",
        ]) {
            self.limit_code = Some("usage_limit");
            "Grok wyczerpał limit użycia."
        } else if has(&["rate limit", "too many requests", "http 429"]) {
            self.limit_code = Some("rate_limit");
            "Grok otrzymał zbyt wiele zapytań."
        } else if has(&[
            "network",
            "connection refused",
            "connection reset",
            "failed to connect",
            "error sending request",
            "timed out",
            "timeout",
            "dns error",
        ]) {
            "Nie udało się połączyć z usługą Groka."
        } else {
            "Grok zgłosił błąd podczas wykonywania zadania."
        }
        .into();
    }

    fn grok_tool(&mut self, v: &Value, a: &mut Activity) {
        let Some(id) = v["toolCallId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096)
        else {
            self.error = INVALID.into();
            return;
        };
        let calls = &mut self.grok.calls;
        if calls.len() >= 4096 && !calls.contains_key(id) {
            self.error = INVALID.into();
            return;
        }
        let call = calls.entry(id.to_owned()).or_default();
        if call.name.is_empty()
            && let Some(name) = v["toolName"].as_str().filter(|n| identifier(n))
        {
            call.name = name.to_owned();
        }
        if call.kind.is_empty()
            && let Some(kind) = v["kind"].as_str().filter(|k| identifier(k))
        {
            call.kind = kind.to_owned();
        }
        let status = v["status"].as_str().filter(|s| {
            matches!(
                *s,
                "pending" | "running" | "in_progress" | "completed" | "failed" | "cancelled"
            )
        });
        let rejected = !call.rejected
            && v["type"] == "tool_call_update"
            && status == Some("failed")
            && v["rawOutput"]["rejected"] == true;
        call.rejected |= rejected;
        if !call.closed {
            call.closed = matches!(status, Some("completed" | "failed" | "cancelled"));
            if let Some(path) = v["locations"][0]["path"].as_str().filter(|s| {
                !s.is_empty()
                    && s.len() <= 512
                    && !s.chars().any(char::is_control)
                    && !s.contains("://")
            }) {
                call.path = Some(diagnostics::clean(path, 512));
                a.file.clone_from(&call.path);
            }
            let mut event = json!({"type":v["type"], "toolCallId":id, "toolName":call.name, "kind":call.kind,"status":status});
            if let Some(path) = &call.path {
                event["locations"] = json!([{"path":path}]);
            }
            a.trace.observe(&event, project::now());
            a.tools = a.trace.total;
            a.note(if call.closed {
                "czeka na model"
            } else {
                "wywołuje narzędzie"
            });
        }
        if rejected {
            let name = if call.name.is_empty() {
                "tool".into()
            } else {
                call.name.clone()
            };
            self.refusal(a, name);
        }
    }

    pub(super) fn grok_eof(&mut self) {
        if self.grok.end.is_none() && self.error.is_empty() {
            self.error = "Brak końcowego zdarzenia Groka.".into();
        }
    }

    // Only attach a session after EOF and process exit. A cancelled conversation
    // can be resumed explicitly, but its partial text cannot delegate work.
    pub(super) fn grok_exit(&mut self, success: bool) {
        if self.error.is_empty() && !self.changed_session && self.grok_expected.is_some() {
            let reason = match self.grok.end {
                Some(Stop::Done) if success && !self.answer.trim().is_empty() => {
                    self.completed = true;
                    self.session = self.grok_expected.clone();
                    return;
                }
                Some(Stop::Cancelled) => {
                    self.terminal_denial = self.denied;
                    if success {
                        self.session = self.grok_expected.clone();
                    }
                    "Grok anulował turę."
                }
                Some(Stop::OutputLimit) => {
                    self.limit_code = Some("output_limit");
                    self.error = "Grok osiągnął limit długości odpowiedzi.".into();
                    return;
                }
                Some(Stop::Failed(message)) => message,
                Some(Stop::Done) if !success => "Proces Groka zakończył się błędem.",
                Some(Stop::Done) => "Grok zakończył turę bez odpowiedzi.",
                None => "Brak końcowego zdarzenia Groka.",
            };
            self.error = reason.into();
        } else if self.error.is_empty() {
            self.error = INVALID.into();
        }
        self.answer.clear();
    }
}

#[cfg(test)]
mod grok_stream {
    use super::*;
    use std::io::Write;

    const ID: &str = "00000000-0000-4000-8000-000000000001";
    fn end(reason: &str) -> Value {
        json!({"type":"end","sessionId":ID,"stopReason":reason})
    }

    fn decode(frames: &[Value], code: i32) -> (Stream, Activity) {
        let mut file = tempfile::tempfile().unwrap();
        let mut s = Stream::default();
        s.expect_grok(ID).unwrap();
        let mut a = Activity::new("test");
        for (i, v) in frames.iter().enumerate() {
            if i != 0 {
                writeln!(file).unwrap();
            }
            write!(file, "{v}").unwrap();
        }
        s.read_from(&file, true, &mut a, Some("grok")).unwrap();
        assert!(s.session.is_none());
        s.check_exit("grok", code == 0);
        (s, a)
    }

    #[test]
    fn split_text_and_eof() -> anyhow::Result<()> {
        let mut file = tempfile::tempfile()?;
        let mut s = Stream::default();
        let mut a = Activity::new("test");
        s.expect_grok(ID)?;
        let bytes = "{\"type\":\"text\",\"data\":\"  żółć\"}\n".as_bytes();
        let at = bytes.iter().position(|b| !b.is_ascii()).unwrap() + 1;
        file.write_all(&bytes[..at])?;
        s.read(&file, false, &mut a)?;
        assert!(s.answer.is_empty());
        file.write_all(&bytes[at..])?;
        writeln!(file, "{}", json!({"type":"thought","data":"hidden"}))?;
        writeln!(
            file,
            "{}",
            json!({"type":"available_commands","data":"hidden"})
        )?;
        writeln!(file, "{}", json!({"type":"text","data":" \n"}))?;
        write!(file, "{}", end("end_turn"))?;
        s.read(&file, true, &mut a)?;
        s.check_exit("grok", true);
        assert!(s.completed);
        assert_eq!(s.session.as_deref(), Some(ID));
        assert_eq!(s.answer, "  żółć \n");
        assert!(!json!(a).to_string().contains("hidden"));
        Ok(())
    }

    #[test]
    fn last_text_after_tool() {
        let mut frames = vec![
            json!({"type":"text","data":"Sprawdzam."}),
            json!({"type":"tool_call","toolCallId":"a"}),
            json!({"type":"text","data":""}),
            end("end_turn"),
        ];
        let (s, _) = decode(&frames, 0);
        assert!(s.completed && s.answer == "Sprawdzam.");
        frames.pop();
        frames.extend([
            json!({"type":"text","data":r#"{"parley":1,"#}),
            json!({"type":"tool_call_update","toolCallId":"a","status":"completed"}),
            json!({"type":"text","data":r#""confirm":"OK?"}"#}),
            end("end_turn"),
        ]);
        let (s, _) = decode(&frames, 0);
        assert!(s.completed);
        assert_eq!(s.answer, r#"{"parley":1,"confirm":"OK?"}"#);
    }

    #[test]
    fn output_limit_is_partial_and_never_completed() {
        let answer = r#"{"parley":1,"answer":"ok","spawn":[{"name":"child","task":"go"}]}"#;
        for code in [0, 1] {
            let (mut s, _) = decode(
                &[json!({"type":"text","data":answer}), end("max_tokens")],
                code,
            );
            assert_eq!(s.failure_code(Some(code)), "output_limit");
            assert_eq!(s.answer, answer);
            assert!(!s.completed && s.session.is_none());
        }
        for (reason, word) in [
            ("refusal", "odmówił"),
            ("hook_blocked", "zablokował"),
            ("hook_stopped", "zatrzymał"),
        ] {
            let (s, _) = decode(&[json!({"type":"text","data":answer}), end(reason)], 1);
            assert!(s.error.contains(word) && !s.completed && s.answer.is_empty());
        }
    }

    #[test]
    fn safe_error_categories() {
        for (message, code, word) in [
            ("Not logged in", "exit_nonzero", "zalogowania"),
            ("Quota exceeded", "usage_limit", "limit użycia"),
            ("Rate limit exceeded", "rate_limit", "wiele zapytań"),
            ("Network error", "exit_nonzero", "połączyć"),
        ] {
            let (mut s, _) = decode(
                &[json!({"type":"error","message":format!("{message}: hidden")})],
                1,
            );
            assert_eq!(s.failure_code(Some(1)), code);
            assert!(s.error.contains(word) && !s.error.contains("hidden"));
        }
        let (s, _) = decode(
            &[
                json!({"type":"text","data":"quota exceeded"}),
                end("end_turn"),
            ],
            0,
        );
        assert!(s.completed && s.limit_code.is_none());
    }

    #[test]
    fn refusal_and_recovery() {
        let update = json!({"type":"tool_call_update","toolCallId":"a\nb","status":"failed","rawOutput":{"rejected":true,"text":"hidden"}});
        let mut frames = vec![
            json!({"type":"tool_call","toolCallId":"a\nb","toolName":"write","rawInput":{"path":"hidden"},"title":"hidden"}),
            json!({"type":"tool_call","toolCallId":"a","toolName":"read_file","locations":[{"path":"src/main.rs","other":"hidden"}]}),
            json!({"type":"tool_call_update","toolCallId":"a","status":"completed","rawOutput":{"text":"rejected: true"}}),
            update.clone(),
            update,
            json!({"type":"text","data":"partial"}),
            end("cancelled"),
        ];
        let (mut s, a) = decode(&frames, 0);
        assert_eq!(s.failure_code(Some(0)), "permission_denied");
        assert_eq!(a.denials, ["write"]);
        assert_eq!(a.file.as_deref(), Some("src/main.rs"));
        assert_eq!(s.grok.calls.len(), 2);
        assert!(s.grok.calls.values().all(|c| c.closed));
        assert_eq!(s.session.as_deref(), Some(ID));
        assert!(s.answer.is_empty() && !s.completed);
        assert!(!json!(a).to_string().contains("hidden"));
        *frames.last_mut().unwrap() = end("end_turn");
        let (s, _) = decode(&frames, 0);
        assert!(s.completed && s.denied && !s.terminal_denial);
        assert_eq!(s.answer, "partial");
        let (s, _) = decode(&frames[..3], 0);
        assert!(!s.denied);
    }

    #[test]
    fn failures_do_not_release_partial_answers() {
        let text = json!({"type":"text","data":"{\"parley\":1,\"answer\":\"partial\"}"});
        for (frames, code, expected) in [
            (vec![text.clone()], 0, "stream_error"),
            (vec![text.clone(), end("cancelled")], 0, "stream_error"),
            (vec![text.clone(), end("unknown")], 0, "stream_error"),
            (
                vec![text.clone(), end("max_turn_requests")],
                0,
                "stream_error",
            ),
            (
                vec![text.clone(), end("max_turns_reached")],
                1,
                "exit_nonzero",
            ),
            (
                vec![text.clone(), end("end_turn"), end("end_turn")],
                0,
                "stream_error",
            ),
            (vec![end("end_turn"), text.clone()], 0, "stream_error"),
            (vec![text.clone(), end("end_turn")], 1, "exit_nonzero"),
            (
                vec![json!({"type":"error","message":"hidden"})],
                1,
                "exit_nonzero",
            ),
            (vec![], 2, "exit_nonzero"),
            (vec![end("end_turn")], 0, "stream_error"),
        ] {
            let (mut s, _) = decode(&frames, code);
            assert_eq!(s.failure_code(Some(code)), expected);
            assert!(!s.completed && s.answer.is_empty() && !s.error.contains("hidden"));
            if code == 2 {
                assert!(s.error.contains("opcje"));
            }
        }
        for id in [
            Value::Null,
            json!("bad"),
            json!("00000000-0000-4000-8000-000000000002"),
        ] {
            let mut last = end("end_turn");
            last["sessionId"] = id;
            let (mut s, _) = decode(&[text.clone(), last], 0);
            assert!(s.changed_session && s.session.is_none() && s.answer.is_empty());
            assert_eq!(s.failure_code(Some(0)), "session_mismatch");
        }
    }

    #[test]
    fn malformed_line_is_fatal() -> anyhow::Result<()> {
        let mut f = tempfile::tempfile()?;
        writeln!(
            f,
            "not json\n{}\n{}",
            json!({"type":"text","data":"partial"}),
            end("end_turn")
        )?;
        let mut s = Stream::default();
        s.expect_grok(ID)?;
        s.read(&f, true, &mut Activity::new("test"))?;
        s.check_exit("grok", true);
        assert_eq!(s.failure_code(Some(0)), "stream_error");
        assert!(s.answer.is_empty() && s.session.is_none());
        Ok(())
    }

    #[test]
    fn progress_resets_silence_without_exposing_payloads() {
        let mut s = Stream::default();
        s.expect_grok(ID).unwrap();
        let mut a = Activity::new("test");
        for kind in ["thought", "text", "usage", "available_commands"] {
            s.partial = json!({"type":kind,"data":"hidden"})
                .to_string()
                .into_bytes();
            std::thread::sleep(std::time::Duration::from_millis(5));
            let start = std::time::Instant::now();
            s.grok_line(&mut a);
            assert!(a.trace.silent() <= start.elapsed(), "{kind}");
        }
        assert_eq!(a.tools, 0);
        assert!(!json!(a).to_string().contains("hidden"));
    }

    #[test]
    fn usage_after_error() {
        let mut last = end("end_turn");
        last["usage"] = json!({"input_tokens":2,"output_tokens":5,"cache_creation_input_tokens":null,"total_tokens":null});
        let mut frames = vec![
            json!({"type":"error","message":"quota exceeded: hidden"}),
            json!({"type":"text","data":"ignored"}),
            json!({"type":"usage","usage":{"input_tokens":2,"cache_read_input_tokens":null}}),
        ];
        for total in [2, 7] {
            let (mut s, a) = decode(&frames, 0);
            assert_eq!(a.usage.unwrap().total, total);
            assert_eq!(s.failure_code(Some(0)), "usage_limit");
            assert!(!s.completed && s.answer.is_empty() && s.session.is_none());
            assert!(!s.error.contains("hidden"));
            frames.push(last.clone());
        }
    }

    #[test]
    fn usage_is_per_turn() {
        let u = json!({"input_tokens":147,"cache_read_input_tokens":14208,"cache_creation_input_tokens":0,"output_tokens":39,"reasoning_tokens":35,"total_tokens":14394});
        let expected = Usage {
            input: 14355,
            cached: 14208,
            output: 39,
            total: 14394,
        };
        for final_usage in [
            u.clone(),
            json!({}),
            json!({"input_tokens":0}),
            json!({"output_tokens":-1}),
        ] {
            let mut last = end("end_turn");
            last["usage"] = final_usage;
            let (_, a) = decode(
                &[
                    json!({"type":"usage","usage":u}),
                    json!({"type":"text","data":"ok"}),
                    last,
                ],
                0,
            );
            assert_eq!(a.usage, Some(expected));
        }
        let mut last = end("end_turn");
        last["usage"] = json!({"input_tokens":2,"cache_creation_input_tokens":3,"output_tokens":1,"total_tokens":8});
        let (_, a) = decode(
            &[
                json!({"type":"usage","usage":u}),
                json!({"type":"text","data":"ok"}),
                last,
            ],
            0,
        );
        assert_eq!(
            a.usage,
            Some(Usage {
                input: 5,
                cached: 0,
                output: 1,
                total: 8
            })
        );
        assert_eq!(
            Usage::grok(
                &json!({"input_tokens":u64::MAX,"cache_read_input_tokens":1,"output_tokens":1})
            )
            .unwrap()
            .total,
            u64::MAX
        );
    }
}
