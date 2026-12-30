//! Only the foreground launcher may split its own pane. Never discover a
//! target by focus, inspect other panes or pass the user's prompt to a shell.
use anyhow::{Context, Result, ensure};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|s| !s.is_empty() && !s.starts_with('-') && !s.chars().any(char::is_control))
}

// The launcher has already classified the host's options and terminal.
pub(super) fn automatic(exe: &super::ExePaths, id: &str) {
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

fn split(exe: &super::ExePaths, id: &str) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let owner = std::process::id().to_string();
    if env("HERDR_ENV").as_deref() == Some("1") {
        let anchor = env("HERDR_PANE_ID").context("brak HERDR_PANE_ID")?;
        let stable = super::sh_quote(&exe.stable)?;
        let text = if let Some(canonical) = &exe.canonical {
            let canonical = super::sh_quote(canonical)?;
            format!(
                "if [ -x {canonical} ]; then exec {canonical} monitor {id} --owner {owner}; elif [ -x {stable} ]; then exec {stable} monitor {id} --owner {owner}; else echo 'parley: executable not found' >&2; exit 127; fi"
            )
        } else {
            format!("exec {stable} monitor {id} --owner {owner}")
        };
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
                .arg(exe.preferred())
                .args(["monitor", id, "--owner", &owner]),
        )?;
    }
    Ok(())
}
