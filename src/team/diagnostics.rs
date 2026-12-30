//! Read-only diagnostics interface for G and C.
#![allow(dead_code)] // Until the MCP loop uses all of it.
use super::Job;
use super::monitor::trace;
use serde_json::{Value, json};

pub(super) struct Metrics {
    pub work_ms: u64,
    /// None for a text adapter and for an agent that does not run.
    pub silent_ms: Option<u64>,
    pub tools: u32,
    pub repeats: usize,
    pub open: bool,
}

impl Metrics {
    /// Silent for too long. A tool may legitimately work without any output.
    pub fn stalled(&self) -> bool {
        let limit = if self.open { 1_800_000 } else { 300_000 };
        self.silent_ms.is_some_and(|ms| ms >= limit)
    }
}

pub(super) fn metrics(job: &Job, now_ms: u64) -> Metrics {
    let trace = &job.activity.trace;
    let streams = job.running.as_ref().is_some_and(|w| !w.plain);
    Metrics {
        work_ms: job.info["work_ms"]
            .as_u64()
            .unwrap_or_default()
            .saturating_add(job.running_ms()),
        silent_ms: streams.then(|| trace.silent().as_millis() as u64),
        tools: job.activity.tools,
        repeats: trace::repeats(&trace.repeated_at(), now_ms),
        open: trace.open(),
    }
}

/// Description of a failure for the user. None for a code that is not one.
pub(super) fn cause(code: &str) -> Option<&'static str> {
    Some(match code {
        "launch_failed" => "nie udało się uruchomić CLI",
        "exit_nonzero" => "CLI zakończyło się błędem",
        "empty_result" => "brak odpowiedzi",
        "stream_error" => "błąd komunikacji z CLI",
        "session_mismatch" => "utracona ciągłość rozmowy",
        "invalid_action" => "odrzucona akcja Parley",
        "permission_denied" => "odmowa uprawnień",
        "worker_error" => "awaria agenta",
        "rate_limit" => "zbyt wiele zapytań",
        "usage_limit" => "wyczerpany limit użycia",
        "output_limit" => "limit długości odpowiedzi",
        "budget_limit" => "limit budżetu",
        "turn_limit" => "limit liczby kroków",
        "timeout" => "limit czasu",
        "provider_limit" => "limit dostawcy",
        "session_interrupted" => "przerwana sesja",
        "missing_adapter" => "brak adaptera",
        "missing_cli" => "brak programu CLI",
        "model_required" => "wymaga wyboru modelu",
        _ => return None,
    })
}

pub(super) fn clean(text: &str, max_bytes: usize) -> String {
    let mut clean = trace::clean(text);
    clean.truncate(clean.floor_char_boundary(max_bytes.min(clean.len())));
    clean
}

// A CLI can echo an arbitrary config value, even without a recognizable
// credential prefix. Keep a diagnostic phrase, never the surrounding values,
// command lines, server names, headers or configuration excerpts.
pub(super) fn cli_error(raw: &str) -> Option<String> {
    let text = trace::clean(raw).to_ascii_lowercase();
    let mut fallback = None;
    for line in text.lines().rev() {
        let line = line.trim();
        let line = line.strip_prefix("error: ").unwrap_or(line);
        if line.starts_with("approval_policy = ") && line.contains("is no longer supported") {
            return Some("unsupported approval_policy".into());
        }
        let head = line.split(':').next()?.trim_end_matches(['.', ' ']);
        // Short diagnostics can be a single failure word or a phrase like
        // "connection reset by peer". Don't pass through unknown words.
        let mut failure = false;
        if head.len() <= 160
            && head.split_ascii_whitespace().all(|word| {
                match word {
                    "aborted" | "blocked" | "broken" | "cancelled" | "closed" | "denied"
                    | "disconnected" | "error" | "expired" | "failed" | "failure" | "forbidden"
                    | "interrupted" | "invalid" | "lost" | "missing" | "refused" | "rejected"
                    | "reset" | "timeout" | "truncated" | "unauthorized" | "unavailable"
                    | "unknown" | "unreachable" | "unsupported" => failure = true,
                    "access" | "api" | "argument" | "authentication" | "authorization" | "by"
                    | "client" | "command" | "config" | "configuration" | "connection"
                    | "database" | "file" | "http" | "input" | "internal" | "login" | "mcp"
                    | "model" | "network" | "option" | "output" | "peer" | "permission"
                    | "pipe" | "provider" | "request" | "response" | "sandbox" | "server"
                    | "service" | "session" | "startup" | "stream" | "temporarily" | "test"
                    | "to" | "tool" | "upstream" => {}
                    _ => return false,
                }
                true
            })
            && failure
        {
            return Some(head.to_owned());
        }
        // Longer messages often quote filenames or rejected option values.
        // Return only a known cause, never a slice containing those details.
        if fallback.is_none() {
            fallback = [
                "permission denied",
                "operation not permitted",
                "authentication failed",
                "not logged in",
                "invalid api key",
                "token has expired",
                "token expired",
                "rate limit",
                "usage limit",
                "quota exceeded",
                "insufficient quota",
                "model not found",
                "unknown model",
                "connection refused",
                "connection reset",
                "timed out",
                "broken pipe",
                "no such file or directory",
                "no space left on device",
                "out of memory",
                "error loading config",
                "invalid configuration",
                "parse error",
                "unexpected argument",
                "unknown option",
                "invalid value",
                "failed to initialize",
            ]
            .into_iter()
            .find(|cause| line.contains(cause));
        }
    }
    fallback.map(str::to_owned)
}

