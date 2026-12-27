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
