//! Cykl życia sesji Parley. Wiadomości i klawiatura mają oddzielne kanały.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};

use crate::mailbox::{self, ENV_DIR, ENV_SELF};
use crate::proxy::Proxy;

/// Zmienna, którą herdr czyta ze środowiska procesu na pierwszym planie panelu,
/// gdy wrapper zasłania prawdziwego agenta (https://herdr.dev — „sandbox wrappers").
const ENV_HERDR_AGENT: &str = "HERDR_AGENT";

/// Nazwa agenta dla herdr: nazwa binarki bez ścieżki (`/usr/bin/claude` → `claude`).
fn herdr_agent_hint(command: &[String]) -> Option<String> {
    let name = Path::new(command.first()?).file_name()?.to_str()?;
    (!name.is_empty()).then(|| name.to_string())
}

/// W panelu herdr agent działa w wewnętrznym PTY, więc herdr widzi tylko proces
/// `parley` i nie pokazuje agenta. Herdr czyta podpowiedź ze środowiska startowego
/// procesu, dlatego uruchamiamy samych siebie ponownie z `HERDR_AGENT=<agent>`.
/// (Komendę wznowienia po restarcie herdr zgłasza osobno moduł `herdr`.)
/// Jeśli `exec` się nie uda, po prostu działamy dalej bez podpowiedzi.
#[cfg(unix)]
fn reexec_with_herdr_hint(command: &[String]) {
    use std::os::unix::process::CommandExt;
    if std::env::var_os("HERDR_ENV").is_none() || std::env::var_os(ENV_HERDR_AGENT).is_some() {
        return;
    }
    let (Some(agent), Ok(exe)) = (herdr_agent_hint(command), std::env::current_exe()) else {
        return;
    };
    let mut args = std::env::args_os();
    let arg0 = args.next().unwrap_or_else(|| "parley".into());
    let _ = std::process::Command::new(exe)
        .arg0(arg0)
        .args(args)
        .env(ENV_HERDR_AGENT, agent)
        .exec();
}

