//! Read incremental JSONL without moving the child's shared file offset.
//! Keep only public tool activity and the final answer. Never forward the
//! transcript, reasoning blocks, prompts, or tool results to the coordinator.
use super::{FailureReason, monitor::Activity};
use anyhow::Result;
use serde_json::Value;
use std::fs::File;
use std::os::unix::fs::FileExt;

#[derive(Default)]
pub(super) struct Stream {
    meter: super::usage::Meter,
    offset: u64,
    partial: Vec<u8>,
    pub session: Option<String>,
    pub answer: String,
    pub error: String,
    pub limit: Option<FailureReason>,
    pub denied: bool,
    pub invalid_session: bool,
    pub session_mismatch: bool,
}

fn limit_reason(code: &str) -> Option<FailureReason> {
    Some(match code {
        "rate_limit" | "rate_limit_error" => FailureReason::RateLimited,
        "timeout" => FailureReason::Timeout,
        "limit"
        | "usage_limit_reached"
        | "max_tokens"
        | "max_output_tokens"
        | "billing_error"
        | "length"
        | "error_max_turns"
        | "error_max_budget_usd" => FailureReason::LimitReached,
        _ => return None,
    })
}

pub(super) fn is_limit(code: &str) -> bool {
    limit_reason(code).is_some()
}

// Inspect only error metadata, never response text, tool arguments or stderr.
// Provider strings are hints for selecting a constant and never become labels.
fn agy_failure(data: &Value) -> Option<FailureReason> {
    let error = &data["error"];
    if data["permission_denied"] == true {
        return Some(FailureReason::PermissionDenied);
    }
    for field in [
        &data["code"],
        &data["status"],
        &data["state"],
        &error["code"],
        &error["status"],
        &error["type"],
        error,
        &error["message"],
        data, // A failed tool can report its error as a string.
    ] {
        if field == 429 {
            return Some(FailureReason::RateLimited);
        }
        if field == 403 {
            return Some(FailureReason::PermissionDenied);
        }
        let Some(raw) = field.as_str() else { continue };
        let code = raw.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        if let Some(reason) = limit_reason(&code) {
            return Some(reason);
        }
        if code == "deadline_exceeded" {
            return Some(FailureReason::Timeout);
        }
        if matches!(
            code.as_str(),
            "denied" | "rejected" | "blocked" | "forbidden" | "403"
        ) || code.contains("permission_denied")
            || code.contains("permission_was_denied")
            || code.contains("tool_denied")
            || code.contains("tool_execution_denied")
            || code.contains("tool_call_denied")
            || code.contains("not_permitted")
        {
            return Some(FailureReason::PermissionDenied);
        }
        if matches!(code.as_str(), "resource_exhausted" | "429")
            || code.contains("rate_limit")
            || code.contains("too_many_requests")
        {
            return Some(FailureReason::RateLimited);
        }
    }
    None
}

pub(super) fn agy_tool_denied(step: &Value) -> bool {
    let info = &step["tool_info"];
    let denied = |data: &Value| agy_failure(data) == Some(FailureReason::PermissionDenied);
    if denied(step) || denied(info) {
        return true;
    }
    // Only failed steps carry error metadata in result/output. Successful
    // tools can return arbitrary text or JSON that looks like a denial.
    matches!(step["state"].as_str(), Some("FAILED" | "ERROR"))
        && [&info["result"], &info["output"], &step["result"]]
            .into_iter()
            .any(denied)
}

fn tool(activity: &mut Activity, name: &str, args: &Value) {
    let path = args["file_path"]
        .as_str()
        .or(args["path"].as_str())
        .unwrap_or("");
    activity.file = (!path.is_empty()).then(|| path.chars().take(512).collect());
    let pattern = args["pattern"].as_str().unwrap_or("");
    let what = match name.to_lowercase().as_str() {
        "read" => format!("czyta {path}"),
        "write" | "write_file" => format!("zapisuje {path}"),
        "edit" | "replace_file_content" => format!("edytuje {path}"),
        "ls" => format!("przegląda {path}"),
        "find" | "glob" => format!("szuka plików {pattern} {path}"),
        "grep" => format!("szuka „{pattern}” {path}"),
        _ => format!("wywołuje {name}"),
    };
    activity.note(&what);
}

