use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

pub(super) fn strip(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(mut c) = chars.next() {
        if c == '\x1b' {
            let Some(next) = chars.next() else { break };
            c = match next {
                '[' => '\u{9b}',
                ']' | 'P' | 'X' | '^' | '_' => '\u{9d}',
                _ => continue,
            };
        }
        match c {
            '\u{9b}' => {
                chars.by_ref().find(|c| ('@'..='~').contains(c));
            }
            '\u{9d}' | '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => {
                while let Some(ch) = chars.next() {
                    if matches!(ch, '\x07' | '\u{9c}')
                        || (ch == '\x1b' && chars.next() == Some('\\'))
                    {
                        break;
                    }
                }
            }
            '\n' => out.push('\n'),
            '\t' => out.push(' '),
            '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => {}
            c if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}

// Suppress the rest of the field at a credential marker, including multiline
// values. Keep a useful command prefix. Never try to reconstruct hidden text.
pub(in crate::team) fn clean(text: &str) -> String {
    let capped = &text[..text.floor_char_boundary(text.len().min(32768))];
    let mut s = strip(capped);
    let lower = s.to_ascii_lowercase();
    let marker = [
        "authorization",
        "bearer ",
        "basic ",
        "api_key",
        "api-key",
        "apikey",
        "access_key",
        "access-key",
        "private key",
        "-----begin",
        "password",
        "passwd",
        "pwd=",
        "--pass",
        "token=",
        "token:",
        r#"token""#,
        "token'",
        "token ",
        "--token",
        "secret",
        "cookie",
        "x-auth",
        "credential",
        "--key ",
        "--key=",
        "pass=",
        "pass:",
        "token\t",
        "token\n",
        "auth=",
        "auth:",
        "client_secret",
        "x-api-key",
        "x-goog-api-key",
        "x-amz-signature",
        "signature=",
        "key=",
        "ghs_",
        "ghr_",
        "npm_",
        "hf_",
        "xoxs-",
        "xoxa-",
        "ghp_",
        "gho_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "<analysis",
        "<think",
        "<reasoning",
        "\"thinking\"",
        "\"reasoning\"",
        "\"encrypted_content\"",
    ]
    .iter()
    .filter_map(|m| lower.find(m))
    .min();
    let prefix = ["sk-", "asia", "akia", "aiza", "eyj"]
        .into_iter()
        .filter_map(|prefix| {
            lower.match_indices(prefix).find_map(|(i, _)| {
                let boundary = i == 0 || !lower.as_bytes()[i - 1].is_ascii_alphanumeric();
                (boundary && (prefix == "sk-" || lower[i..].split_whitespace().next()?.len() >= 12))
                    .then_some(i)
            })
        })
        .min();
    let user = lower
        .contains("curl")
        .then(|| lower.find("-u ").or_else(|| lower.find("--user ")))
        .flatten();
    let url = lower
        .match_indices("://")
        .find(|(i, _)| {
            lower[*i + 3..]
                .split(['/', '?', '#', ' ', '\n'])
                .next()
                .is_some_and(|p| p.contains('@'))
        })
        .map(|(i, _)| i + 3);
    if let Some(i) = marker
        .into_iter()
        .chain(url)
        .chain(prefix)
        .chain(user)
        .min()
    {
        s.truncate(i);
        s.push_str("[ukryto]");
    }
    if s.len() > 4096 || capped.len() != text.len() {
        s.truncate(s.floor_char_boundary(s.len().min(4096)));
        s.push_str("… [ucięto]");
    }
    s
}

#[derive(Default, Serialize, Deserialize)]
pub(in crate::team::monitor) struct Operation {
    pub ms: u64,
    pub what: String,
    pub end: Option<u64>,
    pub result: String,
    #[serde(skip)]
    id: Option<u64>,
    #[serde(skip)]
    call: bool,
    #[serde(skip)]
    signature: Option<u64>,
}

#[derive(Default)]
pub(in crate::team) struct Trace {
    pub(super) ops: VecDeque<Operation>,
    pub total: u32,
    recent: VecDeque<u64>,
    pub(super) clipped: bool,
}

fn hash<T: Hash>(data: T) -> u64 {
    let mut h = DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

fn output(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return clean(s);
    }
    let mut text = String::new();
    for block in v
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "text")
    {
        if let Some(t) = block["text"].as_str() {
            if !text.is_empty() {
                text.push('\n')
            }
            text.push_str(&t[..t.floor_char_boundary(t.len().min(8192))]);
            if text.len() > 4096 {
                break;
            }
        }
    }
    clean(&text)
}

