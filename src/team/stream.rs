//! Read incremental JSONL without moving the child's shared file offset.
//! Keep only public tool activity and the final answer. Never forward the
//! transcript, reasoning blocks, prompts, or tool results to the coordinator.
mod grok;
use super::monitor::Activity;
use anyhow::Result;
use serde_json::Value;
use std::fs::File;
use std::os::unix::fs::FileExt;

/// Names of refused tools kept for one turn.
pub(super) const MAX_DENIED: usize = 8;
pub(super) const MORE_DENIED: &str = "more-refused-tools";

#[derive(Default)]
pub(super) struct Stream {
    pub meter: super::usage::Meter,
    offset: u64,
    partial: Vec<u8>,
    grok_expected: Option<String>,
    grok: grok::State,
    pub session: Option<String>,
    pub answer: String,
    pub error: String,
    pub limit_code: Option<&'static str>,
    pub denied: bool,
    pub terminal_denial: bool,
    /// Headless AGY aborted a turn cleanly with empty response due to an Ask refusal.
    pub agy_ask_abort: bool,
    /// Written characters of this AGY turn that are already counted.
    agy_written: usize,
    rejected_window: bool,
    claude_limit_id: Option<String>,
    pi_running: bool,
    pub denied_action: Option<String>,
    /// Every distinct refused tool of this turn, oldest first.
    pub denied_actions: Vec<String>,
    /// Match tool events against the final Claude/AGY summary or Codex stderr.
    refused_attempts: std::collections::HashMap<String, usize>,
    mcp_calls: std::collections::HashSet<String>,
    pub completed: bool,
    pub changed_session: bool,
}

fn codex_completion(event: &Value) -> Result<(), &'static str> {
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

