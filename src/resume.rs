//! Reopen the last saved conversation for each peer name in this project.
//! Store structured identities only. Never run shell snippets from a workspace.
use std::env;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{thread, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{herdr, mailbox};

const FILE: &str = "sessions.json";

#[derive(Serialize, Deserialize)]
struct Session {
    name: String,
    agent: String,
    id: String,
}

fn load(dir: &Path) -> Result<Vec<Session>> {
    let path = dir.join(FILE);
    match fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display()))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() <= 256
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
}

// Closing a terminal can terminate the wrapper before its normal exit path.
// Check for a saved transcript and peer renames without blocking the PTY.
pub(crate) fn watch(
    dir: &Path,
    peer: &Path,
    agent: &str,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    let (dir, peer, agent) = (dir.to_owned(), peer.to_owned(), agent.to_owned());
    thread::spawn(move || {
        let mut last = None;
        while !stop.load(Ordering::Acquire) {
            let current = mailbox::session_id(&peer).zip(mailbox::current_name(&peer));
            if current != last
                && let Some((id, name)) = &current
                && save(&dir, name, &agent, id).is_ok()
            {
                last = current;
            }
            thread::park_timeout(Duration::from_secs(1));
        }
    })
}

pub(crate) fn save(dir: &Path, name: &str, agent: &str, id: &str) -> Result<usize> {
    ensure!(
        valid_id(id)
            && mailbox::validate_name(name).is_ok()
            && herdr::resume_args(agent, id).is_some(),
        "invalid session"
    );
    // Two tabs may close simultaneously. Readers see either complete snapshot.
    let _lock = mailbox::RegistryLock::acquire(dir)?;
    let mut sessions = load(dir)?;
    sessions.retain(|s| s.name != name && !(s.agent == agent && s.id == id));
    sessions.push(Session {
        name: name.into(),
        agent: agent.into(),
        id: id.into(),
    });
    sessions.sort_by(|a, b| a.name.cmp(&b.name));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut tmp, &sessions)?;
    tmp.persist(dir.join(FILE))?;
    Ok(sessions.len())
}

pub(crate) fn run(dry_run: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let dir = cwd.join(mailbox::resolve_state_dir(&cwd));
    let sessions = load(&dir)?;
    let live = if sessions.is_empty() {
        Vec::new()
    } else {
        mailbox::list_peers(&dir)?
    };
    let root = if std::env::var_os(mailbox::ENV_DIR).is_some() {
        &cwd
    } else {
        dir.parent().context("missing project directory")?
    };
    let mut plan = Vec::new();
    for s in sessions {
        ensure!(
            valid_id(&s.id) && mailbox::validate_name(&s.name).is_ok(),
            "invalid entry in {FILE}"
        );
        let argv = herdr::resume_argv(&s.name, &s.agent, &s.id)
            .context("unknown agent in sessions.json")?;
        if live.iter().any(|p| {
            p.name == s.name
                || (p.binary == s.agent
                    && mailbox::session_id(&dir.join("peers").join(&p.token)).as_ref()
                        == Some(&s.id))
        }) {
            eprintln!("[parley] {} is already running, skipping", s.name);
            continue;
        }
        plan.push((s.name, argv));
    }
    let terminal = Terminal::detect();
    match &terminal {
        Ok(t) => eprintln!("[parley] {}", t.label()),
        Err(e) if dry_run => eprintln!("[parley] {e:#}"),
        _ => {}
    }
    if plan.is_empty() {
        if live.is_empty() {
            println!("No saved Parley sessions in this project.");
        }
        return Ok(());
    }
    if dry_run || terminal.is_err() {
        for (_, argv) in &plan {
            println!("{}", argv.join(" "));
        }
        if dry_run {
            return Ok(());
        }
    }
    let terminal = terminal?;
    for (name, argv) in plan {
        terminal
            .launch(root, &dir, &name, &argv)
            .with_context(|| format!("opening {name}"))?;
        println!("{}", argv.join(" "));
    }
    Ok(())
}

