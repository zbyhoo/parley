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
            && name.len() <= 32
            && name != "all"
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "invalid name (use 1–32 ASCII letters, digits, dot, underscore or hyphen)"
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
    file.take(32769).read_to_end(&mut bytes)?;
    let clipped = bytes.len() > 32768;
    bytes.truncate(32768);
    let mut text = String::from_utf8_lossy(&bytes).trim().to_owned();
    if clipped {
        text.push_str("\n[truncated]");
    }
    Ok(text)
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
            if exit.success() && w.stream.error.is_empty() && !text.is_empty() {
                let mut end = text.len().min(32768);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                if end < text.len() && memory::enabled() {
                    self.full_answer = Some(text.into())
                }
                self.finish(
                    "done",
                    format!(
                        "{}{}",
                        &text[..end],
                        if end < text.len() {
                            "\n[truncated]"
                        } else {
                            ""
                        }
                    ),
                );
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
        } else if w.started.elapsed() >= Duration::from_secs(300) {
            self.finish("timeout", "worker exceeded 300s".into());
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