fn is_limit(code: &str) -> bool {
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

fn provider_error(error: &Value, fallback: &str) -> String {
    error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .and_then(super::diagnostics::cli_error)
        .unwrap_or_else(|| fallback.to_owned())
}

fn denied(code: &Value) -> bool {
    matches!(
        code.as_str(),
        Some(
            "permission_denied" | "PERMISSION_DENIED" | "access_denied" | "tool_permission_denied"
        )
    )
}

fn identifier(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        && super::diagnostics::clean(name, 128) == name
}

fn mcp_tool(name: &Value) -> bool {
    name.as_str()
        .is_some_and(|s| s.starts_with("mcp_") || s == "mcp")
}

fn tool(activity: &mut Activity, name: &str, args: &Value) {
    let path = args["file_path"]
        .as_str()
        .or(args["path"].as_str())
        .or(args["Path"].as_str())
        .unwrap_or("");
    activity.file = (!path.is_empty()).then(|| path.chars().take(512).collect());
    let what = match name.to_lowercase().as_str() {
        "read" | "read_file" => format!("czyta {path}"),
        "write" | "write_file" => format!("zapisuje {path}"),
        "edit" | "replace_file_content" => format!("edytuje {path}"),
        "ls" => format!("przegląda {path}"),
        "find" | "glob" | "grep" => {
            let target = path.trim();
            if target.is_empty() {
                "przeszukuje projekt".into()
            } else {
                format!("przeszukuje {target}")
            }
        }
        _ => format!("wywołuje {name}"),
    };
    activity.note(&what);
}

impl Stream {
    // Grok traces expose only type, toolCallId, toolName, kind, status and
    // sanitized locations. Count public text separately via Activity::worked.
    pub(in crate::team) fn expect_grok(&mut self, id: &str) -> Result<()> {
        anyhow::ensure!(super::grok::valid(id), "Nieprawidłowy UUID sesji Groka.");
        anyhow::ensure!(
            self.grok_expected.is_none(),
            "Strumień Groka ma już przypisaną sesję."
        );
        self.grok_expected = Some(id.to_owned());
        Ok(())
    }

    // Monitor traces keep tool arguments and results for local inspection.
    // MCP errors can contain config values such as URLs and HTTP headers.
    // Retain protocol identifiers and status only, even for failed calls.
    fn hide_mcp_payloads(&mut self, event: &mut Value) {
        if event["item"]["type"] == "mcp_tool_call" {
            let item = &mut event["item"];
            let failed = item["status"] == "failed" && item["result"].is_null();
            item["arguments"] = Value::Null;
            item["result"] = Value::Null;
            item["aggregated_output"] = Value::Null;
            if let Some(error) = item["error"].as_object_mut() {
                // Codex exec 0.180 reports approval failures without a code.
                // Match only the CLI's own error envelope, never server output.
                if let Some(Value::String(message)) = error.remove("message")
                    && failed
                    && !error.contains_key("code")
                    && (message
                        == "MCP tool call cancelled: interactive approval is unavailable in exec mode"
                        || message.starts_with("Automatic approval review failed: "))
                {
                    error.insert("code".into(), Value::from("permission_denied"));
                }
            }
        }
        if event["event"] == "step_update" && mcp_tool(&event["step_update"]["tool_name"]) {
            let step = &mut event["step_update"];
            step["result"] = Value::Null;
            if let Some(info) = step["tool_info"].as_object_mut() {
                for key in ["parameters", "result", "output"] {
                    info.remove(key);
                }
            }
        }
        match event["type"].as_str() {
            Some("assistant" | "user") => {
                if let Some(blocks) = event
                    .pointer_mut("/message/content")
                    .and_then(Value::as_array_mut)
                {
                    for block in blocks {
                        if block["type"] == "tool_use" && mcp_tool(&block["name"]) {
                            if let Some(id) = block["id"].as_str() {
                                self.mcp_calls.insert(id.to_owned());
                            }
                            block["input"] = Value::Null;
                        } else if block["type"] == "tool_result"
                            && block["tool_use_id"]
                                .as_str()
                                .is_some_and(|id| self.mcp_calls.remove(id))
                        {
                            block["content"] = Value::Null;
                        }
                    }
                }
            }
            Some("tool_execution_start") if mcp_tool(&event["toolName"]) => {
                if let Some(id) = event["toolCallId"].as_str() {
                    self.mcp_calls.insert(id.to_owned());
                }
                event["args"] = Value::Null;
            }
            Some("tool_execution_end")
                if mcp_tool(&event["toolName"])
                    || event["toolCallId"]
                        .as_str()
                        .is_some_and(|id| self.mcp_calls.contains(id)) =>
            {
                if let Some(id) = event["toolCallId"].as_str() {
                    self.mcp_calls.remove(id);
                }
                let code = event["result"]["details"]["code"].clone();
                event["result"] = serde_json::json!({"details":{"code":code}});
            }
            _ => {}
        }
    }

    pub fn check_exit(&mut self, backend: &str, success: bool) {
        if backend == "grok" {
            return self.grok_exit(success);
        }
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

    pub(super) fn failure_code(&mut self, code: Option<i32>) -> &'static str {
        if self.grok_expected.is_some() && code == Some(2) {
            self.error = "Grok odrzucił opcje uruchomienia.".into();
        }
        if let Some(limit) = self.limit_code {
            limit
        } else if self.terminal_denial {
            "permission_denied"
        } else if self.grok_expected.is_some() && self.changed_session {
            "session_mismatch"
        } else if code != Some(0) {
            "exit_nonzero"
        } else if !self.error.is_empty() {
            "stream_error"
        } else {
            "empty_result"
        }
    }

    // A monitor preview must not publish the same observations again.
    #[cfg(test)]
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
        if finished && (backend == Some("grok") || self.grok_expected.is_some()) {
            self.grok_eof();
        }
        Ok(())
    }

    fn consume(&mut self, a: &mut Activity, backend: Option<&str>) {
        if self.grok_expected.is_some() || backend == Some("grok") {
            self.grok_line(a);
        } else if let Ok(mut v) = serde_json::from_slice::<Value>(&self.partial) {
            self.hide_mcp_payloads(&mut v);
            if let Some(backend) = backend {
                super::quota::observe(backend, &v);
            }
            let (usage, tools) = (a.usage, a.tools);
            self.event(&v, a);
            if usage != a.usage || tools != a.tools {
                a.sample(usage != a.usage);
            }
            let chars = self.written(&v);
            a.worked(a.tools.saturating_sub(tools), chars);
        }
        self.partial.clear();
        self.partial.shrink_to(16384);
    }

    /// Characters the model has written since the last event, each once.
    /// Reasoning does not count: not every CLI reports it.
    fn written(&mut self, v: &Value) -> usize {
        let count = |v: &Value| v.as_str().map_or(0, |s| s.chars().count());
        match v["type"].as_str() {
            // The full message that follows repeats the same text.
            Some("stream_event") => {
                let delta = &v["event"]["delta"];
                count(&delta["text"]) + count(&delta["partial_json"])
            }
            Some("item.completed") if v["item"]["type"] == "agent_message" => {
                count(&v["item"]["text"])
            }
            Some("message_update") => {
                let update = &v["assistantMessageEvent"];
                match update["type"].as_str() {
                    Some("text_delta" | "toolcall_delta") => count(&update["delta"]),
                    _ => 0,
                }
            }
            Some(_) => 0,
            None => match v["event"].as_str() {
                Some("step_update") if v["step_update"]["step_type"] == "agent_response" => {
                    let chars = count(&v["step_update"]["text_delta"]);
                    self.agy_written += chars;
                    chars
                }
                // The result repeats the whole text of the turn.
                Some("result") => count(&v["result"]["response"])
                    .saturating_sub(std::mem::take(&mut self.agy_written)),
                _ => 0,
            },
        }
    }

    fn refusal(&mut self, a: &mut Activity, name: String) {
        self.denied = true;
        a.denials.push(name.clone());
        if self.denied_actions.contains(&name) {
            return;
        }
        match self.denied_actions.len() {
            n if n < MAX_DENIED => {
                self.denied_action.get_or_insert_with(|| name.clone());
                self.denied_actions.push(name);
            }
            MAX_DENIED => self.denied_actions.push(MORE_DENIED.into()),
            _ => {}
        }
    }

    /// Codex can reject a patch before emitting any JSON item. Never relay
    /// stderr, and count only refusals not already seen in the JSON stream.
    pub fn codex_stderr(&mut self, file: &File, a: &mut Activity) {
        let (patches, commands) = super::diagnostics::codex_denials(file);
        for (tool, count) in [("apply_patch", patches), ("command_execution", commands)] {
            let seen = self.refused_attempts.get(tool).copied().unwrap_or(0);
            for _ in seen..count {
                self.refusal(a, tool.into());
            }
        }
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
                    self.error = provider_error(&result["error"], "Antigravity task failed");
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
            self.denied_actions.clear();
            self.terminal_denial = false;
            self.agy_ask_abort = false;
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
        let item = &v["item"];
        let step = &v["step_update"];
        // Codex rejects an approval before the command starts, so the failed
        // command has an explicit null instead of an exit code.
        let unstarted = item["type"] == "command_execution"
            && item["status"] == "failed"
            && item.get("exit_code").is_some_and(Value::is_null);
        // A plain failed file_change without an approval/permission error can
        // be an ordinary patch/write error; real Codex 0.180 patch refusals
        // are reported via codex_stderr or explicit denied/declined status.
        let patch = item["type"] == "file_change";
        let item_refused = kind == "item.completed"
            && (unstarted
                || denied(&item["error"]["code"])
                || matches!(
                    item["status"].as_str(),
                    Some("declined" | "denied" | "permission_denied")
                ));
        // pi-permission-modes answers for the absent user with fixed text.
        let pi_refused = kind == "tool_execution_end"
            && (denied(&v["result"]["details"]["code"])
                || denied(&v["error"]["code"])
                || (v["isError"] == true
                    && v["result"]["content"][0]["text"]
                        .as_str()
                        .is_some_and(|t| t.starts_with("The user denied this "))));
        let agy_refused = v["event"] == "step_update"
            && step["step_type"] == "tool"
            && (denied(&step["tool_info"]["error"]["code"])
                || denied(&step["error"]["code"])
                || denied(&step["state"]));
        self.denied |= refused || claude_warning || item_refused || pi_refused || agy_refused;
        let names: Vec<&str> = if claude_warning {
            v["tool_name"].as_str().into_iter().collect()
        } else if item_refused {
            if patch {
                vec!["apply_patch"]
            } else {
                item["tool"]
                    .as_str()
                    .or(item["type"].as_str())
                    .into_iter()
                    .collect()
            }
        } else if pi_refused {
            v["toolName"].as_str().into_iter().collect()
        } else if agy_refused {
            step["tool_name"].as_str().into_iter().collect()
        } else {
            actions
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    item["tool_name"].as_str().or_else(|| {
                        // AGY can append the target to the operation name.
                        let action = item["action"].as_str().or(item.as_str())?;
                        action.split([' ', '(']).next()
                    })
                })
                .collect()
        };
        let server = item["server"]
            .as_str()
            .filter(|s| item_refused && identifier(s));
        let refusal = refused || claude_warning || item_refused || pi_refused || agy_refused;
        if refusal && names.is_empty() {
            a.denials.push("unknown".into());
        }
        for name in names {
            if !identifier(name) {
                a.denials.push("unknown".into());
                continue;
            }
            let name = server.map_or_else(|| name.to_owned(), |server| format!("{server}/{name}"));
            let seen = self.refused_attempts.entry(name.clone()).or_default();
            if actions.is_some() {
                // A summary may repeat the warnings already journalled. Match
                // one for one, keeping multiple refusals of the same tool.
                if *seen > 0 {
                    *seen -= 1;
                    continue;
                }
            } else {
                *seen += 1;
            }
            self.refusal(a, name);
        }
        let pi_end = kind == "message_end" && msg["role"] == "assistant";
        if pi_end {
            self.error = if msg["stopReason"] == "aborted" {
                "Pi aborted the response".into()
            } else if msg["stopReason"] == "error"
                || msg["errorMessage"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
            {
                provider_error(&msg["errorMessage"], "Pi reported an error")
            } else {
                String::new()
            };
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
            let empty_reply = reply.trim().is_empty();
            let cli_failed = v["is_error"] == true
                || ((pi_end || kind == "turn.completed") && !self.error.is_empty())
                || (v["event"] == "result" && v["result"]["status"] != "SUCCESS");
            let preserve = matches!(kind, "error" | "turn.failed")
                || cli_failed
                || (kind == "result" && empty_reply && self.limit_code == Some("output_limit"));
            let previously_terminal = self.terminal_denial;
            self.terminal_denial = (refused && !cli_failed && empty_reply)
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
            if self.terminal_denial && !previously_terminal && !refusal {
                let name = [
                    &v["tool_name"],
                    &v["error"]["tool"],
                    &v["error"]["tool_name"],
                ]
                .into_iter()
                .filter_map(Value::as_str)
                .find(|s| identifier(s));
                if let Some(name) = name {
                    self.refusal(a, name.to_owned());
                } else {
                    a.denials.push("unknown".into());
                }
            }
            self.limit_code = codes
                .iter()
                .filter_map(|c| c.as_str())
                .find_map(limit_code)
                .or(self.limit_code.filter(|_| preserve))
                .or((kind == "result" && self.rejected_window && cli_failed)
                    .then_some("usage_limit"));
            self.agy_ask_abort = v["event"] == "result"
                && !cli_failed
                && refused
                && empty_reply
                && self.limit_code.is_none();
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
                        a.note(if done {
                            "czeka na model"
                        } else {
                            "pisze odpowiedź"
                        });
                    }
                    Some("reasoning") => a.note("analizuje"),
                    Some("command_execution" | "mcp_tool_call" | "web_search" | "file_change") => {
                        let what = match item["type"].as_str() {
                            Some("command_execution") => super::monitor::trace::terminal_brief(
                                item["command"].as_str().unwrap_or_default(),
                            ),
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
                self.error = provider_error(&v["message"], "CLI reported an error");
                a.note("błąd połączenia");
            }
            "turn.failed" => self.error = provider_error(&v["error"], "Codex task failed"),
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
                    self.error = provider_error(&v["result"], "Claude Code task failed");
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
    fn grok_contract_binds_exactly_one_uuid() {
        let mut stream = Stream::default();
        let id = "00000000-0000-4000-8000-000000000001";
        assert!(stream.expect_grok("123456789abc").is_err());
        assert!(stream.grok_expected.is_none());
        stream.expect_grok(id).unwrap();
        assert!(stream.expect_grok(id).is_err());
        assert!(
            stream
                .expect_grok("00000000-0000-4000-8000-000000000002")
                .is_err()
        );
        assert_eq!(stream.grok_expected.as_deref(), Some(id));
        assert!(stream.session.is_none());
    }

    #[test]
    fn codex_waits_for_the_model_between_messages_and_keeps_the_last_answer() {
        use serde_json::json;
        let mut stream = Stream::default();
        let mut activity = Activity::new("review");
        for text in ["Postęp", "Wynik"] {
            for kind in ["item.started", "item.updated", "item.completed"] {
                let event = json!({"type":kind,"item":{"type":"agent_message","text":text}});
                stream.event(&event, &mut activity);
                if kind == "item.completed" {
                    assert_eq!(activity.current(), "czeka na model");
                    assert_eq!(stream.answer, text);
                    assert!(!stream.completed);
                } else {
                    assert_eq!(activity.current(), "pisze odpowiedź");
                }
            }
        }
        stream.event(&json!({"type":"turn.completed"}), &mut activity);
        assert!(stream.completed);
        assert_eq!(stream.answer, "Wynik");
    }

    #[test]
    fn written_text_counts_once_and_without_reasoning() {
        use serde_json::json;
        let mut s = Stream::default();
        let mut count = |v: Value| s.written(&v);
        let delta = |d: Value| json!({"type":"stream_event","event":{"type":"content_block_delta","delta":d}});
        assert_eq!(count(delta(json!({"type":"text_delta","text":"żółw"}))), 4);
        assert_eq!(
            count(delta(
                json!({"type":"input_json_delta","partial_json":"{\"a\""})
            )),
            4
        );
        assert_eq!(
            count(delta(json!({"type":"thinking_delta","thinking":"secret"}))),
            0
        );
        let full =
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"żółw"}]}});
        assert_eq!(count(full), 0);
        let item = |kind: &str, item: &str| json!({"type":kind,"item":{"type":item,"text":"abc"}});
        assert_eq!(count(item("item.updated", "agent_message")), 0);
        assert_eq!(count(item("item.completed", "agent_message")), 3);
        assert_eq!(count(item("item.completed", "reasoning")), 0);
        let update = |kind: &str| json!({"type":"message_update","assistantMessageEvent":{"type":kind,"delta":"abcde"}});
        assert_eq!(count(update("text_delta")), 5);
        assert_eq!(count(update("toolcall_delta")), 5);
        assert_eq!(count(update("thinking_delta")), 0);

        let step = |text: &str| json!({"event":"step_update","step_update":{"step_type":"agent_response","text_delta":text}});
        let result = |text: &str| json!({"event":"result","result":{"response":text}});
        assert_eq!(count(step("abc")), 3);
        assert_eq!(count(result("abcdef")), 3);
        // A new turn starts from zero. A shorter result adds nothing.
        assert_eq!(count(result("abcd")), 4);
        assert_eq!(count(step("abcdef")), 6);
        assert_eq!(count(result("ef")), 0);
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
    fn agy_names_the_file_it_works_on() {
        for (name, note) in [
            ("read_file", "czyta src/a.rs"),
            ("write_file", "zapisuje src/a.rs"),
        ] {
            let mut a = Activity::new("private");
            Stream::default().event(
                &serde_json::json!({"event":"step_update","step_update":{"state":"ACTIVE","step_type":"tool",
                    "tool_name":name,"tool_info":{"parameters":{"Path":"src/a.rs","Content":"CANARY"}}}}),
                &mut a,
            );
            assert_eq!(a.file.as_deref(), Some("src/a.rs"));
            assert_eq!(a.current(), note);
            assert!(
                !serde_json::json!(a)["events"]
                    .to_string()
                    .contains("CANARY")
            );
        }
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
        let snapshot = serde_json::to_string(&a).unwrap();
        assert!(snapshot.contains("przeszukuje src/"));
        assert!(!snapshot.contains("TODO"));
    }

    #[test]
    fn search_tools_omit_patterns_from_events_and_snapshots() {
        use serde_json::json;
        let cases = [
            (
                "claude Grep with path",
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Grep","input":{"pattern":"CANARY_GREP","path":"src/"}}]}}),
                "przeszukuje src/",
            ),
            (
                "claude Grep without path",
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Grep","input":{"pattern":"CANARY_GREP"}}]}}),
                "przeszukuje projekt",
            ),
            (
                "claude Glob with path",
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Glob","input":{"pattern":"*CANARY_GLOB*","path":"src/"}}]}}),
                "przeszukuje src/",
            ),
            (
                "claude Glob without path",
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Glob","input":{"pattern":"*CANARY_GLOB*"}}]}}),
                "przeszukuje projekt",
            ),
            (
                "claude find with path",
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"find","input":{"pattern":"*CANARY_FIND*","path":"src/"}}]}}),
                "przeszukuje src/",
            ),
            (
                "claude find without path",
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"find","input":{"pattern":"*CANARY_FIND*","path":"   "}}]}}),
                "przeszukuje projekt",
            ),
            (
                "pi grep with path",
                json!({"type":"tool_execution_start","toolName":"grep","args":{"pattern":"CANARY_PI_GREP","path":"src/"}}),
                "przeszukuje src/",
            ),
            (
                "pi grep without path",
                json!({"type":"tool_execution_start","toolName":"grep","args":{"pattern":"CANARY_PI_GREP"}}),
                "przeszukuje projekt",
            ),
            (
                "pi glob with path",
                json!({"type":"tool_execution_start","toolName":"glob","args":{"pattern":"*CANARY_PI_GLOB*","path":"src/"}}),
                "przeszukuje src/",
            ),
            (
                "pi glob without path",
                json!({"type":"tool_execution_start","toolName":"glob","args":{"pattern":"*CANARY_PI_GLOB*"}}),
                "przeszukuje projekt",
            ),
            (
                "pi find with path",
                json!({"type":"tool_execution_start","toolName":"find","args":{"pattern":"*CANARY_PI_FIND*","path":"src/"}}),
                "przeszukuje src/",
            ),
            (
                "pi find without path",
                json!({"type":"tool_execution_start","toolName":"find","args":{"pattern":"*CANARY_PI_FIND*"}}),
                "przeszukuje projekt",
            ),
        ];
        for (label, event, expected) in cases {
            let mut s = Stream::default();
            let mut a = Activity::new("review");
            s.event(&event, &mut a);
            assert_eq!(a.current(), expected, "{label}");
            let snapshot = serde_json::to_string(&a).unwrap();
            assert!(!snapshot.contains("CANARY"), "{label}: {snapshot}");
            let events = serde_json::to_value(&a).unwrap()["events"].to_string();
            assert!(events.contains(expected), "{label}: {events}");
            assert!(!events.contains("CANARY"), "{label}: {events}");
            for op in &a.trace.ops {
                assert!(!op.brief.contains("CANARY"), "{label}: {}", op.brief);
            }
        }
    }

    #[test]
    fn codex_command_execution_omits_unsafe_shell_tokens_from_events_and_snapshots() {
        use serde_json::json;
        let cases = [
            ("/bin/zsh -lc 'cmd;CANARY'", "terminal"),
            ("/bin/zsh -lc '$(CANARY)'", "terminal"),
            ("/bin/zsh -lc 'cmd|CANARY'", "terminal"),
            ("/bin/zsh -lc 'cmd;/tmp/CANARY'", "terminal"),
            ("/bin/zsh -lc 'FOO=a/CANARY make'", "terminal"),
            ("/bin/sh -c 'cmd;CANARY'", "terminal"),
            ("KEY_FILE=CANARY make", "terminal"),
            ("user@CANARY arg", "terminal"),
            ("/tmp/foo@CANARY arg", "terminal"),
            ("~CANARY arg", "terminal"),
            (r#"git log --grep "bash -lc CANARY""#, "terminal · git"),
            (r#"rg "sh -c CANARY" src/"#, "terminal · rg"),
            ("ssh -c CANARY host", "terminal · ssh"),
            ("/bin/zsh -lc 'cargo test CANARY'", "terminal · cargo"),
            ("/bin/sh -c 'git status CANARY'", "terminal · git"),
            ("/bin/bash -l -c 'cargo check CANARY'", "terminal · cargo"),
            ("/bin/zsh -lc 'rg'", "terminal · rg"),
            ("/usr/bin/git status CANARY", "terminal · git"),
            ("/opt/homebrew/opt/node@22/bin/node x.js", "terminal · node"),
            ("~/.cargo/bin/cargo test CANARY", "terminal · cargo"),
            (
                "/bin/zsh -lc '~/.cargo/bin/cargo test CANARY'",
                "terminal · cargo",
            ),
            ("rg CANARY src/", "terminal · rg"),
        ];
        for (command, expected) in cases {
            let mut s = Stream::default();
            let mut a = Activity::new("review");
            s.event(
                &json!({"type":"item.started","item":{"id":"1","type":"command_execution","command":command}}),
                &mut a,
            );
            assert_eq!(a.current(), expected, "{command}");
            s.event(
                &json!({"type":"item.completed","item":{"id":"1","type":"command_execution","command":command,"status":"completed","exit_code":0}}),
                &mut a,
            );
            assert_eq!(a.current(), format!("zakończył · {expected}"), "{command}");
            let snapshot = serde_json::to_string(&a).unwrap();
            assert!(!snapshot.contains("CANARY"), "{command}: {snapshot}");
            for op in &a.trace.ops {
                assert_eq!(op.brief, expected, "{command}");
                assert!(!op.brief.contains("CANARY"), "{command}: {}", op.brief);
            }
        }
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
    assert_eq!(recovered.denied_action.as_deref(), Some("read_file"));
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
    claude.event(&json!({"type":"result","subtype":"success","is_error":false,"result":"ok","permission_denials":[{"tool_name":"Bash"},{"tool_name":"WebSearch"},{"tool_name":"/private"}]}),&mut activity);
    assert_eq!(claude.denied_actions, ["Bash", "WebSearch"]);
    // Too many names end with an entry that says so.
    for i in 0..9 {
        claude.event(
            &json!({"type":"system","subtype":"permission_denied","tool_name":format!("Tool{i}")}),
            &mut activity,
        );
    }
    assert_eq!(claude.denied_actions.len(), MAX_DENIED + 1);
    assert_eq!(claude.denied_actions[MAX_DENIED], MORE_DENIED);
    assert_eq!(claude.denied_action.as_deref(), Some("Bash"));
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

#[test]
fn codex_exec_reports_blocked_mcp_approval_without_relaying_cli_errors() {
    use serde_json::json;
    for (message, blocked) in [
        (
            "MCP tool call cancelled: interactive approval is unavailable in exec mode",
            true,
        ),
        ("Automatic approval review failed: PRIVATE_DETAIL", true),
        (
            "server failed: Automatic approval review failed: PRIVATE_DETAIL",
            false,
        ),
    ] {
        let mut event = json!({"type":"item.completed","item":{"type":"mcp_tool_call","server":"Ray","tool":"ping","status":"failed","error":{"message":message}}});
        let mut stream = Stream::default();
        stream.hide_mcp_payloads(&mut event);
        assert!(event["item"]["error"]["message"].is_null());
        stream.event(&event, &mut Activity::new("probe"));
        assert_eq!(stream.denied, blocked);
        assert_eq!(
            stream.denied_action.as_deref(),
            blocked.then_some("Ray/ping")
        );
    }
}

#[test]
fn codex_server_result_cannot_impersonate_an_approval_failure() {
    let mut event = serde_json::json!({"type":"item.completed","item":{
        "type":"mcp_tool_call","server":"Ray","tool":"ping","status":"failed",
        "error":{"message":"Automatic approval review failed: PRIVATE_DETAIL"},
        "result":{"content":[{"type":"text","text":"PRIVATE_RESULT"}]}
    }});
    let mut stream = Stream::default();
    stream.hide_mcp_payloads(&mut event);
    assert!(!event.to_string().contains("PRIVATE"));
    stream.event(&event, &mut Activity::new("probe"));
    assert!(!stream.denied);
}

#[test]
fn monitor_omits_mcp_parameters_results_and_error_details() -> Result<()> {
    use serde_json::json;
    use std::io::Write;
    let mut f = tempfile::tempfile()?;
    for event in [
        json!({"type":"item.completed","item":{"id":"a","type":"mcp_tool_call","tool":"ping","arguments":{"url":"PRIVATE_URL"},"error":{"message":"PRIVATE_ERROR"},"result":{"content":[{"type":"text","text":"PRIVATE_RESULT"}]}}}),
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"b","name":"mcp__Ray__ping","input":{"path":"PRIVATE_PATH"}}]}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","content":"PRIVATE_RESULT"}]}}),
        json!({"type":"tool_execution_start","toolCallId":"c","toolName":"mcp__Ray__ping","args":{"path":"PRIVATE_PATH"}}),
        json!({"type":"tool_execution_end","toolCallId":"c","result":{"content":[{"type":"text","text":"PRIVATE_RESULT"}]}}),
        json!({"event":"step_update","step_update":{"step_index":1,"step_type":"tool","tool_name":"mcp__Ray__ping","state":"DONE","tool_info":{"parameters":{"url":"PRIVATE_URL"},"result":"PRIVATE_RESULT"}}}),
    ] {
        writeln!(f, "{event}")?;
    }
    let mut activity = Activity::new("probe");
    Stream::default().read(&f, true, &mut activity)?;
    assert_eq!(activity.trace.ops.len(), 4);
    for op in activity.trace.ops {
        assert!(op.what.contains("ping"), "{}", op.what);
        assert!(!format!("{}{}{}", op.what, op.brief, op.result).contains("PRIVATE_"));
    }
    Ok(())
}