fn describe(name: &str, args: &Value) -> String {
    let mut fields = vec![clean(name)];
    if let Some(s) = args.as_str() {
        fields.push(clean(s))
    }
    for key in [
        "command",
        "cmd",
        "file_path",
        "path",
        "file",
        "target_file",
        "TargetFile",
        "AbsolutePath",
        "CommandLine",
        "pattern",
        "query",
        "url",
        "offset",
        "limit",
        "start_line",
        "end_line",
        "line",
        "glob",
        "cwd",
        "server",
        "tool",
        "name",
        "agent",
        "changes",
    ] {
        match &args[key] {
            Value::String(s) => fields.push(format!("{key}={}", clean(s))),
            Value::Number(n) => fields.push(format!("{key}={n}")),
            Value::Array(a) if key == "changes" => {
                for change in a.iter().take(32) {
                    if let Some(path) = change["path"].as_str() {
                        fields.push(clean(path))
                    }
                }
            }
            _ => (),
        }
    }
    if name == "MCP" && args["arguments"].is_object() {
        fields.push(describe("args", &args["arguments"]));
    }
    clean(&fields.join(" "))
}

pub(super) fn repeats(times: &[u64], now: u64) -> usize {
    let count = times
        .iter()
        .filter(|&&ms| now.checked_sub(ms).is_some_and(|age| age <= 60000))
        .count();
    if count >= 4 { count } else { 0 }
}

fn meaningful(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => a.iter().any(meaningful),
        Value::Object(o) => o.values().any(meaningful),
        _ => true,
    }
}

impl Trace {
    pub(super) fn repeated_at(&self) -> Vec<u64> {
        let mut calls = self.ops.iter().rev().filter(|o| o.call).peekable();
        let Some(key) = calls.peek().and_then(|op| op.signature) else {
            return Vec::new();
        };
        calls
            .take_while(|op| op.signature == Some(key))
            .map(|op| op.ms)
            .collect()
    }

    #[cfg(test)]
    fn repeats(&self, now: u64) -> usize {
        repeats(&self.repeated_at(), now)
    }

    fn call(
        &mut self,
        ms: u64,
        id: Option<u64>,
        name: &str,
        args: &Value,
        done: Option<String>,
        count: bool,
    ) {
        let existing = id.and_then(|id| self.ops.iter_mut().find(|op| op.id == Some(id)));
        let complete = match name {
            "terminal" => meaningful(&args["command"]),
            "MCP" => meaningful(&args["tool"]) && meaningful(&args["arguments"]),
            "?" => false,
            _ => meaningful(args),
        };
        let signature = complete.then(|| hash((name, args)));
        let op = if let Some(op) = existing {
            if op.end.is_some() {
                return;
            }
            if signature.is_some() && (op.signature.is_none() || done.is_none()) {
                op.signature = signature;
                op.what = describe(name, args);
            }
            op
        } else {
            if !count && done.is_none() {
                return;
            }
            if let Some(id) = id {
                if self.recent.contains(&id) {
                    return;
                }
                if self.recent.len() == 1024 {
                    self.recent.pop_front();
                }
                self.recent.push_back(id);
            }
            if self.ops.len() == 48 {
                self.ops.pop_front();
                self.clipped = true;
            }
            if count {
                self.total = self.total.saturating_add(1)
            }
            self.ops.push_back(Operation {
                ms,
                id,
                what: describe(name, args),
                call: count,
                signature,
                ..Default::default()
            });
            self.ops.back_mut().unwrap()
        };
        if let Some(result) = done {
            op.end = Some(ms);
            op.result = clean(&result);
        }
    }

