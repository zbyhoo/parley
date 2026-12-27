//! A session-scoped team. Only the coordinator has a terminal. The stdio MCP
//! server owns all workers for exactly one coordinator.
mod agent;
mod background;
mod config;
mod db;
mod hooks;
mod journal;
mod launcher;
mod manager;
mod mcp;
mod memory;
pub(crate) mod monitor;
mod pane;
mod project;
mod service;
mod session;
mod stats;
mod stream;
mod usage;
use usage::Usage;

use agent::Task;
use anyhow::{Context, Result, ensure};
use manager::{Job, Team};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek};
use std::process::Child;
use std::time::{Duration, Instant};

pub(super) use launcher::run;

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name != "all"
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "invalid name (use ASCII letters, digits, dot, underscore or hyphen)"
    );
    Ok(())
}

/// The only failure metadata shared with journals and monitor snapshots.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum FailureReason {
    ProviderError,
    PermissionDenied,
    RateLimited,
    LimitReached,
    Timeout,
    EmptyResponse,
    SessionMissing,
    SessionInvalid,
    SessionMismatch,
    NonzeroExit,
    PollError,
    Stopped,
    Restarted,
    Interrupted,
}

impl FailureReason {
    fn for_status(status: &str, failure: Option<Self>) -> Option<Self> {
        Some(match status {
            "done" => return None,
            "timeout" => Self::Timeout,
            "stopped" => Self::Stopped,
            "restarted" => Self::Restarted,
            "interrupted" => Self::Interrupted,
            _ => failure.unwrap_or(Self::ProviderError),
        })
    }

    // Unknown or malformed values must not discard an otherwise usable turn.
    fn parse(value: &Value) -> Option<Self> {
        value.as_str()?;
        serde::Deserialize::deserialize(value).ok()
    }

    fn read_optional<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Self>, D::Error> {
        let value: Value = serde::Deserialize::deserialize(d)?;
        Ok(Self::parse(&value))
    }

    fn label(self) -> String {
        format!("failure_reason={}", json!(self).as_str().unwrap())
    }
}

struct Worker {
    plain: bool,
    spawn_ms: u128,
    stream: stream::Stream,
    child: Child,
    background: bool,
    out: File,
    err: File,
    started: Instant,
}

impl Drop for Worker {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            if self.background {
                // Background workers are leaders of separate process groups.
                unsafe {
                    libc::kill(-(self.child.id() as i32), libc::SIGKILL);
                }
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn output(mut file: &File) -> Result<String> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

impl Job {
    fn status(&self) -> Value {
        let mut info = self.info.clone();
        info["activity"] = json!(self.activity.current());
        info["session_id"] = json!(self.session_id);
        info["usage"] = json!(self.usage());
        info["turn_usage"] = json!(self.activity.usage);
        if let Some(model) = &self.activity.model {
            info["reported_model"] = json!(model);
        }
        if let Some(effort) = &self.activity.effort {
            info["reported_effort"] = json!(effort);
        }
        info
    }

    fn finish(&mut self, status: &str, result: String) {
        self.running = None;
        self.info["status"] = json!(status);
        self.activity.finish(status, &result);
        self.result = result;
    }

    fn fail(&mut self, reason: FailureReason, result: String) {
        self.activity.failure_reason = Some(reason);
        self.finish("failed", result);
    }