fn tail(file: &std::fs::File) -> Option<String> {
    use std::os::unix::fs::FileExt;
    // Read only the end after exit. Don't disturb a still-open inherited
    // descriptor or accept a fragment of a cut-off first line.
    let mut buf = [0; 4096];
    let offset = file.metadata().ok()?.len().saturating_sub(buf.len() as u64);
    let n = file.read_at(&mut buf, offset).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    Some(if offset == 0 {
        text.into_owned()
    } else {
        text.split_once('\n')?.1.to_owned()
    })
}

/// Read only bounded line prefixes from the CLI's own diagnostics. Command
/// output is not evidence of an approval decision. Keep the shared offset intact.
pub(super) fn codex_denials(file: &std::fs::File) -> (usize, usize) {
    use std::os::unix::fs::FileExt;
    let (mut patches, mut commands) = (0, 0);
    let mut offset = 0;
    let mut buf = [0; 8192];
    let mut prefix = Vec::new();
    let end = file.metadata().map_or(0, |m| m.len());
    while offset < end {
        let Ok(n) = file.read_at(&mut buf, offset) else {
            break;
        };
        if n == 0 {
            break;
        }
        offset += n as u64;
        for part in buf[..n].split_inclusive(|&c| c == b'\n') {
            prefix
                .extend_from_slice(&part[..part.len().min(512usize.saturating_sub(prefix.len()))]);
            if !part.ends_with(b"\n") && offset < end {
                continue;
            }
            let line = String::from_utf8_lossy(&prefix);
            let error = line
                .split_once("codex_core::tools::router: error=")
                .map_or(line.trim(), |(_, msg)| msg.trim());
            if error.starts_with("patch rejected:")
                && error.contains("rejected by user approval settings")
            {
                patches += 1;
            } else if error.starts_with("exec_command failed: CreateProcess")
                && error.contains("approval request failed")
            {
                commands += 1;
            }
            prefix.clear();
        }
    }
    (patches, commands)
}

pub(super) fn stderr(file: &std::fs::File) -> Option<String> {
    let text = tail(file)?;
    cli_error(&text).or_else(|| last_lines(&text, true))
}

// Users write their own adapters, so no list of known phrases fits them.
pub(super) fn adapter_stderr(file: &std::fs::File) -> Option<String> {
    last_lines(&tail(file)?, false)
}

// Unknown built-in CLI errors may contain arbitrary MCP configuration.
// Keep plain sentences, not individual values, headers, URLs or config
// excerpts. Standard diagnostics (including single words) were handled above.
fn diagnostic_sentence(line: &str) -> bool {
    let message = line
        .strip_prefix("Error: ")
        .or_else(|| line.strip_prefix("error: "))
        .unwrap_or(line);
    if message.split_whitespace().nth(1).is_none()
        || !message
            .chars()
            .all(|c| c.is_alphabetic() || " .,!-".contains(c))
    {
        return false;
    }
    !message.to_ascii_lowercase().split_whitespace().any(|word| {
        matches!(
            word,
            "bearer" | "authorization" | "password" | "secret" | "key" | "token" | "cookie"
        )
    })
}

// Keep the last lines and drop every line in which clean hid something.
fn last_lines(text: &str, config: bool) -> Option<String> {
    const OMITTED: &str = "[line omitted: possible secret]";
    let text = trace::clean(text);
    let mut lines: Vec<_> = text
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(5)
        .map(|line| {
            if line.contains("[ukryto]") || (config && !diagnostic_sentence(line)) {
                OMITTED
            } else {
                line
            }
        })
        .collect();
    if !lines.is_empty() && lines.iter().all(|line| *line == OMITTED) {
        return Some("CLI podało błąd, którego nie pokazuję, bo może zawierać sekret. Uruchom to CLI w terminalu".into());
    }
    lines.reverse();
    let text = lines.join("\n");
    let skip = text.chars().count().saturating_sub(500);
    let text: String = text.chars().skip(skip).collect();
    (!text.is_empty()).then_some(text)
}

