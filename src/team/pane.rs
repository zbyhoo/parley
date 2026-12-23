//! Only the foreground launcher may split its own pane. Never discover a
//! target by focus, inspect other panes or pass the user's prompt to a shell.
use anyhow::{Context, Result, ensure};
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|s| !s.is_empty() && !s.starts_with('-') && !s.chars().any(char::is_control))
}

pub fn automatic(host: &str, cli: &[String], exe: &Path, id: &str) {
    if !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
        || cli
            .iter()
            .any(|a| matches!(a.as_str(), "-h" | "--help" | "--version" | "-V"))
        || match host {
            "codex" => cli.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "exec" | "e" | "app-server" | "mcp-server" | "review" | "login" | "logout"
                )
            }),
            "claude" => cli
                .iter()
                .any(|a| matches!(a.as_str(), "-p" | "--print" | "mcp" | "auth" | "--bg")),
            _ => cli
                .iter()
                .any(|a| matches!(a.as_str(), "-p" | "--print" | "--mode" | "--list-models")),
        }
    {
        return;
    }
    if let Err(e) = split(exe, id) {
        eprintln!("[parley] Nie udało się otworzyć panelu ({e:#}). Uruchom parley monitor {id}");
    }
}

// Keep a stale terminal connection from delaying the coordinator indefinitely.
fn call(cmd: &mut Command) -> Result<Vec<u8>> {
    let output = tempfile::tempfile()?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "{} {status}",
                cmd.get_program().to_string_lossy()
            );
            break;
        }
        if start.elapsed() >= Duration::from_secs(2) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("timeout");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    use std::io::{Read, Seek};
    let mut output = output;
    output.rewind()?;
    let mut bytes = Vec::new();
    output.take(1024 * 1024).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn split(exe: &Path, id: &str) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let owner = std::process::id().to_string();
    if env("HERDR_ENV").as_deref() == Some("1") {
        let anchor = env("HERDR_PANE_ID").context("brak HERDR_PANE_ID")?;
        let path = exe.to_str().context("non UTF-8 executable path")?;
        ensure!(
            !path.chars().any(char::is_control),
            "invalid executable path"
        );
        let text = format!(
            "exec '{}' monitor {id} --owner {owner}",
            path.replace('\'', "'\"'\"'")
        );
        let bytes = call(
            Command::new("herdr")
                .args([
                    "pane",
                    "split",
                    "--pane",
                    &anchor,
                    "--direction",
                    "right",
                    "--no-focus",
                    "--cwd",
                ])
                .arg(&cwd),
        )?;
        let reply: serde_json::Value = serde_json::from_slice(&bytes)?;
        let pane = reply
            .pointer("/result/pane/pane_id")
            .and_then(|v| v.as_str())
            .filter(|p| !p.is_empty() && !p.starts_with('-') && *p != anchor)
            .context("Herdr did not return a new pane")?;
        call(Command::new("herdr").args(["pane", "run", pane, &text]))?;
    } else if let Some(block) = env("REX_BLOCK") {
        // Rex accepts a full block ID as both its owning session and anchor.
        call(
            Command::new("rex")
                .args([
                    "split",
                    "-s",
                    &block,
                    "-b",
                    &block,
                    "--autostart=false",
                    "--timeout=1s",
                    "--split=right",
                    "--focus=false",
                    "--shell=none",
                    "--cwd",
                ])
                .arg(cwd)
                .arg("--label")
                .arg(format!("Parley {id}"))
                .arg("--")
                .arg(exe)
                .args(["monitor", id, "--owner", &owner]),
        )?;
    }
    Ok(())
}