fn checked(cmd: &mut Command) -> Result<Vec<u8>> {
    let output = cmd
        .output()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    ensure!(
        output.status.success(),
        "{:?} returned {} — {}",
        cmd.get_program(),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

// All session arguments are allowlisted above. Only quote local filesystem paths.
fn quote(path: &Path) -> Result<String> {
    let s = path.to_str().context("non-UTF-8 path")?;
    ensure!(
        !s.chars().any(char::is_control),
        "control character in path"
    );
    Ok(format!("'{}'", s.replace('\'', "'\\''")))
}

enum Terminal {
    Herdr(String),
    Rex(String),
    Ghostty,
}

impl Terminal {
    // Multiplexers can inherit TERM_PROGRAM from the outer terminal.
    // A stale pane must never redirect commands to a different workspace.
    fn detect() -> Result<Self> {
        if env::var("HERDR_ENV").as_deref() == Ok("1") {
            let workspace = env::var("HERDR_WORKSPACE_ID").context("missing Herdr workspace")?;
            ensure!(!workspace.is_empty(), "empty Herdr workspace");
            checked(Command::new("herdr").args(["tab", "list", "--workspace", &workspace]))?;
            return Ok(Self::Herdr(workspace));
        }
        if let Ok(block) = env::var("REX_BLOCK") {
            let reply =
                checked(Command::new("rex").args(["whoami", "--autostart=false", "--json"]))?;
            let who: serde_json::Value = serde_json::from_slice(&reply)?;
            ensure!(
                !block.is_empty() && who["block_id"] == block,
                "Rex cannot identify this pane"
            );
            let session = who["session_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("missing Rex session")?;
            return Ok(Self::Rex(session.into()));
        }
        if cfg!(target_os = "macos")
            && env::var("TERM_PROGRAM").as_deref() == Ok("ghostty")
            && env::var_os("TMUX").is_none()
            && env::var_os("ZELLIJ").is_none()
        {
            return Ok(Self::Ghostty);
        }
        bail!("Unsupported terminal. Run parley resume inside Rex, Herdr or Ghostty on macOS.")
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Herdr(_) => "Herdr",
            Self::Rex(_) => "Rex",
            Self::Ghostty => "Ghostty",
        }
    }

    fn launch(&self, root: &Path, dir: &Path, name: &str, argv: &[String]) -> Result<()> {
        let exe = env::current_exe()?;
        if let Self::Rex(session) = self {
            // Pass argv directly. A named window in Rex is a tab.
            checked(
                Command::new("rex")
                    .args([
                        "window",
                        "new",
                        "--autostart=false",
                        "-s",
                        session,
                        "--focus=false",
                        "-c",
                    ])
                    .arg(root)
                    .arg("--env")
                    .arg(format!("PARLEY_DIR={}", dir.display()))
                    .arg(format!("parley: {name}"))
                    .arg("--")
                    .arg(exe)
                    .args(&argv[1..]),
            )?;
            return Ok(());
        }
        let command = format!(
            "env PARLEY_DIR={} {} {}",
            quote(dir)?,
            quote(&exe)?,
            argv[1..].join(" ")
        );
        if let Self::Herdr(workspace) = self {
            let reply = checked(
                Command::new("herdr")
                    .args(["tab", "create", "--workspace", workspace, "--cwd"])
                    .arg(root)
                    .arg(format!("--label={name}"))
                    .arg("--no-focus"),
            )?;
            let result: serde_json::Value = serde_json::from_slice(&reply)?;
            let pane = result
                .pointer("/result/root_pane/pane_id")
                .and_then(|v| v.as_str())
                .context("no new pane returned by Herdr")?;
            checked(Command::new("herdr").args(["pane", "run", pane, &command]))?;
        } else {
            checked(
                Command::new("/usr/bin/osascript")
                    .args(["-e", include_str!("ghostty.applescript"), "--"])
                    .arg(root)
                    .arg(&command),
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn concurrent_exits_keep_both_sessions_and_replacements_remove_stale_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::thread::scope(|s| {
            s.spawn(|| save(dir, "claude", "claude", "abc").unwrap());
            s.spawn(|| save(dir, "codex", "codex", "def").unwrap());
        });
        assert_eq!(load(dir).unwrap().len(), 2);
        assert_eq!(
            fs::metadata(dir.join(FILE)).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(save(dir, "reviewer", "claude", "abc").unwrap(), 2);
        assert_eq!(save(dir, "codex", "codex", "xyz").unwrap(), 2);
        let entries = load(dir).unwrap();
        assert_eq!(entries[0].name, "codex");
        assert_eq!(entries[0].id, "xyz");
        assert_eq!(entries[1].name, "reviewer");
    }

    #[test]
    fn invalid_entries_and_corrupt_files_are_never_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(save(dir, "agent", "sh", "abc").is_err());
        assert!(save(dir, "agent", "claude", "x;touch").is_err());
        assert!(save(dir, "$(x)", "claude", "abc").is_err());
        fs::write(dir.join(FILE), "[").unwrap();
        assert!(save(dir, "agent", "claude", "abc").is_err());
        assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), "[");
    }
}
