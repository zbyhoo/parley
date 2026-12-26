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
use anyhow::{Context, Result, bail, ensure};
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

    fn poll(&mut self) -> Result<()> {
        let Some(w) = &mut self.running else {
            return Ok(());
        };
        let exit = w.child.try_wait()?;
        if w.plain {
            if exit.is_some() {
                w.stream.answer = output(&w.out)?;
            }
        } else {
            w.stream.read(&w.out, exit.is_some(), &mut self.activity)?;
            if self.profile.persistent
                && let Some(id) = w.stream.session.take()
            {
                ensure!(session::valid_id(&id), "invalid session ID from CLI");
                ensure!(
                    self.session_id.as_ref().is_none_or(|old| old == &id),
                    "CLI opened a different session instead of resuming the saved one"
                );
                self.session_id = Some(id);
            }
        }
        if let Some(exit) = exit {
            self.info["exit_code"] = json!(exit.code());
            if exit.success()
                && !w.plain
                && self.profile.persistent
                && self.session_id.is_none()
                && w.stream.error.is_empty()
                && !w.stream.answer.is_empty()
            {
                bail!("CLI did not report a session ID. Cannot guarantee conversation continuity.");
            }
            let answer = std::mem::take(&mut w.stream.answer);
            let text = answer.trim();
            if w.stream.limited {
                self.info["limit"] = json!(true);
            } else {
                self.info.as_object_mut().unwrap().remove("limit");
            }
            if exit.success() && w.stream.error.is_empty() && !text.is_empty() && !w.stream.limited
            {
                self.finish("done", text.to_owned());
            } else {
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
                self.finish("failed", reason);
            }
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
