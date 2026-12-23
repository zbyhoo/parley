//! A session-scoped team. Only the coordinator has a terminal. The stdio MCP
//! server owns all workers, independently of the interactive peer mailboxes.
mod agent;
mod config;
mod manager;
mod mcp;
pub(crate) mod monitor;
mod session;
mod stream;
mod usage;
use usage::Usage;

use agent::Task;
use anyhow::{Context, Result, bail, ensure};
use manager::{Job, Team};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const HELP: &str = "parley team codex [-- <codex args...>]
parley team sessions             List saved teams in the current directory
parley team resume [thread-id]  Resume a saved Codex chat and team (latest by default)
parley team demo [pi-model]
parley monitor [--once]          Watch teams in the current project
parley team serve               MCP stdio endpoint

Ask Codex to add agents with a role, CLI, model, effort and optional task.
Team MCP: spawn, send, list, wait, update, stop, remove, models.
Default read-only. Opt into workspace-write, peers and delegation per role.
Optional CLI adapters in ~/.config/parley/adapters.json. Templates in ~/.config/parley/teams/.
Codex chooses a CLI per role. No default backend. Pi uses LM Studio.
Selecting codex, claude or agy can send tasks and
project data to OpenAI, Anthropic or Google. Defaults: 4 concurrent jobs, depth 3, 5 min per turn.";

pub(super) fn run(args: &[String]) -> Result<()> {
    let Some((action, rest)) = args.split_first() else {
        println!("{HELP}");
        return Ok(());
    };
    if matches!(action.as_str(), "help" | "--help" | "-h") {
        println!("{HELP}");
        return Ok(());
    }
    if action == "demo" && rest.len() <= 1 {
        return demo(rest.first().cloned());
    }
    if action == "monitor" {
        return monitor::run(rest);
    }
    match action.as_str() {
        "sessions" if rest.is_empty() => session::list(),
        "serve" if rest.is_empty() || rest.len() == 2 && rest[0] == "--session" => {
            let mut team = Team::new("Codex · MCP")?;
            if let Some(id) = rest.get(1) {
                team.bind(id, true)?;
            }
            mcp::serve(team)
        }
        "codex" | "resume" => {
            let mut args = vec!["team", "serve"];
            let mut cli = vec![];
            let id;
            if action == "resume" {
                ensure!(rest.len() <= 1, "usage: parley team resume [thread-id]");
                id = session::select(rest.first().map(String::as_str))?;
                args.extend(["--session", &id]);
                cli.extend(["resume", &id]);
            } else {
                ensure!(rest.is_empty() || rest[0] == "--", "{HELP}");
                cli.extend(rest.iter().skip(1).map(String::as_str));
            }
            // JSON string literals and arrays here are also valid TOML. Never
            // write to ~/.codex or persist the server for unrelated sessions.
            let config = format!(
                "mcp_servers.parley_team={{command={},args={},cwd={},env_vars=[\"PATH\",\"PI_CODING_AGENT_DIR\",\"CODEX_HOME\"],required=true}}",
                json!(std::env::current_exe()?),
                json!(args),
                json!(std::env::current_dir()?)
            );
            if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
                eprintln!(
                    "[parley] Pi (LM Studio) · codex → OpenAI · claude → Anthropic · agy → Google"
                );
            }
            let error = Command::new("codex")
                // Keep delegation on the observable MCP path for this session.
                .args([
                    "--no-daemon",
                    "--disable",
                    "multi_agent",
                    "--disable",
                    "multi_agent_v2",
                    "-c",
                    &config,
                ])
                .args(cli)
                .exec();
            Err(error).context("starting Codex")
        }
        _ => bail!("{HELP}"),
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
