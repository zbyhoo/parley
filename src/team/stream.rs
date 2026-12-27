//! Read incremental JSONL without moving the child's shared file offset.
//! Keep only public tool activity and the final answer. Never forward the
//! transcript, reasoning blocks, prompts, or tool results to the coordinator.
use super::monitor::Activity;
use anyhow::Result;
use serde_json::Value;
use std::fs::File;
use std::os::unix::fs::FileExt;

#[derive(Default)]
pub(super) struct Stream {
    pub meter: super::usage::Meter,
    offset: u64,
    partial: Vec<u8>,
    pub session: Option<String>,
    pub answer: String,
    pub error: String,
    pub limit_code: Option<&'static str>,
    pub denied: bool,
    pub terminal_denial: bool,
    rejected_window: bool,
    claude_limit_id: Option<String>,
    pi_running: bool,
    pub denied_action: Option<String>,
    pub completed: bool,
    pub changed_session: bool,
}

pub(super) fn codex_completion(event: &Value) -> Result<(), &'static str> {
    if [
        &event["status"],
        &event["stop_reason"],
        &event["error"]["code"],
    ]
    .into_iter()
    .filter_map(|v| v.as_str())
    .any(is_limit)
    {
        return Err("limit");
    }
    if !event["error"].is_null() {
        return Err("failed");
    }
    for key in ["status", "stop_reason"] {
        if !event[key].is_null()
            && !matches!(
                event[key].as_str(),
                Some("done" | "success" | "completed" | "stop" | "end_turn")
            )
        {
            return Err("failed");
        }
    }
    Ok(())
}

pub(super) fn is_limit(code: &str) -> bool {
    limit_code(code).is_some()
}

fn limit_code(code: &str) -> Option<&'static str> {
    Some(match code {
        "rate_limit" | "rate_limit_error" => "rate_limit",
        "usage_limit_reached" => "usage_limit",
        "max_tokens" | "max_output_tokens" | "length" => "output_limit",
        "billing_error" | "error_max_budget_usd" => "budget_limit",
        "error_max_turns" => "turn_limit",
        "timeout" => "timeout",
        "limit" | "provider_limit" => "provider_limit",
        _ => return None,
    })
}