    fn poll(&mut self) -> Result<()> {
        let Some(w) = &mut self.running else {
            return Ok(());
        };
        let exit = w.child.try_wait()?;
        // Validation can end the turn before the rest of the exit handling.
        if let Some(exit) = exit {
            self.info["exit_code"] = json!(exit.code());
        }
        if w.plain {
            if exit.is_some() {
                w.stream.answer = output(&w.out)?;
            }
        } else {
            w.stream.read(&w.out, exit.is_some(), &mut self.activity)?;
            if self.profile.persistent
                && let Some(id) = w.stream.session.take()
            {
                if w.stream.invalid_session {
                    self.fail(
                        FailureReason::SessionInvalid,
                        "invalid session ID from CLI".into(),
                    );
                    return Ok(());
                }
                if w.stream.session_mismatch
                    || self.session_id.as_ref().is_some_and(|old| old != &id)
                {
                    self.fail(
                        FailureReason::SessionMismatch,
                        "CLI opened a different session instead of resuming the saved one".into(),
                    );
                    return Ok(());
                }
                self.session_id = Some(id);
            }
        }
        if let Some(exit) = exit {
            let answer = std::mem::take(&mut w.stream.answer);
            let text = answer.trim();
            let failure = if let Some(limit) = w.stream.limit {
                self.info["limit"] = json!(true);
                limit
            } else if w.stream.denied {
                FailureReason::PermissionDenied
            } else if !w.stream.error.is_empty() {
                FailureReason::ProviderError
            } else if !exit.success() {
                FailureReason::NonzeroExit
            } else if text.is_empty() {
                FailureReason::EmptyResponse
            } else if !w.plain && self.profile.persistent && self.session_id.is_none() {
                self.fail(
                    FailureReason::SessionMissing,
                    "CLI did not report a session ID. Cannot guarantee conversation continuity."
                        .into(),
                );
                return Ok(());
            } else {
                self.finish("done", text.to_owned());
                return Ok(());
            };
            let mut reason = std::mem::take(&mut w.stream.error);
            if reason.is_empty() {
                reason = output(&w.err)?;
            }
            if reason.is_empty() {
                reason = "no final answer in agent stream".into();
            }
            // Pi JSON mode can return exit code zero even on model errors.
            if !exit.success() {
                reason = format!("{exit}: {reason}");
            }
            self.fail(failure, reason);
        }
        Ok(())
    }
}

fn demo(model: Option<String>) -> Result<()> {
    let mut team = Team::new("Demo · Pi")?;
    team.background = false;
    team.coordinator = "demo".into();
    for (name, task) in [
        (
            "review",
            "Znajdź błąd w kodzie Rust: fn first(xs: &[u8]) -> u8 { xs[0] }. Podaj krótką poprawkę.",
        ),
        (
            "tests",
            "Zaproponuj dwa testy dla funkcji Rust zwracającej pierwszy element &[u8] jako Option<u8>.",
        ),
    ] {
        let req = Task {
            name: name.into(),
            backend: "pi".into(),
            role: Some(
                if name == "review" {
                    "Analiza kodu"
                } else {
                    "Projektowanie testów"
                }
                .into(),
            ),
            task: Some(task.into()),
            model: model.clone(),
            ..Default::default()
        };
        let info = team.add(vec![req])?.remove(0);
        println!(
            "[{name}] Pi · {} · start",
            info["model"].as_str().unwrap_or_default()
        );
    }
    report(team).context("Check Pi and LM Studio")
}

fn report(mut team: Team) -> Result<()> {
    // Surface the first answer or error without waiting for the slower worker.
    let mut printed = vec![false; team.jobs.len()];
    loop {
        team.poll()?;
        for (job, sent) in team.jobs.iter().zip(&mut printed) {
            if *sent || job.running.is_some() {
                continue;
            }
            *sent = true;
            println!(
                "\n[{}] {}\n{}",
                job.info["name"].as_str().unwrap_or_default(),
                job.info["status"].as_str().unwrap_or_default(),
                job.result
                    .chars()
                    .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                    .collect::<String>()
            );
        }
        if printed.iter().all(|done| *done) {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    // Leave the final status visible during one monitor refresh.
    if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        std::thread::sleep(Duration::from_millis(160));
    }
    ensure!(
        team.jobs.iter().all(|j| j.info["status"] == "done"),
        "one or more workers failed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn session_failure_keeps_an_already_observed_exit_code() {
        use std::io::Write;
        let mut job = Job::new(Task {
            persistent: true,
            ..Task::default()
        });
        let mut out = tempfile::tempfile().unwrap();
        writeln!(
            out,
            "{}",
            json!({"event":"init","conversation_id":"../bad"})
        )
        .unwrap();
        let mut child = Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        job.running = Some(Worker {
            plain: false,
            spawn_ms: 0,
            stream: stream::Stream::default(),
            child,
            background: false,
            out,
            err: tempfile::tempfile().unwrap(),
            started: Instant::now(),
        });
        job.poll().unwrap();
        assert_eq!(
            job.activity.failure_reason,
            Some(FailureReason::SessionInvalid)
        );
        assert_eq!(job.info["exit_code"], 0);
    }

    #[test]
    fn saved_jobs_tolerate_missing_or_unknown_reasons() {
        let saved = json!(Job::new(Task::default()));
        for value in [
            Value::Null,
            json!("unknown_canary"),
            json!({"provider_error":null}),
            json!(13),
        ] {
            let mut row = saved.clone();
            row["activity"]["failure_reason"] = value;
            let restored: Job = serde_json::from_value(row).unwrap();
            assert!(restored.activity.failure_reason.is_none());
        }
        let restored: Job = serde_json::from_value(saved).unwrap();
        assert!(restored.activity.failure_reason.is_none());
    }

    #[test]
    fn a_running_session_survives_days_without_output() {
        let out = tempfile::tempfile().unwrap();
        let child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(out.try_clone().unwrap())
            .spawn()
            .unwrap();
        let mut job = Job::new(Task::default());
        job.info["status"] = json!("running");
        job.running = Some(Worker {
            plain: true,
            spawn_ms: 0,
            stream: stream::Stream::default(),
            child,
            background: false,
            out,
            err: tempfile::tempfile().unwrap(),
            started: Instant::now() - Duration::from_secs(3 * 86400),
        });
        job.poll().unwrap();
        assert_eq!(job.info["status"], "running");
        let worker = job.running.as_mut().unwrap();
        use std::io::Write;
        worker
            .child
            .stdin
            .take()
            .unwrap()
            .write_all(b"finished")
            .unwrap();
        worker.child.wait().unwrap();
        job.poll().unwrap();
        assert_eq!(job.result, "finished");
    }
}