/// The current or last turn, newest first.
pub(super) fn operations(job: &Job, limit: usize) -> Vec<Value> {
    let ops = job.activity.trace.ops.iter().rev().take(limit);
    ops.map(|op| {
        let status = match op.end {
            None => "open",
            Some(_) if op.failed => "error",
            Some(_) => "ok",
        };
        json!({"ts_ms":op.ms,"what":clean(&op.brief, 240),"status":status,
            "duration_ms":op.end.map(|end| end.saturating_sub(op.ms))})
    })
    .collect()
}

pub(super) fn turns(job: &Job, limit: usize) -> Vec<Value> {
    let turns = job.history.iter().rev().take(limit);
    turns.map(|t| json!(t)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::{Task, events::TurnSummary};

    #[test]
    fn operations_report_status_and_time_but_no_arguments_or_results() {
        let mut job = Job::new(Task::default());
        for (ms, event) in [
            (
                10,
                json!({"type":"tool_execution_start","toolCallId":"1","toolName":"bash",
                    "args":{"command":"cat CANARY"}}),
            ),
            (
                52,
                json!({"type":"tool_execution_end","toolCallId":"1","isError":true,
                    "result":"CANARY"}),
            ),
            (
                60,
                json!({"type":"item.started","item":{"id":"2","type":"command_execution",
                    "command":"ls CANARY"}}),
            ),
            (
                70,
                json!({"type":"item.completed","item":{"id":"2","type":"command_execution",
                    "command":"ls CANARY","status":"completed","exit_code":0,
                    "aggregated_output":"CANARY"}}),
            ),
            (
                80,
                json!({"type":"assistant","message":{"content":[
                    {"type":"thinking","thinking":"CANARY"},
                    {"type":"tool_use","id":"3","name":"Read","input":{"file_path":"a.rs"}}]}}),
            ),
        ] {
            job.activity.trace.observe(&event, ms);
        }
        let expected = [
            json!({"ts_ms":80,"what":"czyta a.rs","status":"open","duration_ms":null}),
            json!({"ts_ms":60,"what":"terminal · ls","status":"ok","duration_ms":10}),
            json!({"ts_ms":10,"what":"terminal · cat","status":"error","duration_ms":42}),
        ];
        assert_eq!(operations(&job, 20), expected);
        assert_eq!(operations(&job, 1), expected[..1]);
        let m = metrics(&job, 100);
        assert!(m.open && m.repeats == 0);
        // Nothing runs, so there is no silence to measure.
        assert!(m.silent_ms.is_none() && !m.stalled());
    }

    #[test]
    fn unsupported_policy_does_not_echo_the_value() {
        assert_eq!(
            cli_error(r#"Error: approval_policy = "PRIVATE" is no longer supported"#).as_deref(),
            Some("unsupported approval_policy")
        );
    }

    #[test]
    fn adapter_stderr_keeps_the_last_lines_without_secrets() {
        use std::io::Write;
        let read = |text: &str| {
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(text.as_bytes()).unwrap();
            adapter_stderr(&file)
        };
        assert_eq!(read("\n \n"), None);
        assert_eq!(
            read("1\n2\n3\n\n4\nuse token=CANARY\nmodel sample is not loaded\n").unwrap(),
            "2\n3\n4\n[line omitted: possible secret]\nmodel sample is not loaded"
        );
        let long = read(&format!("{}\nend", "ż x".repeat(3000))).unwrap();
        assert_eq!(long, "end");
        let long = read(&format!("{}\nend", "ż x".repeat(300))).unwrap();
        assert!(long.chars().count() == 500 && long.ends_with("\nend"));
    }

    #[test]
    fn an_open_operation_allows_a_longer_silence() {
        for (silent_ms, open, expected) in [
            (Some(299_999), false, false),
            (Some(300_000), false, true),
            (Some(300_000), true, false),
            (Some(1_800_000), true, true),
            (None, false, false),
        ] {
            let m = Metrics {
                work_ms: 0,
                silent_ms,
                tools: 0,
                repeats: 0,
                open,
            };
            assert_eq!(m.stalled(), expected, "{silent_ms:?} {open}");
        }
    }

    #[test]
    fn turns_are_newest_first_and_text_is_cleaned_before_it_is_cut() {
        let mut job = Job::new(Task::default());
        for turn in 1..=3 {
            job.history.push_back(TurnSummary {
                turn,
                status: "done".into(),
                code: "completed".into(),
                duration_ms: 5,
                tools: 1,
                total: None,
                output: None,
            });
        }
        let rows = turns(&job, 2);
        assert_eq!(rows.len(), 2);
        assert_eq!((&rows[0]["turn"], &rows[1]["turn"]), (&json!(3), &json!(2)));
        assert!(rows[0]["total"].is_null());
        assert_eq!(clean("zażółć", 4), "zaż");
        assert_eq!(clean("a \u{1b}[31mb token=CANARY", 4096), "a b [ukryto]");
        assert!(cause("completed").is_none() && cause("CANARY").is_none());
    }
}
