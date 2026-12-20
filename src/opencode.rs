//! OpenCode keeps sessions in its server. Parley starts the TUI on a session it
//! knows and adds peer messages to that session's inbox with `opencode api`.
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::{mailbox, wrapper::incoming_text};

/// Not the TUI. These run unchanged and receive no messages.
const COMMANDS: [&str; 19] = [
    "upgrade", "update", "uninstall", "acp", "api", "debug", "auth", "mcp", "plugin", "models",
    "stats", "mini", "run", "session", "service", "reload", "machine", "pair", "serve",
];

pub(crate) struct Session {
    binary: String,
    /// `--server <url>` when the user chose a server, so `api` reaches the same one.
    server: Vec<String>,
    id: String,
    /// Named by Parley, so it does not exist yet.
    new: bool,
}

impl Session {
    pub fn prepare(args: &mut Vec<String>, token: &str) -> Result<Option<Self>> {
        if args.get(1).is_some_and(|a| COMMANDS.contains(&a.as_str())) {
            return Ok(None);
        }
        ensure!(
            !args.iter().any(|a| a == "--standalone"),
            "parley opencode needs a server it can reach (omit --standalone)"
        );
        let server: Vec<String> = flag(args, "--server", None)
            .map(|url| vec!["--server".into(), url])
            .unwrap_or_default();
        let binary = args[0].clone();
        let mut new = false;
        let id = if let Some(id) = flag(args, "--session", Some("-s")) {
            id
        } else {
            let resumed = match args.iter().position(|a| a == "--continue" || a == "-c") {
                // Name the session ourselves, so both sides agree on which one is "last".
                Some(i) => {
                    let id = last_session(&binary, &server)?;
                    args.remove(i);
                    Some(id)
                }
                None => None,
            };
            new = resumed.is_none();
            let id = resumed.unwrap_or_else(|| format!("ses_parley-{token}"));
            args.splice(1..1, ["--session".into(), id.clone()]);
            id
        };
        ensure!(
            id.starts_with("ses") && id.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c)),
            "invalid OpenCode session id '{id}'"
        );
        Ok(Some(Self { binary, server, id, new }))
    }

    /// The TUI creates a new session only on the first prompt, and then does not
    /// show one that appears later. Create it first, so peer messages are visible.
    pub fn create(&self, cwd: &Path) -> Result<()> {
        if !self.new {
            return Ok(());
        }
        let body = json!({"id": self.id, "location": {"directory": cwd.to_string_lossy()}});
        let out = Command::new(&self.binary)
            .args(&self.server)
            .args(["api", "session.create", "-d", &body.to_string()])
            .env_remove("HERDR_AGENT")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .context("starting opencode api")?;
        ensure!(
            accepted(&out.stdout, &self.id),
            "OpenCode did not create a session: {}",
            String::from_utf8_lossy(&out.stdout).trim()
        );
        Ok(())
    }

    pub fn run(self, peer: &Path, stop: &AtomicBool) -> Result<()> {
        mailbox::remember_session(peer, &self.id);
        let mut retry_at = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            if Instant::now() >= retry_at
                && let Some(path) = mailbox::pending(peer).into_iter().next()
            {
                // A session the user named may not exist yet, or the server may be restarting.
                // The message id makes a repeated request safe.
                if self.deliver(&path, peer, stop).unwrap_or(false) {
                    let _ = fs::remove_file(&path);
                } else {
                    retry_at = Instant::now() + Duration::from_secs(3);
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Ok(())
    }

    fn deliver(&self, path: &Path, peer: &Path, stop: &AtomicBool) -> Result<bool> {
        let msg = mailbox::read_message(path)?;
        let id = format!("msg_parley-{}", path.file_stem().unwrap().to_string_lossy());
        let body = json!({
            "id": id,
            "text": incoming_text(&msg.from, &msg.text),
            "description": format!("parley: message from {}", msg.from),
            "delivery": "queue",
        });
        let param = format!("sessionID={}", self.id);
        let reply = self.api(&["session.synthetic", "--param", &param], &body, peer, stop)?;
        Ok(accepted(&reply, &id))
    }

    /// Runs `opencode api <operation> -d <body>` and returns its output. Empty when stopped.
    fn api(&self, operation: &[&str], body: &Value, peer: &Path, stop: &AtomicBool) -> Result<Vec<u8>> {
        // A file, so a long reply cannot fill a pipe while we wait.
        let reply = peer.join("opencode.reply");
        let mut child = Command::new(&self.binary)
            .args(&self.server)
            .arg("api")
            .args(operation)
            .args(["-d", &body.to_string()])
            .env_remove("HERDR_AGENT")
            .stdin(Stdio::null())
            .stdout(fs::File::create(&reply)?)
            .stderr(Stdio::null())
            .spawn()
            .context("starting opencode api")?;
        while child.try_wait()?.is_none() {
            if stop.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(Vec::new());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Ok(fs::read(&reply)?)
    }
}

/// The server answers with the stored inbox item. Errors carry `_tag` and no `data`.
fn accepted(reply: &[u8], id: &str) -> bool {
    serde_json::Deserializer::from_slice(reply)
        .into_iter::<Value>()
        .next()
        .and_then(Result::ok)
        .is_some_and(|v| v["data"]["id"] == id)
}

/// Removes `--name value` or `--name=value` (or the short form) and returns the value.
fn flag(args: &mut Vec<String>, long: &str, short: Option<&str>) -> Option<String> {
    let prefix = format!("{long}=");
    let i = args
        .iter()
        .position(|a| a == long || Some(a.as_str()) == short || a.starts_with(&prefix))?;
    let value = match args[i].strip_prefix(&prefix) {
        Some(v) => v.to_owned(),
        None => args.get(i + 1)?.clone(),
    };
    // Put it back in one canonical form, in front of any positional argument.
    let n = if args[i].starts_with(&prefix) { 1 } else { 2 };
    args.drain(i..i + n);
    args.splice(1..1, [long.to_owned(), value.clone()]);
    Some(value)
}

fn last_session(binary: &str, server: &[String]) -> Result<String> {
    let out = Command::new(binary)
        .args(server)
        .args(["session", "list", "--max-count", "1", "--format", "json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .context("listing OpenCode sessions")?;
    let list: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    list[0]["id"]
        .as_str()
        .map(str::to_owned)
        .context("no OpenCode session to continue in this project")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn names_a_new_session_and_keeps_a_chosen_one() {
        let mut new = args(&["opencode", "--auto", "src"]);
        let session = Session::prepare(&mut new, "p-1-ab").unwrap().unwrap();
        assert_eq!(session.id, "ses_parley-p-1-ab");
        assert_eq!(new, ["opencode", "--session", "ses_parley-p-1-ab", "--auto", "src"]);

        let mut chosen = args(&["opencode", "--server=http://h:1", "-s", "ses_abc"]);
        let session = Session::prepare(&mut chosen, "p-1-ab").unwrap().unwrap();
        assert_eq!(session.id, "ses_abc");
        assert_eq!(session.server, ["--server", "http://h:1"]);
        assert_eq!(chosen, ["opencode", "--session", "ses_abc", "--server", "http://h:1"]);
    }

    #[test]
    fn leaves_subcommands_alone_and_rejects_unreachable_or_odd_sessions() {
        let mut run = args(&["opencode", "run", "hi"]);
        assert!(Session::prepare(&mut run, "p-1-ab").unwrap().is_none());
        assert_eq!(run, ["opencode", "run", "hi"]);
        assert!(Session::prepare(&mut args(&["opencode", "--standalone"]), "p-1-ab").is_err());
        assert!(Session::prepare(&mut args(&["opencode", "-s", "ses_a b"]), "p-1-ab").is_err());
    }

    #[test]
    fn only_the_stored_item_counts_as_accepted() {
        assert!(accepted(br#"{"data":{"id":"msg_1","type":"synthetic"}}"#, "msg_1"));
        assert!(!accepted(br#"{"data":{"id":"msg_2"}}"#, "msg_1"));
        let missing = b"{\"_tag\":\"SessionNotFoundError\"}\nHTTP 404 Not Found\n";
        assert!(!accepted(missing, "msg_1"));
        assert!(!accepted(b"", "msg_1"));
    }
}