    pub fn observe(&mut self, v: &Value, ms: u64) {
        let key = |cli: &str, id: &Value| match id {
            Value::String(s) if !s.is_empty() => Some(hash((cli, s))),
            Value::Number(n) => Some(hash((cli, n))),
            _ => None,
        };
        let result = |bad: bool, data: &Value| {
            format!("{} {}", if bad { "błąd" } else { "koniec" }, output(data))
        };
        let content = || v["message"]["content"].as_array().into_iter().flatten();
        match v["type"].as_str().unwrap_or("") {
            kind @ ("item.started" | "item.updated" | "item.completed") => {
                let i = &v["item"];
                let done = kind == "item.completed";
                let (name, args) = match i["type"].as_str() {
                    Some("command_execution") => {
                        ("terminal", json!({"command":i["command"],"cwd":i["cwd"]}))
                    }
                    Some("file_change") => ("edycja", json!({"changes":i["changes"]})),
                    Some("web_search") => ("szukanie", i["query"].clone()),
                    Some("mcp_tool_call") => (
                        "MCP",
                        json!({"tool":i["tool"],"server":i["server"],"arguments":i["arguments"]}),
                    ),
                    _ => return,
                };
                let id = key("codex", &i["id"]);
                let end = done.then(|| {
                    let mut r = i["status"].as_str().unwrap_or("koniec").to_owned();
                    if let Some(code) = i["exit_code"].as_i64() {
                        r.push_str(&format!(" exit={code}"))
                    }
                    for field in [
                        &i["aggregated_output"],
                        &i["result"]["content"],
                        &i["error"]["message"],
                    ] {
                        let s = output(field);
                        if !s.is_empty() {
                            r.push(' ');
                            r.push_str(&s)
                        }
                    }
                    r
                });
                self.call(
                    ms,
                    id,
                    name,
                    &args,
                    end,
                    kind == "item.started" || (done && id.is_some()),
                );
            }
            "assistant" => {
                for b in content().filter(|b| b["type"] == "tool_use") {
                    self.call(
                        ms,
                        key("claude", &b["id"]),
                        b["name"].as_str().unwrap_or("?"),
                        &b["input"],
                        None,
                        true,
                    );
                }
            }
            "user" => {
                for b in content().filter(|b| b["type"] == "tool_result") {
                    self.call(
                        ms,
                        key("claude", &b["tool_use_id"]),
                        "wynik bez wywołania",
                        &Value::Null,
                        Some(result(b["is_error"] == true, &b["content"])),
                        false,
                    );
                }
            }
            "tool_execution_start" => self.call(
                ms,
                key("pi", &v["toolCallId"]),
                v["toolName"].as_str().unwrap_or("?"),
                &v["args"],
                None,
                true,
            ),
            "tool_execution_end" => self.call(
                ms,
                key("pi", &v["toolCallId"]),
                "wynik bez wywołania",
                &Value::Null,
                Some(result(
                    v["isError"] == true,
                    v["result"].get("content").unwrap_or(&v["result"]),
                )),
                false,
            ),
            _ if v["event"] == "step_update" && v["step_update"]["step_type"] == "tool" => {
                let s = &v["step_update"];
                let id = key("agy", &s["step_index"]);
                let info = &s["tool_info"];
                let done = matches!(s["state"].as_str(), Some("DONE" | "FAILED" | "ERROR"));
                let end = done.then(|| {
                    if crate::team::stream::agy_tool_denied(s) {
                        return crate::team::FailureReason::PermissionDenied.label();
                    }
                    result(
                        s["state"] != "DONE",
                        info.get("result")
                            .or(info.get("output"))
                            .unwrap_or(&s["result"]),
                    )
                });
                self.call(
                    ms,
                    id,
                    s["tool_name"].as_str().unwrap_or("?"),
                    &info["parameters"],
                    end,
                    id.is_some() || s["state"] == "STARTED",
                );
            }
            _ => (),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_distinct_calls_with_identical_full_arguments_count() {
        let mut t = Trace::default();
        for n in 1..=4 {
            let item = json!({"id":n.to_string(),"type":"command_execution","command":"ls foo"});
            for kind in [
                "item.started",
                "item.updated",
                "item.completed",
                "item.completed",
            ] {
                t.observe(&json!({"type":kind,"item":item}), n * 1000);
            }
            assert_eq!(t.total, n as u32);
        }
        assert_eq!(t.repeats(5000), 4);
        assert_eq!(t.repeats(5000), 4);
        assert_eq!(t.repeats(66000), 0);
        for n in 1..=5 {
            t.observe(&json!({"type":"tool_execution_start","toolName":"read","args":{"path":"a","offset":n}}),6000);
        }
        assert_eq!(t.repeats(6000), 0);
        for _ in 0..5 {
            t.observe(&json!({"event":"step_update","step_update":{"step_type":"tool","step_index":1,"tool_name":"read","tool_info":{"parameters":{"path":"B"}}}}),7000);
        }
        assert_eq!(t.total, 10);
        assert_eq!(t.repeats(7000), 0);
    }

    #[test]
    fn denied_tool_output_is_not_replayed_in_live_monitor_details() {
        let mut trace = Trace::default();
        trace.observe(
            &serde_json::json!({"event":"step_update","step_update":{
                "step_type":"tool","step_index":1,"state":"FAILED","tool_name":"write_file",
                "tool_info":{"result":"Tool permission denied: CANARY_TOOL"}
            }}),
            1000,
        );
        assert!(
            !serde_json::to_string(&trace.ops)
                .unwrap()
                .contains("CANARY")
        );
        assert_eq!(trace.total, 1);
    }

    #[test]
    fn results_match_by_id_and_ignore_private_blocks() {
        let mut t = Trace::default();
        for id in ["a", "b"] {
            t.observe(&json!({"type":"assistant","message":{"content":[{"type":"thinking","text":"HIDDEN"},{"type":"tool_use","id":id,"name":"Read","input":{"file_path":id,"private":"HIDDEN"}}]}}),10);
        }
        for id in ["b", "a"] {
            t.observe(&json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":[{"type":"text","text":format!("ok-{id}")},{"type":"thinking","text":"HIDDEN"}]}]}}),20);
        }
        assert_eq!(t.ops.len(), 2);
        assert!(t.ops[0].result.contains("ok-a"));
        assert!(!serde_json::to_string(&t.ops).unwrap().contains("HIDDEN"));
    }

    #[test]
    fn delayed_parameters_do_not_turn_progress_into_repetitions() {
        let mut t = Trace::default();
        for n in 1..=4 {
            for (event, query) in [
                ("item.started", String::new()),
                ("item.completed", format!("query-{n}")),
            ] {
                t.observe(
                    &json!({"type":event,"item":{"id":n,"type":"web_search","query":query}}),
                    10,
                );
            }
        }
        assert_eq!(t.total, 4);
        assert_eq!(t.repeats(20), 0);
        assert!(t.ops.back().unwrap().what.contains("query-4"));
    }

    #[test]
    fn sanitize_before_truncating() {
        for s in ["task-1", "Kasia", "sort -u plik", "https://host/@scope/pkg"] {
            assert_eq!(clean(s), s)
        }
        for s in [
            r#"{"access_token":"CANARY"}"#,
            "DB_PASS=CANARY",
            "TOKEN = CANARY",
            "curl -u login:CANARY",
        ] {
            assert!(!clean(s).contains("CANARY"))
        }
        for s in [
            "--token CANARY",
            "x\u{1b}]52;c;CANARY\u{7}",
            "api_key='CANARY'",
            "https://u:CANARY@host",
            "Authorization: Bearer CANARY",
            r#"{"password":"CANARY"}"#,
            "sk-CANARY",
            "<think>CANARY</think>",
            "a\n-----BEGIN PRIVATE KEY-----\nCANARY",
        ] {
            assert!(!clean(s).contains("CANARY"), "{s}");
        }
        assert_eq!(clean("\x1b[31mhello\x1b[0m\u{202e}"), "hello");
    }
}