fn assistant_text(msg: &Value) -> String {
    msg["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn denied(code: &Value) -> bool {
    matches!(
        code.as_str(),
        Some(
            "permission_denied" | "PERMISSION_DENIED" | "access_denied" | "tool_permission_denied"
        )
    )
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
    pub fn check_exit(&mut self, backend: &str, success: bool) {
        if backend == "claude" && !self.completed && self.rejected_window {
            self.limit_code.get_or_insert("usage_limit");
        }
        if success && self.error.is_empty() && self.limit_code.is_none() {
            match backend {
                "pi" if self.pi_running || !self.completed => {
                    self.error = "Pi stream ended without a final assistant response".into();
                }
                "claude" | "agy" if !self.completed => {
                    self.error = format!("{backend} stream ended without result");
                }
                _ => {}
            }
        }
    }

    // A monitor preview must not publish the same observations again.
    pub fn read(&mut self, file: &File, finished: bool, a: &mut Activity) -> Result<()> {
        self.read_from(file, finished, a, None)
    }

    pub fn read_from(
        &mut self,
        file: &File,
        finished: bool,
        a: &mut Activity,
        backend: Option<&str>,
    ) -> Result<()> {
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
                    self.consume(a, backend);
                }
            }
        }
        if finished && !self.partial.is_empty() {
            self.consume(a, backend);
        }
        Ok(())
    }

    fn consume(&mut self, a: &mut Activity, backend: Option<&str>) {
        if let Ok(v) = serde_json::from_slice::<Value>(&self.partial) {
            if let Some(backend) = backend {
                super::quota::observe(backend, &v);
            }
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
            self.changed_session |= self.session.as_deref().is_some_and(|old| old != id);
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
                self.completed = true;
                let result = &v["result"];
                self.answer = result["response"].as_str().unwrap_or_default().into();
                if result["status"] == "SUCCESS" {
                    self.error.clear();
                } else {
                    self.error = result["error"]["message"]
                        .as_str()
                        .or_else(|| result["error"].as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Antigravity task failed")
                        .into();
                }
            }
            _ => {}
        }
        let msg = &v["message"];
        let kind = v["type"].as_str().unwrap_or_default();
        if matches!(kind, "thread.started" | "turn.started" | "turn.completed") {
            a.report(
                v["model"].as_str(),
                v["reasoning_effort"].as_str().or(v["effort"].as_str()),
            );
        }
        if matches!(kind, "turn.started" | "auto_retry_start" | "agent_start") {
            self.rejected_window = false;
            self.claude_limit_id = None;
            self.denied = false;
            self.denied_action = None;
            self.terminal_denial = false;
            self.limit_code = None;
            self.answer.clear();
            self.error.clear();
            self.completed = false;
            self.pi_running = kind == "agent_start";
        }
        if kind == "rate_limit_event" {
            let info = &v["rate_limit_info"];
            self.rejected_window = info["status"] == "rejected"
                && !matches!(
                    info["overageStatus"].as_str(),
                    Some("allowed" | "allowed_warning")
                );
        }
        // A tool refusal can precede a successful answer. Keep only the
        // operation identifier, never its arguments, paths or hook payload.
        let actions = if v["event"] == "result" {
            v["result"]["denied_actions"].as_array()
        } else if kind == "result" {
            v["permission_denials"].as_array()
        } else {
            None
        };
        let refused = actions.is_some_and(|items| !items.is_empty());
        let claude_warning = kind == "system" && v["subtype"] == "permission_denied";
        self.denied |= refused || claude_warning;
        let action = if claude_warning {
            v["tool_name"].as_str()
        } else {
            actions.and_then(|items| {
                items
                    .iter()
                    .find_map(|item| item["action"].as_str().or(item["tool_name"].as_str()))
            })
        };
        if self.denied_action.is_none()
            && let Some(name) = action.filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })
        {
            self.denied_action = Some(name.to_owned());
        }
        // Only inspect protocol metadata, never tool output, prompts or answers.
        self.denied |= match kind {
            "item.completed" => denied(&v["item"]["error"]["code"]),
            "tool_execution_end" => {
                denied(&v["result"]["details"]["code"]) || denied(&v["error"]["code"])
            }
            _ => false,
        };
        if v["event"] == "step_update" && v["step_update"]["step_type"] == "tool" {
            let step = &v["step_update"];
            self.denied |= denied(&step["tool_info"]["error"]["code"])
                || denied(&step["error"]["code"])
                || denied(&step["state"]);
        }
        let pi_end = kind == "message_end" && msg["role"] == "assistant";
        if pi_end {
            self.error = msg["errorMessage"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(match msg["stopReason"].as_str() {
                    Some("error") => "Pi reported an error",
                    Some("aborted") => "Pi aborted the response",
                    _ => "",
                })
                .into();
        }
        if kind == "turn.completed" {
            self.completed = true;
            self.error = match codex_completion(v) {
                Ok(()) => String::new(),
                Err("limit") => "Codex turn stopped at a provider limit".into(),
                Err(_) => "Codex reported an unsuccessful turn.completed".into(),
            };
        }
        let terminal = matches!(kind, "turn.failed" | "turn.completed" | "error" | "result")
            || pi_end
            || v["event"] == "result";
        if terminal {
            let codes = [
                &v["error"]["code"],
                &v["error"]["type"],
                &v["message"]["stop_reason"],
                &v["message"]["error"]["type"],
                &v["code"],
                &v["subtype"],
                &v["status"],
                &v["stop_reason"],
                &msg["stopReason"],
                &msg["error"]["code"],
                &v["result"]["error"]["code"],
                &v["result"]["status"],
            ];
            let reply = if kind == "result" {
                v["result"].as_str().unwrap_or_default()
            } else {
                &self.answer
            };
            let cli_failed = v["is_error"] == true
                || ((pi_end || kind == "turn.completed") && !self.error.is_empty())
                || (v["event"] == "result" && v["result"]["status"] != "SUCCESS");
            let preserve = matches!(kind, "error" | "turn.failed")
                || cli_failed
                || (kind == "result"
                    && reply.trim().is_empty()
                    && self.limit_code == Some("output_limit"));
            self.terminal_denial = (refused && !cli_failed && reply.trim().is_empty())
                || codes.iter().any(|c| denied(c))
                || (matches!(kind, "turn.failed" | "turn.completed" | "error")
                    && [&v["status"], &v["code"], &v["error"]["code"]]
                        .iter()
                        .any(|v| v.as_str() == Some("denied")))
                || (kind == "turn.failed"
                    && self.terminal_denial
                    && [&v["code"], &v["error"]["code"], &v["error"]["type"]]
                        .iter()
                        .all(|c| c.is_null() || c.as_str() == Some("")));
            self.denied |= self.terminal_denial;
            self.limit_code = codes
                .iter()
                .filter_map(|c| c.as_str())
                .find_map(limit_code)
                .or(self.limit_code.filter(|_| preserve))
                .or((kind == "result" && self.rejected_window && cli_failed)
                    .then_some("usage_limit"));
            if v["event"] == "result" && cli_failed && self.limit_code != Some("output_limit") {
                self.answer.clear();
            }
        }
        match kind {
            // codex exec --json. Retain the last public answer only.
            "thread.started" => {
                self.completed = false;
                a.note("uruchamia sesję");
            }
            "turn.started" | "turn_start" | "agent_start" => {
                self.completed = false;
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
                self.completed = false;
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
                a.note("ponawia połączenie");
            }
            "message_end" if msg["role"] == "assistant" => {
                a.report(msg["model"].as_str(), None);
                self.completed = msg["stopReason"] == "stop" && self.error.is_empty();
                if !self.completed && self.limit_code != Some("output_limit") {
                    self.answer.clear();
                    return;
                }
                self.answer = assistant_text(msg);
            }
            // Pi 1.10 repeats the run's messages here. Without that field,
            // keep the verdict from message_end. A pending retry still blocks success.
            "agent_end" => {
                self.pi_running = v["willRetry"] == true;
                if let Some(messages) = v.get("messages") {
                    let last = messages
                        .as_array()
                        .and_then(|messages| messages.iter().rfind(|m| m["role"] == "assistant"));
                    self.completed &= last.is_some_and(|m| m["stopReason"] == "stop");
                }
            }
            "agent_settled" if v["aborted"] == true => {
                self.completed = false;
                if self.error.is_empty() {
                    self.error = "Pi aborted the response".into();
                }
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
                // Claude can emit several blocks with the same message ID.
                let id = msg["id"].as_str().filter(|id| !id.is_empty());
                let limit = v["error"]
                    .as_str()
                    .and_then(limit_code)
                    .or_else(|| msg["stop_reason"].as_str().and_then(limit_code));
                if let (Some(previous), Some(current)) = (self.claude_limit_id.as_deref(), id)
                    && previous != current
                    && (v["error"].is_null() || limit.is_some())
                {
                    self.claude_limit_id = None;
                    self.limit_code = None;
                    self.answer.clear();
                }
                if let Some(code) = limit {
                    self.claude_limit_id = id.map(str::to_owned);
                    self.limit_code = Some(code);
                    if code == "output_limit" {
                        let text = assistant_text(msg);
                        if !text.trim().is_empty() {
                            self.answer = text;
                        }
                    }
                }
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
                self.completed = true;
                let text = v["result"].as_str().unwrap_or_default();
                if v["is_error"] == true {
                    self.error = if text.trim().is_empty() {
                        v["subtype"].as_str().unwrap_or("Claude Code error")
                    } else {
                        text
                    }
                    .into();
                } else {
                    self.error.clear();
                    if self.limit_code != Some("output_limit") || !text.trim().is_empty() {
                        self.answer = text.into();
                    }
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
    fn codex_limit_survives_generic_failure_only_for_this_attempt() {
        let mut stream = Stream::default();
        let mut activity = Activity::new("review");
        let failure = serde_json::json!({"type":"turn.failed","error":{"message":"failed"}});
        stream.event(
            &serde_json::json!({"type":"error","code":"rate_limit_error"}),
            &mut activity,
        );
        stream.event(&failure, &mut activity);
        assert!(stream.limit_code.is_some());
        stream.event(&serde_json::json!({"type":"turn.started"}), &mut activity);
        stream.event(&failure, &mut activity);
        assert!(stream.limit_code.is_none());
        stream.event(
            &serde_json::json!({"type":"error","code":"rate_limit_error"}),
            &mut activity,
        );
        stream.event(
            &serde_json::json!({"type":"auto_retry_start"}),
            &mut activity,
        );
        assert!(stream.limit_code.is_none());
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
        writeln!(f,r#"{{"type":"message_end","message":{{"role":"assistant","stopReason":"stop","content":[{{"type":"thinking","thinking":"private"}},{{"type":"text","text":"wyjście"}}]}}}}"#).unwrap();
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

#[test]
fn structured_denials_and_limits() {
    use serde_json::json;
    let mut a = Activity::new("probe");
    for event in [
        json!({"type":"result","permission_denials":[{"tool_name":"Read"}]}),
        json!({"type":"item.completed","item":{"type":"mcp_tool_call","error":{"code":"permission_denied"}}}),
        json!({"event":"step_update","step_update":{"step_type":"tool","tool_name":"read_file","tool_info":{"error":{"code":"PERMISSION_DENIED"}}}}),
        json!({"type":"tool_execution_end","isError":true,"result":{"details":{"code":"permission_denied"}}}),
    ] {
        let mut stream = Stream::default();
        stream.event(&event, &mut a);
        assert!(stream.denied, "{event}");
        stream.event(&json!({"type":"auto_retry_start"}), &mut a);
        assert!(!stream.denied);
    }
    let mut stream = Stream::default();
    stream.event(
        &json!({"type":"result","result":"permission_denied rate_limit","is_error":true}),
        &mut a,
    );
    assert!(!stream.denied && stream.limit_code.is_none());
    stream.event(&json!({"type":"error","code":"rate_limit_error"}), &mut a);
    assert_eq!(stream.limit_code, Some("rate_limit"));
}

#[test]
fn terminal_codes_are_metadata_only() {
    use serde_json::json;
    let mut a = Activity::new("probe");
    for event in [
        json!({"type":"tool_execution_end","isError":true,"result":{"content":[{"text":"permission_denied"}]}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","is_error":true}]}}),
        json!({"event":"step_update","step_update":{"step_type":"tool","state":"FAILED","tool_info":{"result":"PERMISSION_DENIED"}}}),
        json!({"type":"item.completed","item":{"exit_code":1,"error":{"message":"permission_denied"}}}),
        json!({"type":"result","permission_denials":[],"result":"rate_limit"}),
        json!({"type":"error","message":"permission_denied"}),
        json!({"type":"message_end","message":{"role":"toolResult","stopReason":"length","error":{"code":"permission_denied"}}}),
    ] {
        let mut s = Stream::default();
        s.event(&event, &mut a);
        assert!(!s.denied && s.limit_code.is_none(), "{event}");
    }
    let mut s = Stream::default();
    s.event(
        &json!({"type":"turn.failed","error":{"code":"permission_denied"}}),
        &mut a,
    );
    assert!(s.denied && s.terminal_denial);
    for (code, expected) in [
        ("usage_limit_reached", "usage_limit"),
        ("max_tokens", "output_limit"),
        ("billing_error", "budget_limit"),
        ("error_max_turns", "turn_limit"),
        ("timeout", "timeout"),
        ("limit", "provider_limit"),
    ] {
        s.event(&json!({"type":"turn.started"}), &mut a);
        s.event(&json!({"type":"turn.completed","stop_reason":code}), &mut a);
        assert_eq!(s.limit_code, Some(expected));
        assert!(!s.denied);
    }
}

#[test]
fn captured_denials_distinguish_tool_warning_from_terminal_failure() {
    use serde_json::json;
    let mut activity = Activity::idle();
    let mut agy = Stream::default();
    agy.event(&json!({"event":"step_update","step_update":{"step_type":"tool","state":"ERROR","tool_info":{"error":{"type":"TOOL_ERROR"}}}}),&mut activity);
    assert!(!agy.denied);
    agy.event(&json!({"event":"result","result":{"status":"SUCCESS","response":"","denied_actions":[{"action":"read_file"}]}}),&mut activity);
    assert!(agy.denied && agy.terminal_denial);
    assert_eq!(agy.denied_action.as_deref(), Some("read_file"));
    let mut recovered = Stream::default();
    recovered.event(&json!({"event":"result","result":{"status":"SUCCESS","response":"ok","denied_actions":[{"action":"read_file /private/location"}]}}),&mut activity);
    assert!(recovered.denied && !recovered.terminal_denial);
    assert!(recovered.denied_action.is_none());
    let mut codex = Stream::default();
    codex.event(&json!({"type":"item.completed","item":{"type":"command_execution","status":"failed","output":"permission denied"}}),&mut activity);
    assert!(!codex.denied);
    let mut claude = Stream::default();
    claude.event(
        &json!({"type":"system","subtype":"permission_denied","tool_name":"Bash"}),
        &mut activity,
    );
    assert!(claude.denied && !claude.terminal_denial);
    assert_eq!(claude.denied_action.as_deref(), Some("Bash"));
    claude.event(&json!({"type":"result","subtype":"success","is_error":false,"result":"ok","permission_denials":[{"tool_name":"Bash"}]}),&mut activity);
    assert!(claude.denied && !claude.terminal_denial);
    assert_eq!(claude.answer, "ok");
}

#[test]
fn refusals_do_not_mask_provider_errors() {
    use serde_json::json;
    let mut a = Activity::idle();
    for event in [
        json!({"type":"result","is_error":true,"permission_denials":[{"tool_name":"Bash"}]}),
        json!({"event":"result","result":{"status":"FAILED","denied_actions":[{"action":"read_file"}]}}),
    ] {
        let mut s = Stream::default();
        s.event(&event, &mut a);
        assert!(
            s.denied && !s.terminal_denial && !s.error.is_empty(),
            "{event}"
        );
    }
}

#[test]
fn claude_partial_is_cleared_only_after_a_distinct_message() {
    use serde_json::json;
    let mut s = Stream::default();
    let mut activity = Activity::idle();
    s.event(
        &json!({"type":"assistant","message":{"id":"msg_a","role":"assistant","stop_reason":"max_tokens","content":[{"type":"text","text":"old"}]}}),
        &mut activity,
    );
    for fragment in [
        json!({"id":"msg_a","stop_reason":"max_tokens","content":[]}),
        json!({"role":"assistant","content":[]}),
    ] {
        s.event(
            &json!({"type":"assistant","message":fragment}),
            &mut activity,
        );
        assert_eq!(s.answer, "old");
        assert_eq!(s.limit_code, Some("output_limit"));
    }
    s.event(
        &json!({"type":"assistant","message":{"id":"msg_b","role":"assistant","stop_reason":"end_turn"}}),
        &mut activity,
    );
    assert!(s.answer.is_empty());
    assert!(s.limit_code.is_none());
}

#[test]
fn rejected_window_requires_failed_result() {
    use serde_json::json;
    let mut a = Activity::idle();
    for failed in [false, true] {
        let mut s = Stream::default();
        s.event(
            &json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}}),
            &mut a,
        );
        assert!(s.limit_code.is_none());
        s.event(
            &json!({"type":"result","is_error":failed,"result":"answer"}),
            &mut a,
        );
        assert_eq!(s.limit_code, failed.then_some("usage_limit"));
    }
}

#[test]
fn pi_restarts_discard_the_previous_answer() {
    use serde_json::json;
    let mut activity = Activity::idle();
    for restart in ["auto_retry_start", "agent_start"] {
        let mut s = Stream::default();
        s.event(&json!({"type":"message_end","message":{"role":"assistant","stopReason":"length","content":[{"type":"text","text":"old"}]}}),&mut activity);
        assert_eq!(s.answer, "old");
        s.event(&json!({"type":restart}), &mut activity);
        assert!(s.answer.is_empty() && s.limit_code.is_none(), "{restart}");
    }
}

#[test]
fn failure_envelopes_keep_limits_but_success_clears_them() {
    use serde_json::json;
    let mut activity = Activity::idle();
    for (failure, success) in [
        (
            json!({"event":"result","result":{"status":"FAILED","error":{"message":"busy"}}}),
            json!({"event":"result","result":{"status":"SUCCESS","response":"ok"}}),
        ),
        (
            json!({"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"busy"}}),
            json!({"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"ok"}]}}),
        ),
        (
            json!({"type":"result","is_error":true}),
            json!({"type":"result","is_error":false,"result":"ok"}),
        ),
    ] {
        for (end, expected) in [(failure, Some("rate_limit")), (success, None)] {
            let mut s = Stream::default();
            s.event(
                &json!({"type":"error","error":{"type":"rate_limit_error","message":"busy"}}),
                &mut activity,
            );
            s.event(&end, &mut activity);
            assert_eq!(s.limit_code, expected, "{end}");
            if expected.is_none() {
                assert!(s.error.is_empty(), "{end}");
                assert_eq!(s.answer, "ok", "{end}");
            }
        }
    }
}
