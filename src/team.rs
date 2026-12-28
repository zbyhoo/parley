//! A session-scoped team. Only the coordinator has a terminal. The stdio MCP
//! server owns all workers for exactly one coordinator.
mod agent;
mod background;
mod config;
mod db;
mod diagnostics;
mod events;
mod guard;
mod help;
mod hooks;
mod journal;
mod launcher;
mod manager;
mod mcp;
mod memory;
pub(crate) mod monitor;
mod pane;
mod project;
pub(crate) mod quota;
mod requests;
mod route;
mod service;
mod session;
mod stats;
mod stream;
mod usage;
mod wake;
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

// Coordinator hook options may contain private CLI settings. Neither
// workers nor background quota and catalog probes need this channel.
fn strip_hook_env(cmd: &mut std::process::Command) {
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"PARLEY_HOOK_") {
            cmd.env_remove(key);
        }
    }
}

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
    interrupt_codex: bool,
    // Ends the group if this process dies before it can stop the agent.
    _guard: Option<guard::Guard>,
    out: File,
    err: File,
    started: Instant,
}

impl Worker {
    // The unreaped leader reserves the group ID. Never signal it after wait.
    fn stop_group(&mut self) {
        if std::mem::take(&mut self.background) {
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
        }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        if !self.background {
            return self.child.try_wait();
        }
        let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id() as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == -1 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok(None);
            }
            if err.raw_os_error() == Some(libc::ECHILD) {
                self.background = false;
            }
            return Err(err);
        }
        if unsafe { info.si_pid() } == 0 {
            return Ok(None);
        }
        self.stop_group();
        self.child.wait().map(Some)
    }

    // Codex owns stdio MCP servers in separate process groups. Interrupt
    // every leader before waiting so they can clean up concurrently.
    fn stop_all<'a>(workers: impl IntoIterator<Item = &'a mut Self>) {
        let mut waiting = Vec::new();
        for w in workers {
            if w.background
                && w.interrupt_codex
                && matches!(w.try_wait(), Ok(None))
                && unsafe { libc::kill(w.child.id() as i32, libc::SIGINT) } == 0
            {
                waiting.push(w);
            } else {
                w.stop_group();
            }
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while !waiting.is_empty() && Instant::now() < deadline {
            waiting.retain_mut(|w| match w.try_wait() {
                Ok(None) => true,
                _ => {
                    w.stop_group();
                    false
                }
            });
            if !waiting.is_empty() {
                std::thread::sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(10)),
                );
            }
        }
        for w in waiting {
            w.stop_group();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.background {
            Self::stop_all([&mut *self]);
        }
        if matches!(self.child.try_wait(), Ok(None)) {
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
    fn add_usage(&self, result: &mut Value) {
        result["group"] = json!(self.profile.group);
        result["usage"] = json!(self.usage());
        result["turn_usage"] = json!(self.activity.usage);
    }

    fn with_selection(&self, mut result: Value) -> Value {
        self.add_usage(&mut result);
        result["model"] = json!(self.activity.model.as_ref().or(self.profile.model.as_ref()));
        result["effort"] = json!(
            self.activity
                .effort
                .as_ref()
                .or(self.profile.effort.as_ref())
        );
        if self.profile.effort_supported == Some(false) {
            result["effort_supported"] = json!(false);
            result["effort_label"] = json!("brak");
        }
        result
    }

    fn selection_info(&self) -> Value {
        let mut info = self.info.clone();
        if self.needs_choice() {
            info["choice_required"] = json!(true);
            info["note"] = json!("wymaga wyboru modelu");
        }
        info
    }

    pub(super) fn running_ms(&self) -> u64 {
        self.running.as_ref().map_or(0, |w| {
            u64::try_from(w.started.elapsed().as_millis()).unwrap_or(u64::MAX)
        })
    }

    fn status(&self) -> Value {
        let mut info = self.selection_info();
        info["activity"] = json!(self.activity.current());
        info["session_id"] = json!(self.session_id);
        self.add_usage(&mut info);
        if let Some(model) = &self.activity.model {
            info["reported_model"] = json!(model);
            if info["model"].is_null() {
                info["model"] = json!(model);
            }
        }
        if let Some(effort) = &self.activity.effort {
            info["reported_effort"] = json!(effort);
            if info["effort"].is_null() {
                info["effort"] = json!(effort);
            }
        }
        if info["effort_supported"] == false {
            info["effort_label"] = json!("brak");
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
        let exit = w
            .try_wait()
            .inspect_err(|_| self.info["code"] = json!("worker_error"))?;
        if w.plain {
            self.denied = false;
            self.info["denied"] = json!(false);
            if exit.is_some() {
                w.stream.answer =
                    output(&w.out).inspect_err(|_| self.info["code"] = json!("worker_error"))?;
            }
        } else {
            // Sample on every poll so a sleeping host does not count as silence.
            self.activity.trace.silent();
            w.stream
                .read_from(
                    &w.out,
                    exit.is_some(),
                    &mut self.activity,
                    Some(&self.profile.backend),
                )
                .inspect_err(|_| self.info["code"] = json!("stream_error"))?;
            if self.denied != w.stream.denied || self.info.get("denied").is_none() {
                self.denied = w.stream.denied;
                self.info["denied"] = json!(self.denied);
            }
            if let Some(action) = &w.stream.denied_action {
                self.info["denied_action"] = json!(action);
            } else if !self.denied {
                self.info.as_object_mut().unwrap().remove("denied_action");
            }
            if self.profile.persistent
                && let Some(id) = w.stream.session.take()
            {
                let valid = !w.stream.changed_session && session::valid_id(&id);
                let resumed = self.session_id.as_ref().is_none_or(|old| old == &id);
                if !valid || !resumed {
                    self.info["code"] = json!(w.stream.limit_code.unwrap_or("session_mismatch"));
                    ensure!(valid, "invalid session ID from CLI");
                    bail!("CLI opened a different session instead of resuming the saved one");
                }
                self.session_id = Some(id);
            }
            if self.session_id.is_some() {
                self.session_usage = w.stream.meter.session_usage;
            }
        }
        if let Some(exit) = exit {
            self.info["exit_code"] = json!(exit.code());
            let codex = self.profile.backend == "codex";
            if !w.plain {
                w.stream.check_exit(&self.profile.backend, exit.success());
            }
            if codex && !w.stream.completed && w.stream.error.is_empty() {
                w.stream.error = "Codex stream ended without turn.completed".into();
            }
            if exit.success()
                && !w.plain
                && self.profile.persistent
                && self.session_id.is_none()
                && w.stream.limit_code.is_none()
                && !w.stream.terminal_denial
                && w.stream.error.is_empty()
                && !w.stream.answer.is_empty()
            {
                self.info["code"] = json!("session_mismatch");
                bail!("CLI did not report a session ID. Cannot guarantee conversation continuity.");
            }
            let answer = std::mem::take(&mut w.stream.answer);
            let text = answer.trim();
            if w.stream.limit_code.is_some() {
                self.info["limit"] = json!(true);
            } else {
                self.info.as_object_mut().unwrap().remove("limit");
            }
            if exit.success()
                && w.stream.error.is_empty()
                && !text.is_empty()
                && w.stream.limit_code.is_none()
                && !w.stream.terminal_denial
            {
                self.info["code"] = json!("completed");
                self.finish("done", text.to_owned());
            } else {
                self.info["code"] = json!(w.stream.limit_code.unwrap_or_else(|| {
                    if w.stream.terminal_denial {
                        "permission_denied"
                    } else if !exit.success() {
                        "exit_nonzero"
                    } else if !w.stream.error.is_empty() {
                        "stream_error"
                    } else {
                        "empty_result"
                    }
                }));
                let mut reason = if w.stream.terminal_denial && w.stream.limit_code.is_none() {
                    "CLI denied permission".to_owned()
                } else {
                    std::mem::take(&mut w.stream.error)
                };

                if w.plain && reason.is_empty() {
                    reason = diagnostics::adapter_stderr(&w.err).unwrap_or_default();
                } else if !w.plain
                    && let Some(detail) = diagnostics::stderr(&w.err)
                    && !reason.contains(&detail)
                {
                    if !reason.is_empty() {
                        reason.push_str(": ");
                    }
                    reason.push_str(&detail);
                }
                if reason.is_empty() {
                    reason = if w.stream.limit_code == Some("output_limit") {
                        "output limit reached"
                    } else {
                        "no final answer in agent stream"
                    }
                    .into();
                }
                // Pi JSON mode can return exit code zero even on model errors.
                if !exit.success() {
                    reason = format!("{exit}: {reason}");
                }
                let partial = codex || w.stream.limit_code == Some("output_limit");
                self.finish("failed", reason);
                // Keep the partial reply in wait, outside the activity/error label.
                if partial && !text.is_empty() {
                    self.result.push_str(&format!("\nPartial answer:\n{text}"));
                }
            }
        }
        Ok(())
    }
}

fn demo(model: Option<String>, effort: Option<String>) -> Result<()> {
    let model = model.or_else(agent::pi_default).context(
        "Podaj model Pi: parley demo MODEL [EFFORT] lub ustaw defaultModel dla lmstudio w Pi",
    )?;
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
            model: Some(model.clone()),
            demo: true,
            effort: effort.clone(),
            ..Default::default()
        };
        let info = team.add_prepared(vec![req])?.remove(0);
        println!(
            "[{name}] Pi · {} · {} · start",
            info["model"].as_str().unwrap_or("nieustalony"),
            info["effort"]
                .as_str()
                .or(info["effort_label"].as_str())
                .unwrap_or("nieustalony")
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
    fn service_worker_result_reports_the_same_counts_as_list() {
        let mut job = Job::new(Task::default());
        job.prior_usage = Some(Usage {
            total: 140,
            ..Usage::default()
        });
        job.activity.usage = Some(Usage {
            total: 17,
            ..Usage::default()
        });
        job.session_usage = Some(serde_json::from_value(json!({"total":999})).unwrap());
        let result = job.with_selection(json!({"agent":"test","answer":"ok"}));
        assert_eq!(result["usage"]["total"], 157);
        assert_eq!(result["turn_usage"]["total"], 17);
        assert_eq!(result["usage"], job.status()["usage"]);
        assert!(result.get("session_usage").is_none());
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
            interrupt_codex: false,
            _guard: None,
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