impl Stream {
    pub fn read(&mut self, file: &File, finished: bool, a: &mut Activity) -> Result<()> {
        let mut buf = [0; 16384];
        let mut budget = if finished { usize::MAX } else { 1024 * 1024 };
        while budget > 0 {
            let length = budget.min(buf.len());
            let count = file.read_at(&mut buf[..length], self.offset)?;
            if count == 0 {
                break;
            }
            self.offset += count as u64;
            budget -= count;
            for part in buf[..count].split_inclusive(|&byte| byte == b'\n') {
                self.partial.extend_from_slice(part);
                if part.ends_with(b"\n") {
                    self.consume(a);
                }
            }
        }
        if finished && !self.partial.is_empty() {
            self.consume(a);
        }
        Ok(())
    }

    fn consume(&mut self, a: &mut Activity) {
        if let Ok(v) = serde_json::from_slice::<Value>(&self.partial) {
            let (usage, tools) = (a.usage, a.tools);
            self.event(&v, a);
            if usage != a.usage || tools != a.tools {
                a.sample(usage != a.usage);
            }
        }
        self.partial.clear();
        self.partial.shrink_to(16384);
    }

    fn event(&mut self, v: &Value, a: &mut Activity) {
        a.trace.observe(v, super::project::now());
        a.tools = a.trace.total;
        if let Some(usage) = self.meter.event(v)
            && a.usage != Some(usage)
        {
            a.usage = Some(usage);
            a.dirty = true;
        }
        // Session identifiers come from the CLI envelope, never from assistant text.
        let id = match v["type"].as_str() {
            Some("thread.started") => v["thread_id"].as_str(),
            Some("session") => v["id"].as_str(),
            Some("system" | "result") => v["session_id"].as_str(),
            _ => match v["event"].as_str() {
                Some("init") => v["conversation_id"]
                    .as_str()
                    .or(v["init"]["conversation_id"].as_str()),
                Some("result") => v["result"]["conversation_id"].as_str(),
                _ => None,
            },
        };
        if let Some(id) = id {
            // A single read can contain both init and result.
            self.invalid_session |= !super::session::valid_id(id);
            self.session_mismatch |= self.session.as_deref().is_some_and(|old| old != id);
            self.session = Some(id.to_owned());
        }
        // Antigravity emits an event envelope. Never relay intermediate steps.
        if let Some(event @ ("init" | "step_update" | "result")) = v["event"].as_str() {
            let payload = &v[event];
            let model = [payload, v].into_iter().find_map(|data| {
                data["model"]
                    .as_str()
                    .or(data["model_id"].as_str())
                    .or(data["model"]["id"].as_str())
                    .filter(|s| !s.trim().is_empty())
            });
            let effort = payload["effort"]
                .as_str()
                .or(v["effort"].as_str())
                .or_else(|| model.and_then(super::agent::agy_effort));
            a.report(model, effort);
        }
        match v["event"].as_str() {
            Some("init") => {
                a.note("czeka na model");
            }
            Some("step_update") => {
                let step = &v["step_update"];
                match step["step_type"].as_str() {
                    Some("agent_response") => a.note("pisze odpowiedź"),
                    Some("user_input") => a.note("czeka na model"),
                    Some("checkpoint") => a.note("kończy krok"),
                    Some("tool") => {
                        self.denied |= agy_tool_denied(step);
                        let name = step["tool_name"].as_str().unwrap_or("narzędzie");
                        if step["state"] == "DONE" {
                            a.note(&format!("zakończył {name}"));
                        } else {
                            tool(a, name, &step["tool_info"]["parameters"]);
                        }
                    }
                    _ => a.note("analizuje"),
                }
            }
            Some("result") => {
                let result = &v["result"];
                let failure = agy_failure(result).or_else(|| agy_failure(v));
                self.denied |= failure == Some(FailureReason::PermissionDenied);
                self.limit = failure.filter(|r| *r != FailureReason::PermissionDenied);
                if result["status"] == "SUCCESS" && failure.is_none() {
                    self.answer = result["response"].as_str().unwrap_or_default().into();
                    self.error.clear();
                    // A worker can recover from an earlier denied tool and answer.
                    if !self.answer.trim().is_empty() {
                        self.denied = false;
                    }
                } else {
                    self.answer.clear();
                    self.error = result["error"]
                        .as_str()
                        .or_else(|| result["error"]["message"].as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Antigravity task failed")
                        .into();
                }
            }
            _ => {}
        }
        let msg = &v["message"];
        let kind = v["type"].as_str().unwrap_or_default();
        // Only provider envelope fields can classify a limit. Never scan output text.
        if matches!(kind, "turn.failed" | "error" | "result")
            || (kind == "message_end" && msg["role"] == "assistant")
        {
            // Codex can follow a typed error with a message-only turn.failed.
            let reported = [
                &v["error"]["code"],
                &v["code"],
                &v["subtype"],
                &msg["stopReason"],
                &v["error"]["type"],
            ]
            .iter()
            .filter_map(|v| v.as_str())
            .find_map(|s| limit_reason(&s.to_ascii_lowercase()));
            if reported.is_some() || !matches!(kind, "error" | "turn.failed") {
                self.limit = reported;
            }
        }
        match kind {
            // codex exec --json. Retain the last public answer only.
            "thread.started" => a.note("uruchamia sesję"),
            "turn.started" | "turn_start" | "agent_start" => {
                self.limit = None;
                self.denied = false;
                a.note("czeka na model");
            }
            "item.started" | "item.updated" | "item.completed" => {
                let item = &v["item"];
                let done = kind == "item.completed";
                match item["type"].as_str() {
                    Some("agent_message") => {
                        if done && let Some(text) = item["text"].as_str() {
                            self.answer = text.to_owned();
                        }
                        a.note("pisze odpowiedź");
                    }
                    Some("reasoning") => a.note("analizuje"),
                    Some("command_execution" | "mcp_tool_call" | "web_search" | "file_change") => {
                        let what = match item["type"].as_str() {
                            Some("command_execution") => {
                                let cmd = item["command"].as_str().unwrap_or_default();
                                // Keep arguments and stdout out of the monitor.
                                let name = cmd
                                    .split_once(" -lc ")
                                    .map_or(cmd, |(_, s)| s)
                                    .trim_start_matches(['\'', '"'])
                                    .split_whitespace()
                                    .next()
                                    .unwrap_or("polecenie");
                                format!("terminal · {name}")
                            }
                            Some("mcp_tool_call") => {
                                format!("MCP · {}", item["tool"].as_str().unwrap_or("narzędzie"))
                            }
                            Some("web_search") => "wyszukuje w sieci".into(),
                            _ => {
                                a.file = item["changes"][0]["path"]
                                    .as_str()
                                    .map(|s| s.chars().take(512).collect());
                                format!("edycja · {}", a.file.as_deref().unwrap_or("plik"))
                            }
                        };
                        if done {
                            a.note(&format!("zakończył · {what}"));
                        } else {
                            a.note(&what);
                        }
                    }
                    _ => {}
                }
            }
            "error" => {
                self.error = v["message"].as_str().unwrap_or("Codex error").into();
                a.note("błąd połączenia");
            }
            "turn.failed" => {
                self.error = v["error"]["message"]
                    .as_str()
                    .unwrap_or("Codex task failed")
                    .into()
            }
            "turn.completed" => {
                self.error.clear();
                self.limit = None;
                self.denied = false;
            }
            "model_change" => {
                if let Some(model) = v["modelId"].as_str() {
                    a.report(Some(model), None);
                    a.note("czeka na model");
                }
            }
            "thinking_level_change" => {
                if let Some(level) = v["thinkingLevel"].as_str() {
                    a.report(None, Some(level));
                    a.note("czeka na model");
                }
            }
            "message_start" if msg["role"] == "assistant" => {
                if let Some(model) = msg["model"].as_str() {
                    a.report(Some(model), None);
                    a.note("czeka na model");
                }
            }
            "message_update" => match v["assistantMessageEvent"]["type"].as_str() {
                Some("text_start" | "text_delta") => a.note("pisze odpowiedź"),
                Some("toolcall_start" | "toolcall_delta") => a.note("przygotowuje narzędzie"),
                Some("thinking_start" | "thinking_delta") => a.note("analizuje"),
                _ => {}
            },
            "tool_execution_start" => tool(a, v["toolName"].as_str().unwrap_or("?"), &v["args"]),
            "tool_execution_end" => a.note(if v["isError"] == true {
                "błąd narzędzia"
            } else {
                "zakończył narzędzie"
            }),
            "auto_retry_start" => {
                self.limit = None;
                self.denied = false;
                a.note("ponawia połączenie");
            }
            "message_end" if msg["role"] == "assistant" => {
                a.report(msg["model"].as_str(), None);
                self.error = msg["errorMessage"].as_str().unwrap_or_default().into();
                self.answer = msg["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "text")
                    .filter_map(|b| b["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            // Claude Code --output-format stream-json --verbose.
            "system" if v["subtype"] == "init" => {
                a.report(v["model"].as_str(), v["effort"].as_str());
                a.note("czeka na model");
            }
            "stream_event" => {
                let ev = &v["event"];
                match ev["delta"]["type"]
                    .as_str()
                    .or(ev["content_block"]["type"].as_str())
                {
                    Some("text" | "text_delta") => a.note("pisze odpowiedź"),
                    Some("tool_use" | "input_json_delta") => a.note("przygotowuje narzędzie"),
                    Some("thinking" | "thinking_delta") => a.note("analizuje"),
                    _ => {}
                }
            }
            "assistant" => {
                a.report(msg["model"].as_str(), None);
                for b in msg["content"].as_array().into_iter().flatten() {
                    if b["type"] == "tool_use" {
                        tool(a, b["name"].as_str().unwrap_or("?"), &b["input"]);
                    }
                }
            }
            "user"
                if msg["content"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|b| b["type"] == "tool_result")) =>
            {
                a.note("czeka na model")
            }
            "result" => {
                let text = v["result"].as_str().unwrap_or_default();
                if v["is_error"] == true {
                    self.error = if text.is_empty() {
                        v["subtype"].as_str().unwrap_or("Claude Code error")
                    } else {
                        text
                    }
                    .into();
                } else {
                    self.answer = text.into();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn pi_tool_messages_do_not_clear_the_assistant_limit() {
        let mut stream = Stream::default();
        let mut activity = Activity::idle();
        stream.event(&serde_json::json!({"type":"message_end","message":{"role":"assistant","stopReason":"length"}}),&mut activity);
        stream.event(
            &serde_json::json!({"type":"message_end","message":{"role":"toolResult"}}),
            &mut activity,
        );
        assert_eq!(stream.limit, Some(FailureReason::LimitReached));
    }

    #[test]
    fn codex_limit_survives_generic_failure_only_for_this_attempt() {
        let mut stream = Stream::default();
        let mut activity = Activity::new("review");
        let failure = serde_json::json!({"type":"turn.failed","error":{"message":"failed"}});
        stream.event(
            &serde_json::json!({"type":"error","code":"rate_limit_error"}),
            &mut activity,
        );
        stream.event(&failure, &mut activity);
        assert_eq!(stream.limit, Some(FailureReason::RateLimited));
        stream.event(&serde_json::json!({"type":"turn.started"}), &mut activity);
        stream.event(&failure, &mut activity);
        assert!(stream.limit.is_none());
        stream.event(
            &serde_json::json!({"type":"error","code":"rate_limit_error"}),
            &mut activity,
        );
        stream.event(
            &serde_json::json!({"type":"auto_retry_start"}),
            &mut activity,
        );
        assert!(stream.limit.is_none());
    }

    #[test]
    fn reads_complete_lines_without_disturbing_writer_or_exposing_private_blocks() {
        let mut f = tempfile::tempfile().unwrap();
        let mut s = Stream::default();
        let mut a = Activity::new("review");
        write!(
            f,
            r#"{{"type":"tool_execution_start","toolName":"read","args":"#
        )
        .unwrap();
        s.read(&f, false, &mut a).unwrap();
        assert_eq!(a.tools, 0);
        writeln!(f, r#"{{"path":"lib.rs"}}}}"#).unwrap();
        s.read(&f, false, &mut a).unwrap();
        assert_eq!(a.tools, 1);
        writeln!(f,r#"{{"type":"message_end","message":{{"role":"assistant","content":[{{"type":"thinking","thinking":"private"}},{{"type":"text","text":"wyjście"}}]}}}}"#).unwrap();
        s.read(&f, true, &mut a).unwrap();
        assert_eq!(s.answer, "wyjście");
        let text = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::to_value(&a).unwrap()["samples"][0]["tools"], 1);
        assert!(text.contains("czyta lib.rs"));
        assert!(!text.contains("private") && !text.contains("wyjście"));
    }

    #[test]
    fn agy_model_changes_only_from_envelope_metadata() {
        let mut s = Stream::default();
        let mut a = Activity::idle();
        s.event(
            &serde_json::json!({"event":"init","model_id":"initial"}),
            &mut a,
        );
        assert_eq!(a.model.as_deref(), Some("initial"));
        s.event(&serde_json::json!({"event":"step_update","step_update":{"model":{"id":"gemini-4-neon-xhigh"}}}),&mut a);
        assert_eq!(a.model.as_deref(), Some("gemini-4-neon-xhigh"));
        assert_eq!(a.effort.as_deref(), Some("xhigh"));
        s.event(&serde_json::json!({"event":"result","result":{"status":"SUCCESS","model_id":"final","effort":"low","response":"model: fake"}}),&mut a);
        assert_eq!(a.model.as_deref(), Some("final"));
        assert_eq!(a.effort.as_deref(), Some("low"));
    }

    #[test]
    fn claude_tool_and_final_result_are_separate() {
        let mut s = Stream::default();
        let mut a = Activity::new("review");
        s.event(
            &serde_json::json!({"type":"system","subtype":"init","model":"sonnet"}),
            &mut a,
        );
        s.event(&serde_json::json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Grep","input":{"pattern":"TODO","path":"src/"}}]}}),&mut a);
        s.event(
            &serde_json::json!({"type":"result","is_error":false,"result":"found"}),
            &mut a,
        );
        assert_eq!(s.answer, "found");
        assert_eq!(a.model.as_deref(), Some("sonnet"));
        assert!(
            serde_json::to_string(&a)
                .unwrap()
                .contains("szuka „TODO” src/")
        );
    }
}

#[test]
fn public_answer_can_span_many_reads_and_exceed_four_mib() {
    let mut f = tempfile::tempfile().unwrap();
    let answer = "a".repeat(4 * 1024 * 1024 + 1);
    serde_json::to_writer(
        &mut f,
        &serde_json::json!({
            "type":"item.completed","item":{"type":"agent_message","text":answer}
        }),
    )
    .unwrap();
    let mut stream = Stream::default();
    let mut activity = Activity::idle();
    stream.read(&f, false, &mut activity).unwrap();
    stream.read(&f, true, &mut activity).unwrap();
    assert_eq!(stream.answer.len(), answer.len());
    assert!(stream.answer == answer);
}