pub fn run(as_id: Option<String>, mut command: Vec<String>) -> Result<()> {
    let agent = herdr_agent_hint(&command).context("empty command")?;
    anyhow::ensure!(matches!(agent.as_str(), "codex" | "claude" | "pi" | "opencode"),
        "unsupported agent '{agent}'. Use parley codex, claude, pi or opencode");

    #[cfg(unix)]
    reexec_with_herdr_hint(&command);
    let cwd = std::env::current_dir()?;
    let state_dir = cwd.join(mailbox::wrapper_state_dir(&cwd));
    if let Err(e) = crate::hygiene::ensure_gitignore(&cwd) {
        eprintln!("[parley] warning: failed to update .gitignore: {e}");
    }
    if let Err(e) = crate::skill::ensure_installed() {
        eprintln!("[parley] warning: failed to install parley skill: {e}");
    }

    let binary = command.first().context("empty command")?.clone();
    let lease = mailbox::register(&state_dir, &binary, as_id.as_deref())?;
    let id = lease.initial_name().to_string();

    let quiet = std::env::var_os("PARLEY_QUIET").is_some();
    let lang = detect_lang();
    let resumable = !command.iter().skip(1).take_while(|a| *a != "--").any(|a| {
        matches!(a.as_str(), "--help" | "-h" | "--version" | "-V" | "--print" | "-p"
            | "--no-session-persistence" | "--no-session")
    });
    if !quiet {
        eprintln!("{}", banner(&id, &command, &lang));
        set_terminal_title(&id);
    }

    let mut env: Vec<(String, String)> = vec![
        (ENV_DIR.into(), state_dir.to_string_lossy().into_owned()),
        (ENV_SELF.into(), lease.token().to_string()),
    ];
    if let Ok(self_exe) = std::env::current_exe()
        && let Some(path_val) = path_with_self_dir(&self_exe, std::env::var_os("PATH").as_deref())
    {
        env.push(("PATH".into(), path_val));
    }

    let (mut server, mut settings, mut opencode) = (None, None, None);
    match agent.as_str() {
        "opencode" => {
            opencode = crate::opencode::Session::prepare(&mut command, lease.token())?;
            if let Some(session) = &opencode {
                session.create(&cwd)?;
            }
        }
        "codex" => server = Some(crate::codex::Server::prepare(&mut command, &env)?),
        "claude" => settings = Some(crate::claude::prepare(&mut command, lease.peer_dir())?),
        _ => crate::pi::prepare(&mut command, lease.peer_dir())?,
    }
    let proxy_child = Proxy::spawn(&command, &cwd, &env)?;

    let stop = Arc::new(AtomicBool::new(false));
    let watcher = {
        let is_claude = agent == "claude";
        let peer_dir = lease.peer_dir().to_path_buf();
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let result = match (server, opencode) {
                (Some(server), _) => server.run(&peer_dir, &stop),
                (_, Some(session)) => session.run(&peer_dir, &stop),
                _ if is_claude => crate::claude::run(&peer_dir, &stop),
                // Pi's extension polls the inbox from inside Pi.
                _ => Ok(()),
            };
            if let Err(e) = result && !stop.load(Ordering::Relaxed) {
                eprintln!("[parley] native delivery stopped: {e:#}");
            }
        })
    };

    #[cfg(unix)]
    let herdr_reporter = {
        let peer_dir = lease.peer_dir().to_path_buf();
        crate::herdr::spawn_resume_reporter(
            &binary,
            move || mailbox::current_name(&peer_dir),
            Arc::clone(&stop),
        )
    };

    let recorder = resumable.then(|| {
        crate::resume::watch(&state_dir, lease.peer_dir(), &agent, Arc::clone(&stop))
    });
    let code = proxy_child.wait();

    stop.store(true, Ordering::SeqCst);
    if let Some(recorder) = recorder {
        recorder.thread().unpark();
        let _ = recorder.join();
    }
    let _ = watcher.join();
    #[cfg(unix)]
    if let Some(reporter) = herdr_reporter {
        let _ = reporter.join();
    }
    drop(settings);
    if resumable
        && let Some(session) = mailbox::session_id(lease.peer_dir())
        && let Some(name) = mailbox::current_name(lease.peer_dir())
        && let Some(hint) = resume_hint(&agent, &name, &session, &lang)
    {
        let saved = crate::resume::save(&state_dir, &name, &agent, &session);
        if !quiet {
            eprintln!("\n{hint}");
            match saved {
                Ok(n) if n > 1 => {
                    let label = if lang.to_lowercase().starts_with("pl") {
                        "Wznów wszystkie sesje projektu"
                    } else {
                        "Resume all project sessions"
                    };
                    eprintln!("\n[parley] {label}\nparley resume");
                }
                Err(e) => eprintln!("[parley] could not save session: {e:#}"),
                _ => {}
            }
        }
    }
    lease.deregister();
    std::process::exit(code);
}

fn resume_hint(agent: &str, name: &str, session: &str, lang: &str) -> Option<String> {
    // Only print arguments that are safe to paste as a single shell command.
    mailbox::validate_name(name).ok()?;
    if !crate::resume::valid_id(session) {
        return None;
    }
    let args = crate::herdr::resume_args(agent, session)?.join(" ");
    let prefix = if name == agent {
        "parley".into()
    } else {
        format!("parley --as {name}")
    };
    let label = if lang.to_lowercase().starts_with("pl") {
        "[parley] Wznów tę sesję przez Parley"
    } else {
        "[parley] Resume this session with Parley"
    };
    Some(format!("{label}\n{prefix} {agent} {args}"))
}

fn set_terminal_title(id: &str) {
    #[cfg(unix)]
    unsafe {
        if libc::isatty(2) != 1 {
            return;
        }
    }
    let mut err = std::io::stderr();
    let _ = write!(err, "\x1b]0;parley: {id}\x07");
    let _ = err.flush();
}

/// Jeśli katalog zawierający binarkę `parley` nie jest jeszcze w `PATH`, dokleja go.
fn path_with_self_dir(self_exe: &Path, current_path: Option<&std::ffi::OsStr>) -> Option<String> {
    let exe_dir = self_exe.parent()?;
    let existing: Vec<PathBuf> = current_path
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    if existing.iter().any(|p| p == exe_dir) {
        return None;
    }
    let mut paths = vec![exe_dir.to_path_buf()];
    paths.extend(existing);
    std::env::join_paths(paths).ok()?.into_string().ok()
}

