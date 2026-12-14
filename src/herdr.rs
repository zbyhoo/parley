//! Integracja z herdr (https://herdr.dev), aktywna tylko w panelu herdr.
//!
//! Herdr sam zapamiętuje sesję agenta i po restarcie serwera wznawia ją gołą komendą
//! (np. `claude --resume <id>`), czyli bez parley. Dlatego wrapper śledzi sesję
//! zgłoszoną przez oficjalną integrację herdr i podaje własną komendę wznowienia:
//! `parley --as <nazwa> <agent> …`. Herdr daje jej pierwszeństwo przed wbudowaną.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

const SOURCE: &str = "parley";
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const STOP_CHECK: Duration = Duration::from_millis(100);
const SOCKET_TIMEOUT: Duration = Duration::from_millis(500);

/// Argumenty, którymi dany agent wznawia sesję `id` — te same, których używa herdr.
/// Jedyne miejsce w parley zależne od konkretnego CLI; nieznany agent → brak zgłoszenia
/// (herdr wznowi go wtedy po swojemu).
pub fn resume_args(agent: &str, id: &str) -> Option<Vec<String>> {
    let args: &[&str] = match agent {
        "claude" | "cursor-agent" | "grok" | "devin" | "droid" | "qodercli" | "qwen" | "hermes" => {
            &["--resume", id]
        }
        "codex" => &["resume", id],
        "agy" => &["--conversation", id],
        "opencode" | "kimi" | "kilo" | "pi" => &["--session", id],
        _ => return None,
    };
    Some(args.iter().map(|s| s.to_string()).collect())
}

/// Pełna komenda wznowienia: `parley --as <nazwa> <agent> <argumenty wznowienia>`.
/// `None`, gdy agent jest nieznany albo któryś element złamałby reguły herdr
/// (apostrof lub znak sterujący odrzuca całe zgłoszenie).
pub fn resume_argv(name: &str, agent: &str, id: &str) -> Option<Vec<String>> {
    let mut argv = vec!["parley".to_string(), "--as".to_string(), name.to_string(), agent.to_string()];
    argv.extend(resume_args(agent, id)?);
    let ok = |s: &String| !s.is_empty() && !s.chars().any(|c| c == '\'' || c.is_control());
    argv.iter().all(ok).then_some(argv)
}

/// Identyfikator sesji z odpowiedzi `pane.get`, o ile zgłosił ją właśnie ten agent.
pub fn session_id(pane_get_response: &Value, agent: &str) -> Option<String> {
    let session = pane_get_response.pointer("/result/pane/agent_session")?;
    if session.get("agent")?.as_str()? != agent || session.get("kind")?.as_str()? != "id" {
        return None;
    }
    session.get("value")?.as_str().filter(|v| !v.is_empty()).map(str::to_string)
}

struct Target {
    socket: PathBuf,
    pane_id: String,
}

impl Target {
    fn from_env() -> Option<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        if var("HERDR_ENV")? != "1" {
            return None;
        }
        Some(Self { socket: var("HERDR_SOCKET_PATH")?.into(), pane_id: var("HERDR_PANE_ID")? })
    }

    fn request(&self, method: &str, params: Value) -> Option<Value> {
        let mut stream = UnixStream::connect(&self.socket).ok()?;
        stream.set_read_timeout(Some(SOCKET_TIMEOUT)).ok()?;
        stream.set_write_timeout(Some(SOCKET_TIMEOUT)).ok()?;
        let request = json!({ "id": format!("{SOURCE}:{method}"), "method": method, "params": params });
        stream.write_all(format!("{request}\n").as_bytes()).ok()?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).ok()?;
        serde_json::from_str(&line).ok()
    }
}

fn unix_nanos() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

/// Uruchamia w tle wątek pilnujący komendy wznowienia. Poza panelem herdr albo dla
/// agenta bez znanej komendy wznowienia nic nie robi. `current_name` zwraca aktualną
/// nazwę peera (zmienia się po `parley rename`).
pub fn spawn_resume_reporter(
    binary: &str,
    current_name: impl Fn() -> Option<String> + Send + 'static,
    stop: Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    let agent = Path::new(binary).file_name()?.to_str()?.to_string();
    resume_args(&agent, "probe")?;
    let target = Target::from_env()?;
    Some(std::thread::spawn(move || {
        let mut reported: Option<(String, String)> = None;
        while !stop.load(Ordering::SeqCst) {
            let state = target
                .request("pane.get", json!({ "pane_id": target.pane_id }))
                .and_then(|resp| session_id(&resp, &agent))
                .zip(current_name());
            if let Some((id, name)) = state
                && reported.as_ref() != Some(&(id.clone(), name.clone()))
                && let Some(argv) = resume_argv(&name, &agent, &id)
            {
                let params = json!({
                    "pane_id": target.pane_id,
                    "source": SOURCE,
                    "agent": agent,
                    "seq": unix_nanos(),
                    "agent_session_id": id,
                    "resume_argv": argv,
                });
                let accepted = target
                    .request("pane.report_agent_session", params)
                    .is_some_and(|resp| resp.get("error").is_none());
                if accepted {
                    reported = Some((id, name));
                }
            }
            let mut waited = Duration::ZERO;
            while waited < POLL_INTERVAL && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(STOP_CHECK);
                waited += STOP_CHECK;
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_argv_wraps_the_agent_resume_command_in_parley() {
        let argv = |agent| resume_argv("reviewer", agent, "abc-1").map(|v| v.join(" "));
        assert_eq!(argv("claude").as_deref(), Some("parley --as reviewer claude --resume abc-1"));
        assert_eq!(argv("codex").as_deref(), Some("parley --as reviewer codex resume abc-1"));
        assert_eq!(argv("agy").as_deref(), Some("parley --as reviewer agy --conversation abc-1"));
        assert_eq!(argv("sh"), None);
    }

    #[test]
    fn resume_argv_rejects_values_herdr_would_refuse() {
        assert_eq!(resume_argv("a", "claude", "it's"), None);
        assert_eq!(resume_argv("a", "claude", "x\x1b[0m"), None);
        assert_eq!(resume_argv("a", "claude", ""), None);
    }

    #[test]
    fn session_id_requires_a_session_reported_for_this_agent() {
        let resp = json!({"result": {"pane": {"agent_session":
            {"agent": "claude", "kind": "id", "source": "herdr:claude", "value": "abc"}}}});
        assert_eq!(session_id(&resp, "claude").as_deref(), Some("abc"));
        assert_eq!(session_id(&resp, "codex"), None);
        assert_eq!(session_id(&json!({"result": {"pane": {}}}), "claude"), None);
    }
}
