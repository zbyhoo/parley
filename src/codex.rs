//! Private link between a Codex TUI and its app-server. Only the TUI's own
//! start/resume/fork responses identify the conversation for this peer.
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tungstenite::Message;

use crate::{mailbox, wrapper::incoming_text};

pub(crate) struct Server {
    dir: tempfile::TempDir,
    listener: UnixListener,
    command: Command,
}

impl Server {
    pub fn prepare(args: &mut Vec<String>, env: &[(String, String)]) -> Result<Self> {
        ensure!(
            !args
                .iter()
                .skip(1)
                .take_while(|a| *a != "--")
                .any(
                    |a| matches!(a.as_str(), "--remote" | "--no-daemon" | "--cloud")
                        || a.starts_with("--remote=")
                ),
            "parley codex requires its own local app-server (omit --remote, --cloud and --no-daemon)"
        );
        // Short path even with a long workspace path or macOS TMPDIR. Mode 0700.
        let dir = tempfile::Builder::new()
            .prefix("parley-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let path = dir.path().join("codex.sock");
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let mut command = Command::new(&args[0]);
        command
            .args(["app-server", "--listen", "stdio://"])
            .env_remove("HERDR_AGENT")
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        args.splice(
            1..1,
            ["--remote".into(), format!("unix://{}", path.display())],
        );
        Ok(Self {
            dir,
            listener,
            command,
        })
    }

    pub fn run(mut self, peer: &Path, stop: &AtomicBool) -> Result<()> {
        let socket = loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            match self.listener.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                Err(e) => return Err(e.into()),
            }
        };
        // This address is only for the initial TUI connection.
        drop(self.listener);
        self.dir.close()?;
        // macOS/BSD: an accepted socket inherits O_NONBLOCK from the listener,
        // which would turn the timeouts below into a busy loop.
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut ws = tungstenite::accept(socket).map_err(|e| anyhow::anyhow!("{e}"))?;
        ws.get_mut()
            .set_read_timeout(Some(Duration::from_millis(15)))?;
        let mut child = self.command.spawn().context("starting Codex app-server")?;
        let mut input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::sync_channel(128);
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let result = relay(&mut ws, &mut input, rx, peer, stop);
        drop(input);
        // Give the server time to persist the thread on EOF.
        for _ in 0..20 {
            if child.try_wait()?.is_some() {
                return result;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
        result
    }
}

fn relay(
    ws: &mut tungstenite::WebSocket<UnixStream>,
    input: &mut impl Write,
    replies: mpsc::Receiver<String>,
    peer: &Path,
    stop: &AtomicBool,
) -> Result<()> {
    let mut session = Session::default();
    let mut poll_at = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        match ws.read() {
            Ok(Message::Text(line)) => {
                if let Ok(request) = serde_json::from_str(&line) {
                    session.observe(&request);
                }
                // Preserve the original JSON, including number precision. A raw
                // newline outside strings is whitespace in a WebSocket frame.
                writeln!(input, "{}", line.replace(['\r', '\n'], " "))?;
            }
            Ok(Message::Close(_)) | Err(tungstenite::Error::ConnectionClosed) => return Ok(()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e.into()),
        }
        for _ in 0..128 {
            match replies.try_recv() {
                Ok(line) => {
                    if !session.consume(peer, &line) {
                        ws.send(Message::text(line))?;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => bail!("Codex app-server disconnected"),
            }
        }
        if Instant::now() >= poll_at {
            poll_at = Instant::now() + Duration::from_millis(100);
            if let Some(request) = session.next(peer) {
                writeln!(input, "{request}")?;
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Session {
    opening: Option<Value>,
    thread: Option<String>,
    pending: Option<(String, PathBuf)>,
    retry_at: Option<Instant>,
}

impl Session {
    fn observe(&mut self, msg: &Value) {
        if matches!(
            msg["method"].as_str(),
            Some("thread/start" | "thread/resume" | "thread/fork")
        ) && msg["params"]["ephemeral"] != true
        {
            self.opening = msg.get("id").cloned();
        }
    }

    // Only swallow replies to Parley's queue requests, never TUI messages.
    fn consume(&mut self, peer: &Path, line: &str) -> bool {
        if self.opening.is_none() && self.pending.is_none() {
            return false;
        }
        let Ok(reply) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        if reply.get("method").is_some() || reply.get("id").is_none() {
            return false;
        }
        if self.opening.as_ref() == reply.get("id") {
            self.opening = None;
            let thread = &reply["result"]["thread"];
            if thread["ephemeral"] != true
                && thread["parentThreadId"].is_null()
                && let Some(id) = thread["id"].as_str()
            {
                self.thread = Some(id.to_owned());
                mailbox::remember_session(peer, id);
            }
        }
        if let Some((id, path)) = &self.pending
            && reply["id"].as_str() == Some(id)
        {
            if reply["result"]["queuedSubmission"]["id"].is_string() {
                if let Err(e) = fs::remove_file(path)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    // A replay would duplicate the accepted message. Keep the TUI running.
                    eprintln!("[parley] could not acknowledge queued message: {e}");
                    return true;
                }
                self.retry_at = None;
            } else {
                if self.retry_at.is_none() {
                    eprintln!(
                        "[parley] Codex rejected thread/queue/add. Message retained, retrying."
                    );
                }
                self.retry_at = Some(Instant::now() + Duration::from_secs(3));
            }
            self.pending = None;
            return true;
        }
        false
    }

    fn next(&mut self, peer: &Path) -> Option<Value> {
        let thread = self.thread.as_ref()?;
        if self.opening.is_some()
            || self.pending.is_some()
            || self.retry_at.is_some_and(|t| t > Instant::now())
        {
            return None;
        }
        let path = mailbox::pending(peer).into_iter().next()?;
        let msg = match mailbox::read_message(&path) {
            Ok(msg) => msg,
            Err(e) => {
                if self.retry_at.is_none() {
                    eprintln!("[parley] unreadable message {}: {e}", path.display());
                }
                self.retry_at = Some(Instant::now() + Duration::from_secs(3));
                return None;
            }
        };
        let id = format!("parley-{}", path.file_stem().unwrap().to_string_lossy());
        let request = json!({"id":id, "method":"thread/queue/add", "params":{
            "threadId":thread, "clientUserMessageId":id,
            "input":[{"type":"text","text":incoming_text(&msg.from,&msg.text)}]
        }});
        self.pending = Some((id, path));
        Some(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_matching_tui_response_and_ack_before_advancing() {
        let d = tempfile::tempdir().unwrap();
        let lease = mailbox::register(d.path(), "codex", None).unwrap();
        let peer = lease.peer_dir();
        for text in ["first", "second"] {
            mailbox::send(d.path(), None, Some("user"), "codex", text).unwrap();
        }
        let mut s = Session::default();
        assert!(s.next(peer).is_none());
        s.observe(&json!({"method":"thread/start","id":1}));
        assert!(!s.consume(
            peer,
            r#"{"method":"thread/started","params":{"thread":{"id":"other"}}}"#
        ));
        assert!(!s.consume(peer, r#"{"id":2,"result":{"thread":{"id":"wrong"}}}"#));
        assert!(s.next(peer).is_none());
        assert!(!s.consume(peer, r#"{"id":1,"result":{"thread":{"id":"correct"}}}"#));
        let req = s.next(peer).unwrap();
        assert_eq!(req["params"]["threadId"], "correct");
        assert!(
            req["params"]["input"][0]["text"]
                .as_str()
                .unwrap()
                .contains("first")
        );
        assert!(s.next(peer).is_none());
        assert!(s.consume(
            peer,
            &json!({"id":req["id"],"error":{"code":-32001}}).to_string()
        ));
        assert_eq!(mailbox::pending(peer).len(), 2);
        assert!(s.next(peer).is_none());
        s.retry_at = None;
        assert_eq!(s.next(peer).unwrap(), req);
        let ack = json!({"id":req["id"],"result":{"queuedSubmission":{"id":"ok"}}});
        assert!(s.consume(peer, &ack.to_string()));
        assert_eq!(mailbox::pending(peer).len(), 1);
        s.observe(&json!({"method":"thread/resume","id":3}));
        assert!(s.next(peer).is_none());
        s.consume(peer, r#"{"id":3,"result":{"thread":{"id":"resumed"}}}"#);
        s.observe(&json!({"method":"thread/start","id":4,"params":{"ephemeral":true}}));
        s.consume(peer, r#"{"id":4,"result":{"thread":{"id":"title"}}}"#);
        assert_eq!(s.next(peer).unwrap()["params"]["threadId"], "resumed");
        assert_eq!(mailbox::session_id(peer).as_deref(), Some("resumed"));
    }
}