fn detect_lang() -> String {
    ["PARLEY_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

fn banner(id: &str, command: &[String], lang: &str) -> String {
    let cmd = command.join(" ");
    if lang.to_lowercase().starts_with("pl") {
        format!(
            "[parley] Ten agent działa pod parley i może rozmawiać z innymi agentami w tym katalogu.\r\n\
             [parley] Nazywa się: {id}\r\n\
             [parley] Inna nazwa: uruchom  parley --as <nazwa> {cmd}\r\n\
             [parley] Napisz agentowi np. „wyślij do <nazwa>: …” albo „pokaż listę agentów”."
        )
    } else {
        format!(
            "[parley] This agent runs under parley and can talk to other agents in this directory.\r\n\
             [parley] Its name is: {id}\r\n\
             [parley] Different name: start it with  parley --as <name> {cmd}\r\n\
             [parley] Ask the agent e.g. \"send to <name>: ...\" or \"list agents\"."
        )
    }
}

pub fn incoming_text(from: &str, text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
    format!(
        "[parley message from {from}]: {text}  \
         ({from} cannot see your chat output; to reply to {from}, run the shell command: parley send {from} \"<your reply>\")"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_hint_uses_the_agent_syntax_and_current_name() {
        let hint = |agent, name| resume_hint(agent, name, "abc-123", "en").unwrap();
        assert_eq!(
            hint("claude", "claude"),
            "[parley] Resume this session with Parley\nparley claude --resume abc-123"
        );
        assert!(hint("codex", "codex-2").ends_with("\nparley --as codex-2 codex resume abc-123"));
        assert!(hint("pi", "pi").ends_with("\nparley pi --session abc-123"));
        assert!(hint("opencode", "oc").ends_with("\nparley --as oc opencode --session abc-123"));
    }

    #[test]
    fn resume_hint_rejects_unsafe_shell_arguments() {
        for id in ["", "--help", "x y", "id;ls", "$(cmd)", "id\n", "a\x1b[0m"] {
            assert!(resume_hint("claude", "claude", id, "en").is_none());
        }
        assert!(resume_hint("claude", "$name", "abc", "pl").is_none());
    }

    #[test]
    fn banner_names_peer_and_rename_command_in_user_language() {
        let cmd = vec!["codex".to_string(), "resume".to_string()];
        let pl = banner("codex-2", &cmd, "pl_PL.UTF-8");
        assert!(pl.contains("Nazywa się: codex-2"));
        assert!(pl.contains("parley --as <nazwa> codex resume"));
        let en = banner("codex-2", &cmd, "en_US.UTF-8");
        assert!(en.contains("Its name is: codex-2"));
        assert!(en.contains("parley --as <name> codex resume"));
        assert_eq!(banner("a", &cmd, ""), banner("a", &cmd, "de_DE"));
    }

    #[test]
    fn herdr_hint_is_the_agent_binary_name() {
        let hint = |c: &str| herdr_agent_hint(&[c.to_string(), "resume".to_string()]);
        assert_eq!(hint("claude").as_deref(), Some("claude"));
        assert_eq!(hint("/usr/local/bin/codex").as_deref(), Some("codex"));
        assert_eq!(herdr_agent_hint(&[]), None);
    }

    #[test]
    fn incoming_text_uses_parley_send() {
        let t = incoming_text("codex", "hi");
        assert!(t.starts_with("[parley message from codex]: hi"));
        assert!(t.contains("cannot see your chat output"));
        assert!(t.contains("parley send codex"));
    }

    #[test]
    fn path_with_self_dir_prepends_only_when_missing() {
        let exe = Path::new("/opt/parley/bin/parley");
        let p = path_with_self_dir(exe, Some(std::ffi::OsStr::new("/usr/bin:/bin"))).unwrap();
        assert!(p.starts_with("/opt/parley/bin:"));
        assert!(path_with_self_dir(exe, Some(std::ffi::OsStr::new("/opt/parley/bin:/usr/bin"))).is_none());
    }
}
