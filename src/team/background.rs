//! GNU Screen supplies an optional, reconnectable PTY. The regular foreground
//! launcher, CLI and MCP lifecycle remain unchanged.
use super::{Task, Team, config, launcher, monitor, project, session};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn screen() -> Command {
    let mut c = Command::new("screen");
    c.env_remove("STY")
        .env_remove("REX_BLOCK")
        .env_remove("HERDR_PANE");
    c
}
fn prefix() -> Result<String> {
    Ok(format!("parley-{}-", monitor::project_key()?))
}
fn spawn(id: &str, args: &[String]) -> Result<()> {
    ensure!(
        !sessions()?.iter().any(|(s, _, _)| s == id),
        "session already open in background"
    );
    let name = format!("{}{id}", prefix()?);
    let status = screen()
        .env("PARLEY_SCREEN", id)
        .args(["-c", "/dev/null", "-dmS", &name])
        .arg(std::env::current_exe()?)
        .args(args)
        .status()
        .context("GNU Screen jest wymagany do pracy w tle")?;
    ensure!(status.success(), "screen: {status}");
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(40));
        if sessions()?.iter().any(|(s, _, _)| s == id) {
            println!("{id}  ·  parley attach {id}");
            return Ok(());
        }
    }
    bail!("Brak aktywnego ekranu {id}. Sprawdź CLI i GNU Screen.")
}
pub fn start(
    host: &str,
    cli: &[String],
    private: bool,
    id: &str,
    resume: Option<&str>,
) -> Result<()> {
    let mut args = if let Some(native) = resume {
        vec!["resume".into(), native.to_owned()]
    } else {
        vec![host.to_owned()]
    };
    args.push("--no-monitor".into());
    if private {
        args.push("--private".into())
    }
    args.extend_from_slice(cli);
    spawn(id, &args)
}
fn sessions() -> Result<Vec<(String, String, String)>> {
    let out = screen().arg("-ls").output().context("GNU Screen")?;
    let prefix = prefix()?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|s| {
            let name = s.split_whitespace().next()?;
            let (pid, suffix) = name.split_once('.')?;
            let id = suffix.strip_prefix(&prefix)?;
            if !session::valid_id(id) || pid.parse::<u32>().is_err() {
                return None;
            }
            Some((
                id.into(),
                name.into(),
                s.split_once('(')?.1.trim_end_matches(')').into(),
            ))
        })
        .collect())
}
pub fn run(action: &str, rest: &[String]) -> Result<()> {
    match (action, rest) {
        ("notify", [op]) => {
            match op.as_str() {
                "on" => project::write("notify", &json!(true))?,
                "off" => project::write("notify", &json!(false))?,
                "status" => {}
                _ => bail!("parley notify on|off|status"),
            }
            println!(
                "Powiadomienia · {}",
                match notification_setting()? {
                    Some(true) => "on",
                    Some(false) => "off",
                    None => "nie ustawiono (zwykłe sesje, koniec pracy i pilne sprawy)",
                }
            );
        }
        ("schedule", args) => return schedule(args),
        ("ps", []) => {
            let list = sessions()?;
            if list.is_empty() {
                println!("Brak sesji w tle.")
            }
            for (id, _, state) in list {
                println!("{id}  {state}")
            }
        }
        ("attach" | "detach" | "stop", [id]) => {
            let list = sessions()?;
            let mut matching = list.iter().filter(|(s, _, _)| s == id);
            let (_, name, _) = matching.next().context("Nieznany ekran w tym katalogu")?;
            ensure!(matching.next().is_none(), "Niejednoznaczny ekran");
            let mut c = screen();
            match action {
                "attach" => return Err(c.args(["-r", name]).exec().into()),
                "detach" => c.args(["-d", name]),
                _ => c.args(["-S", name, "-X", "quit"]),
            };
            ensure!(c.status()?.success(), "screen: {action} failed");
        }
        _ => bail!("parley ps | attach ID | detach ID | stop ID | notify on|off|status"),
    }
    Ok(())
}

// A schedule runner owns its process. The journal reports completion before
// Team interprets questions, so notify once after persisting the final outcome.
static SCHEDULER: std::sync::OnceLock<fs::File> = std::sync::OnceLock::new();

// Only Task::launch uses this hook. The parent keeps CLOEXEC, so neither
// notifications nor catalog helpers can prolong an orphaned CLI's lease.
pub(super) fn scheduled() -> bool {
    SCHEDULER.get().is_some()
}

pub(super) fn inherit_runner_lock(cmd: &mut Command) {
    if let Some(lock) = SCHEDULER.get() {
        super::service::inherit_lock(cmd, lock);
    }
}

pub fn notify(event: &str, name: &str, status: &str) -> bool {
    if SCHEDULER.get().is_some() {
        return false;
    }
    send_notification(name, notification_text(event, status))
}

fn notification_text(event: &str, status: &str) -> &'static str {
    match (event, status) {
        ("agent_question", _) => "ma pytanie",
        ("launch_failed", _) => "nie udało się uruchomić",
        (_, "done") => "wynik gotowy",
        (_, "timeout") => "limit czasu",
        (_, "stopped" | "interrupted") => "zatrzymano",
        (_, "restarted") => "uruchomiono ponownie",
        _ => "błąd",
    }
}

fn schedule_text(result: &Value) -> &'static str {
    if result["question"] == true {
        return "ma pytanie";
    }
    match result["reason"].as_str() {
        Some("launch") => "błąd: uruchomienie",
        Some("missing_cli") => "błąd: brak programu",
        Some("denied") => "błąd: odmowa dostępu",
        Some("limit") => "błąd: przekroczono limit",
        Some("exit") => "błąd: niezerowy kod wyjścia",
        _ => notification_text("", result["status"].as_str().unwrap_or_default()),
    }
}

fn notification_setting() -> Result<Option<bool>> {
    // Match project::dir and session::private_dir without creating state.
    // In particular, .local can itself be a link on the write path.
    let mut dir = std::path::PathBuf::from(std::env::var_os("HOME").context("missing HOME")?);
    ensure!(dir.is_absolute(), "HOME must be absolute");
    dir.push(".local/state/parley");
    for part in ["projects", &monitor::project_key()?] {
        dir.push(part);
        let meta = match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            meta => meta?,
        };
        ensure!(
            meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "unsafe Parley state directory"
        );
    }
    match fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("notify"))
    {
        Ok(file) => {
            ensure!(file.metadata()?.is_file(), "invalid notify setting");
            Ok(Some(serde_json::from_reader(file)?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn attention(project: &str, agent: Option<&str>, kind: &str) -> bool {
    // The wake queue retries a busy notifier. Explicitly disabled alerts
    // are already handled and must not be retried if the setting changes.
    match notification_setting() {
        Ok(Some(false)) => return true,
        Err(_) => return false,
        _ => {}
    }
    if kind == "request" {
        let source = agent
            .map(|name| format!(" z projektu {name}"))
            .unwrap_or_default();
        return display(
            &format!("{project} · nowe zgłoszenie{source}, wróć do sesji"),
            false,
        );
    }
    // Another chat in this window has replaced the one with this team.
    if let Some(id) = agent
        && let Some(what) = match kind {
            "old_question" => Some("pytanie w poprzednim zespole"),
            "all_question" => Some("zespół wymaga uwagi, w poprzednim czeka pytanie"),
            "all_waiting" => Some("praca zespołu zakończona, w poprzednim czeka pytanie"),
            "old_finished" => Some("praca poprzedniego zespołu zakończona"),
            "all_finished" => Some("praca zespołu zakończona, poprzedniego też"),
            "all_attention" => Some("zespół wymaga uwagi, poprzedni zakończył pracę"),
            _ => None,
        }
    {
        return display(
            &format!("{project} · {what}, wróć do niego przez parley resume {id}"),
            false,
        );
    }
    let label = match kind {
        "reply" => "odpowiedź na zgłoszenie",
        "requests" => "zgłoszenia wymagają uwagi",
        "attention" => "zespół i zgłoszenia wymagają uwagi",
        "question" | "agent_question" => "pytanie",
        "limit" | "quota" => "limit",
        "denied" | "permission_denied" => "odmowa dostępu",
        "silent" | "silence" => "cisza",
        "loop" => "zapętlenie",
        "interrupted" => "przerwano",
        "unavailable" => "agent niedostępny",
        "done" | "ready" => "wynik gotowy",
        "finished" => "praca zespołu zakończona",
        _ => "błąd",
    };
    let who = agent.map(|a| format!("agent {a}: ")).unwrap_or_default();
    display(&format!("{project} · {who}{label}, wróć do sesji"), false)
}

pub(super) fn notifications_on() -> bool {
    matches!(notification_setting(), Ok(Some(true)))
}

fn send_notification(name: &str, what: &str) -> bool {
    if !notifications_on() {
        return false;
    }
    let folder = std::env::current_dir()
        .ok()
        .and_then(|d| d.file_name().map(|s| s.to_string_lossy().to_string()))
        .unwrap_or_default();
    let body = format!("{folder} · {name} · {what}");
    // The scheduler has no wake queue. The previous popup has a 2 s
    // watchdog, so allow one polling interval beyond it and stop on TERM.
    let deadline = Instant::now() + Duration::from_millis(2100);
    loop {
        if display(&body, stopping()) {
            return true;
        }
        if SCHEDULER.get().is_none() || stopping() || Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

// A detached waiter would disappear on process exit, leaving its process
// group behind. Drain the single outstanding notification on normal exit.
enum Notifier {
    New,
    Active(Option<JoinHandle<()>>),
    Closed,
}
static NOTIFIER: Mutex<Notifier> = Mutex::new(Notifier::New);

extern "C" fn finish_notification() {
    let mut slot = NOTIFIER.lock().unwrap_or_else(|e| e.into_inner());
    if let Notifier::Active(Some(worker)) = std::mem::replace(&mut *slot, Notifier::Closed) {
        let _ = worker.join();
    }
}

pub(super) fn display(body: &str, wait: bool) -> bool {
    // Integration binaries are not built with cfg(test). Their disposable
    // HOME also reaches grandchildren which discard the caller's environment.
    if (cfg!(test) && std::env::var_os("TEST_PARLEY_NOTIFIER").is_none())
        || std::env::var_os("HOME").is_none_or(|home| {
            let home = std::path::Path::new(&home);
            let silent = home.join(".parley-test-no-notifications");
            // Tests of whole sessions create this file to count the calls.
            if silent.is_dir()
                && let Ok(mut log) = fs::OpenOptions::new().append(true).open(silent.join("log"))
            {
                use std::io::Write;
                let _ = writeln!(log, "{body}");
            }
            !home.is_absolute() || !home.is_dir() || silent.is_dir()
        })
    {
        return true;
    }
    let body = clean_notification(body);
    let channel = notification_channel();
    if channel != Channel::Desktop {
        return queue_terminal(channel, body);
    }
    desktop(&body, wait)
}

fn desktop(body: &str, wait: bool) -> bool {
    // Drop overlapping popups instead of queuing unbounded work.
    let Ok(mut slot) = NOTIFIER.try_lock() else {
        return false;
    };
    if matches!(*slot, Notifier::New) {
        if unsafe { libc::atexit(finish_notification) } != 0 {
            return false;
        }
        *slot = Notifier::Active(None);
    }
    let Notifier::Active(worker) = &mut *slot else {
        return false;
    };
    if worker.as_ref().is_some_and(|w| !w.is_finished()) {
        return false;
    }
    if let Some(done) = worker.take() {
        let _ = done.join();
    }
    let Ok(child) = super::quota::ChildGroup::spawn(
        notification_command(body)
            .stdin(Stdio::null())
            .stderr(Stdio::null()),
    ) else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    let watch = move || {
        let mut shutdown_grace = None;
        while Instant::now() < deadline && matches!(child.exited(), Ok(None)) {
            if stopping()
                && shutdown_grace.get_or_insert_with(Instant::now).elapsed()
                    >= Duration::from_millis(200)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // ChildGroup kills the entire group before reaping its leader,
        // including on early leader exit and thread creation failure.
    };
    if wait {
        watch();
        true
    } else {
        *worker = std::thread::Builder::new().spawn(watch).ok();
        worker.is_some()
    }
}

fn clean_notification(body: &str) -> String {
    let mut body = monitor::trace::clean(body);
    body.retain(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'));
    body
}

// A single writer keeps bursts in order, even after a short write.
// On shutdown the whole queue shares one deadline.
struct TerminalQueue {
    sender: std::sync::mpsc::Sender<(Channel, String)>,
    writer: JoinHandle<()>,
}
static TERMINAL: Mutex<Option<TerminalQueue>> = Mutex::new(None);

static TERMINAL_DEADLINE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn terminal_expired() -> bool {
    TERMINAL_DEADLINE
        .get()
        .is_some_and(|until| Instant::now() >= *until)
}

extern "C" fn finish_terminal() {
    let _ = TERMINAL_DEADLINE.set(Instant::now() + Duration::from_secs(2));
    let queue = TERMINAL.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(TerminalQueue { sender, writer }) = queue {
        drop(sender);
        let _ = writer.join();
    }
}

fn queue_terminal(channel: Channel, body: String) -> bool {
    let mut slot = TERMINAL.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let (sender, receiver) = std::sync::mpsc::channel::<(Channel, String)>();
        let Ok(writer) = std::thread::Builder::new().spawn(move || {
            for (channel, body) in receiver {
                if terminal_expired() {
                    break;
                }
                deliver_terminal(&channel, &body);
            }
        }) else {
            return false;
        };
        if unsafe { libc::atexit(finish_terminal) } != 0 {
            return false;
        }
        *slot = Some(TerminalQueue { sender, writer });
    }
    slot.as_ref()
        .is_some_and(|q| q.sender.send((channel, body)).is_ok())
}

fn write_with_retry(
    mut bytes: &[u8],
    mut write: impl FnMut(&[u8]) -> std::io::Result<usize>,
) -> std::io::Result<()> {
    use std::io::ErrorKind;
    let mut retries = 20;
    loop {
        match write(bytes) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) if n == bytes.len() => return Ok(()),
            Ok(n) => {
                bytes = &bytes[n..];
                continue;
            }
            Err(e)
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
                    || e.raw_os_error() == Some(libc::EBUSY) => {}
            Err(e) => return Err(e),
        }
        if retries == 0 || terminal_expired() {
            return Err(ErrorKind::TimedOut.into());
        }
        retries -= 1;
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Channel {
    Desktop,
    Osc(String),
    Screen,
    Zellij,
    Herdr(String),
    Tmux(String, String),
}

// The first terminal server between this MCP process and init owns our
// terminal. Outer multiplexers' environment variables can survive nesting.
fn lineage() -> Vec<(u32, String)> {
    let mut pid = std::process::id();
    let mut chain = Vec::new();
    for _ in 0..48 {
        let Some((parent, name)) = monitor::process::parent(pid) else {
            break;
        };
        chain.push((pid, name));
        if parent <= 1 || parent == pid {
            break;
        }
        pid = parent;
    }
    chain
}

fn notification_channel() -> Channel {
    use std::io::IsTerminal;
    if SCHEDULER.get().is_some()
        && !std::io::stdin().is_terminal()
        && !std::io::stdout().is_terminal()
        && !std::io::stderr().is_terminal()
    {
        return Channel::Desktop;
    }
    // Test children use synthetic environments and PTYs, never a host mux.
    let chain = if cfg!(test) { vec![] } else { lineage() };
    let channel = detect(&chain, var);
    // `schedule start` runs in a detached Screen nobody looks at.
    if SCHEDULER.get().is_some()
        && (channel == Channel::Screen || var("PARLEY_SCREEN") == "schedule")
    {
        return Channel::Desktop;
    }
    channel
}

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

fn detect(chain: &[(u32, String)], env: impl Fn(&str) -> String) -> Channel {
    let program = env("TERM_PROGRAM").to_ascii_lowercase();
    let herdr = || {
        let pane = env("HERDR_PANE_ID");
        if env("HERDR_ENV") == "1"
            && !pane.is_empty()
            && !pane.starts_with('-')
            && std::path::Path::new(&env("HERDR_SOCKET_PATH")).is_absolute()
        {
            Some(Channel::Herdr(pane))
        } else {
            None
        }
    };
    let tmux = || {
        let pane = env("TMUX_PANE");
        if pane
            .strip_prefix('%')
            .is_some_and(|s| s.parse::<u32>().is_ok())
            && !env("TMUX").is_empty()
        {
            Some(Channel::Tmux(pane, program.clone()))
        } else {
            None
        }
    };
    for (_, name) in chain {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "herdr" => return herdr().unwrap_or(Channel::Desktop),
            "tmux" | "tmux: server" => return tmux().unwrap_or(Channel::Desktop),
            "screen" => return Channel::Screen,
            "zellij" | "zellij-server" => return Channel::Zellij,
            "terminal" => return Channel::Desktop,
            "rex server" => return Channel::Osc("rex".into()),
            "itermserver" | "iterm2" => return Channel::Osc("iterm2".into()),
            "wezterm-gui" | "wezterm-mux-ser" => return Channel::Osc("wezterm".into()),
            "ghostty" | "kitty" => return Channel::Osc(name),
            _ => {}
        }
    }

    // Without process metadata any variable can be left over from another
    // terminal. Incomplete ones prove nothing. Herdr and tmux also have to
    // confirm the pane before anything is sent.
    let zellij = !env("ZELLIJ").is_empty() || !env("ZELLIJ_SESSION_NAME").is_empty();
    let screen = (!env("STY").is_empty() || !env("PARLEY_SCREEN").is_empty())
        && env("TERM").starts_with("screen");
    let mut found = [
        herdr(),
        tmux(),
        zellij.then_some(Channel::Zellij),
        screen.then_some(Channel::Screen),
    ]
    .into_iter()
    .flatten();
    match (found.next(), found.next()) {
        (None, _) => terminal(env),
        (Some(channel), None) => channel,
        // tmux sets the same TERM as Screen.
        (Some(channel @ Channel::Tmux(..)), Some(Channel::Screen)) => channel,
        // Never choose between nested multiplexers by an arbitrary priority.
        _ => Channel::Desktop,
    }
}

/// The terminal named by the environment, without any multiplexer.
fn terminal(env: impl Fn(&str) -> String) -> Channel {
    let program = env("TERM_PROGRAM").to_ascii_lowercase();
    let term = env("TERM");
    // Every terminal sets TERM again, so this is an unknown multiplexer.
    // It would swallow a sequence for the terminal around it.
    if term.starts_with("screen") || term.starts_with("tmux") {
        Channel::Desktop
    } else if osc(&program, "").is_some() {
        Channel::Osc(program)
    } else if program.is_empty() && term == "xterm-kitty" && !env("KITTY_WINDOW_ID").is_empty() {
        Channel::Osc("kitty".into())
    } else if program.is_empty() && !env("REX_BLOCK").is_empty() {
        Channel::Osc("rex".into())
    } else {
        Channel::Desktop
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Delivery {
    Tty(String),
    Desktop,
    Herdr,
    /// The variables of a multiplexer are left over from another terminal.
    Elsewhere,
}

fn is_multiplexer(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "herdr" | "tmux" | "tmux: server" | "screen" | "zellij" | "zellij-server"
    )
}

// `screen -ls` prints "PID.name (Attached)" or "(Multi, attached)", on some
// systems with a date in front of the state.
fn screen_attached(list: &str, server: u32) -> bool {
    list.lines().any(|line| {
        line.split_whitespace()
            .next()
            .and_then(|name| name.split_once('.'))
            .is_some_and(|(pid, _)| pid.parse() == Ok(server))
            && line.rsplit_once('(').is_some_and(|(_, state)| {
                let state = state.trim().to_ascii_lowercase();
                state == "attached)" || state.ends_with(" attached)")
            })
    })
}

fn resolve(
    channel: &Channel,
    body: &str,
    chain: &[(u32, String)],
    mut probe: impl FnMut(&str, &[&str]) -> Result<Vec<u8>>,
) -> Result<Delivery> {
    use Delivery::{Desktop, Tty};
    // An outer server can still be in the same process tree. Only count
    // descendants of the innermost server when verifying the pane.
    let ours = |pid: u64| {
        chain
            .iter()
            .take_while(|(_, name)| !matches!(name.as_str(), "herdr" | "tmux" | "tmux: server"))
            .any(|(id, _)| u64::from(*id) == pid)
    };
    // The process tree can end early, e.g. at a login process of root. Then
    // only variables chose the multiplexer, and a failed check disproves it.
    let unowned = || {
        if chain.iter().any(|(_, name)| is_multiplexer(name)) {
            Desktop
        } else {
            Delivery::Elsewhere
        }
    };
    Ok(match channel {
        Channel::Desktop => Desktop,
        Channel::Osc(program) => osc(program, body).map_or(Desktop, Tty),
        // GNU Screen's ANSI Privacy Message goes to its own message line,
        // which nobody sees in a detached session.
        Channel::Screen => {
            let server = chain
                .iter()
                .find(|(_, name)| name.eq_ignore_ascii_case("screen"))
                .map(|(pid, _)| *pid);
            let attached = server.is_some_and(|pid| {
                probe("screen", &["-ls"])
                    .is_ok_and(|list| screen_attached(&String::from_utf8_lossy(&list), pid))
            });
            if attached {
                Tty(format!("\x1b^Parley · {body}\x1b\\"))
            } else {
                Desktop
            }
        }
        Channel::Zellij => {
            let version = probe("zellij", &["--version"])?;
            let version = std::str::from_utf8(&version)?
                .split_whitespace()
                .nth(1)
                .unwrap_or("");
            let mut numbers = version.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
            let v = std::array::from_fn(|_| numbers.next().unwrap_or(0));
            if v >= [0, 45, 0] {
                Tty(osc777(body))
            } else if v >= [0, 44, 1] {
                Tty(osc("kitty", body).unwrap())
            } else {
                Desktop
            }
        }
        Channel::Herdr(pane) => {
            // notification.show is scoped to the inherited server socket,
            // not a pane. Never use a focused pane or a stale socket.
            let help = probe("herdr", &["--help"])?;
            if !String::from_utf8_lossy(&help).contains("herdr notification") {
                return Ok(unowned());
            }
            let reply: Value = serde_json::from_slice(&probe(
                "herdr",
                &["pane", "process-info", "--pane", pane],
            )?)?;
            let info = &reply["result"]["process_info"];
            let owner = info["shell_pid"].as_u64().is_some_and(ours)
                || info["foreground_processes"]
                    .as_array()
                    .is_some_and(|ps| ps.iter().any(|p| p["pid"].as_u64().is_some_and(ours)));
            if info["pane_id"] == *pane && owner {
                Delivery::Herdr
            } else {
                unowned()
            }
        }
        Channel::Tmux(pane, program) => {
            let data = probe(
                "tmux",
                &[
                    "display-message",
                    "-p",
                    "-t",
                    pane,
                    "#{pane_pid}|#{client_termtype}|#{client_termname}",
                ],
            )?;
            let mut fields = std::str::from_utf8(&data)?.trim().split('|');
            if !fields.next().and_then(|s| s.parse().ok()).is_some_and(ours) {
                return Ok(unowned());
            }
            let option = probe(
                "tmux",
                &["show-options", "-Apqv", "-t", pane, "allow-passthrough"],
            )?;
            match std::str::from_utf8(&option)?.trim() {
                "all" => {}
                // tmux silently drops sequences from a pane no client shows.
                "on" => {
                    let view = probe(
                        "tmux",
                        &[
                            "display-message",
                            "-p",
                            "-t",
                            pane,
                            "#{window_active_clients}|#{window_zoomed_flag}|#{pane_active}",
                        ],
                    )?;
                    let mut view = std::str::from_utf8(&view)?.trim().split('|');
                    let shown = view
                        .next()
                        .and_then(|n| n.parse::<u32>().ok())
                        .is_some_and(|clients| clients > 0);
                    let zoomed = view.next() == Some("1");
                    if !shown || (zoomed && view.next() != Some("1")) {
                        return Ok(Desktop);
                    }
                }
                _ => return Ok(Desktop),
            }
            let outer = fields.chain([program.as_str()]).find_map(|field| {
                let name = field
                    .split_whitespace()
                    .next()?
                    .trim_start_matches("xterm-");
                osc(name, body)
            });
            match outer {
                Some(sequence) => Tty(format!(
                    "\x1bPtmux;{}\x1b\\",
                    sequence.replace('\x1b', "\x1b\x1b")
                )),
                None => Desktop,
            }
        }
    })
}

// Even a rate-limited notification can exit successfully. Never repeat an
// ambiguous success or override disabled notifications.
fn herdr_busy(reply: &[u8]) -> bool {
    serde_json::from_slice::<Value>(reply).is_ok_and(|v| {
        let result = &v["result"];
        result["shown"] == false
            && matches!(
                result["reason"].as_str(),
                Some("busy" | "rate_limited" | "no_foreground_client")
            )
    })
}

fn deliver_terminal(channel: &Channel, body: &str) {
    // All CLI queries, retries and writes run off the MCP thread. A broken
    // connection to a supported mux must not produce a second desktop alert.
    let mut chain = match channel {
        Channel::Tmux(..) | Channel::Herdr(_) | Channel::Screen => lineage(),
        _ => Vec::new(),
    };
    // Above a login process of root only STY names the server.
    if *channel == Channel::Screen
        && !chain
            .iter()
            .any(|(_, name)| name.eq_ignore_ascii_case("screen"))
        && let Some((pid, _)) = var("STY").split_once('.')
        && let Ok(pid) = pid.parse()
    {
        chain.push((pid, "screen".into()));
    }
    let run = |program: &str, args: &[&str]| {
        let mut cmd = Command::new(program);
        cmd.args(args);
        if program == "screen" {
            // Some versions list sessions and still exit with 1.
            cmd = Command::new("/bin/sh");
            cmd.args(["-c", "screen -ls; :"]).env_remove("STY");
        }
        super::quota::read_catalog(&mut cmd, Duration::from_millis(450))
    };
    deliver_with(channel, body, &chain, run, terminal(var), |delivery| {
        match delivery {
            Delivery::Tty(sequence) => {
                let _ = write_with_retry(sequence.as_bytes(), |bytes| {
                    write_terminal(std::path::Path::new("/dev/tty"), bytes)
                });
                true
            }
            Delivery::Herdr => run("herdr", &["notification", "show", "Parley", "--body", body])
                .is_ok_and(|reply| !herdr_busy(&reply)),
            Delivery::Desktop | Delivery::Elsewhere => {
                // Another popup can still be on its way.
                let deadline = Instant::now() + Duration::from_secs(3);
                while !desktop(body, true) && Instant::now() < deadline && !terminal_expired() {
                    std::thread::sleep(Duration::from_millis(100));
                }
                true
            }
        }
    });
}

fn deliver_with(
    channel: &Channel,
    body: &str,
    chain: &[(u32, String)],
    mut run: impl FnMut(&str, &[&str]) -> Result<Vec<u8>>,
    terminal: Channel,
    mut send: impl FnMut(Delivery) -> bool,
) {
    // Used only before anything has been sent.
    let elsewhere = || match &terminal {
        Channel::Osc(program) => osc(program, body).map_or(Delivery::Desktop, Delivery::Tty),
        _ => Delivery::Desktop,
    };
    let proven = chain.iter().any(|(_, name)| is_multiplexer(name));
    let mut verified = proven;
    for attempt in 0..3 {
        if terminal_expired() {
            return;
        }
        match resolve(channel, body, chain, &mut run) {
            Ok(Delivery::Elsewhere) => {
                send(elsewhere());
                return;
            }
            Ok(delivery) => {
                verified = true;
                if send(delivery) {
                    return;
                }
            }
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                send(if proven {
                    Delivery::Desktop
                } else {
                    elsewhere()
                });
                return;
            }
            Err(_) => {}
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(250 * (attempt + 1)));
        }
    }
    // Every check failed, so nothing shows that this multiplexer is ours.
    if !verified {
        send(elsewhere());
    }
}

fn osc777(body: &str) -> String {
    format!("\x1b]777;notify;Parley;{body}\x07")
}

fn osc(terminal: &str, body: &str) -> Option<String> {
    Some(match terminal.to_ascii_lowercase().as_str() {
        "rex" | "ghostty" | "wezterm" => osc777(body),
        "iterm.app" | "iterm2" => format!("\x1b]9;Parley · {body}\x07"),
        "kitty" => format!("\x1b]99;i=parley:d=0;Parley\x1b\\\x1b]99;i=parley:p=body;{body}\x1b\\"),
        _ => return None,
    })
}

// OSC belongs to the controlling terminal, never to the MCP output pipe.
// Keep each individual attempt nonblocking.
fn write_terminal(tty: &std::path::Path, sequence: &[u8]) -> std::io::Result<usize> {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(tty)?;
    // Don't suspend a background MCP process in a terminal with stty tostop.
    let fd = file.as_raw_fd();
    unsafe {
        let mut attrs = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut attrs) == 0
            && attrs.c_lflag & libc::TOSTOP != 0
            && libc::tcgetpgrp(fd) != libc::getpgrp()
        {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
    }
    // A full PTY can take arbitrarily long to resume. Wait in the writer,
    // without spending attempts or extending shutdown. On macOS poll(2)
    // reports POLLNVAL for /dev/tty even when the descriptor is valid.
    if (fd as usize) < libc::FD_SETSIZE {
        while !terminal_expired() {
            let ready = unsafe {
                let mut set = std::mem::zeroed();
                libc::FD_ZERO(&mut set);
                libc::FD_SET(fd, &mut set);
                let mut timeout = libc::timeval {
                    tv_sec: 0,
                    tv_usec: 100_000,
                };
                libc::select(
                    fd + 1,
                    std::ptr::null_mut(),
                    &mut set,
                    std::ptr::null_mut(),
                    &mut timeout,
                )
            };
            match ready {
                -1 => return Err(std::io::Error::last_os_error()),
                0 => continue,
                _ => break,
            }
        }
    }
    file.write(sequence)
}

fn notification_command(body: &str) -> Command {
    #[cfg(target_os = "macos")]
    let mut c = {
        let program = if cfg!(test) {
            "./osascript"
        } else {
            "/usr/bin/osascript"
        };
        let mut c = Command::new(program);
        c.args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title \"Parley\"",
            "-e",
            "end run",
            "--",
            body,
        ]);
        c
    };
    #[cfg(not(target_os = "macos"))]
    let mut c = {
        let mut c = Command::new(if cfg!(test) {
            "./notify-send"
        } else {
            "notify-send"
        });
        c.args(["--", "Parley", body]);
        c
    };
    c.stdout(Stdio::null());
    c
}

fn schedule_reader() -> Result<Option<super::db::Db>> {
    let path = project::dir()?.join("schedule.sqlite");
    if !path.try_exists()? {
        return Ok(None);
    }
    Ok(Some(super::db::Db::open_v1(&path, 300, false)?))
}

// A failed final write cannot change the row. Until the next runner
// repairs it, only a held runner.lock can indicate a live attempt.
fn print_schedule_row(row: &str) -> Result<()> {
    let mut value: Value = serde_json::from_str(row)?;
    if value["status"] == "running" {
        let active = match fs::File::open(project::dir()?.join("runner.lock")) {
            Ok(lock) => match lock.try_lock_shared() {
                Ok(()) => false,
                Err(fs::TryLockError::WouldBlock) => true,
                Err(e) => return Err(e.into()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        if !active {
            value["status"] = json!("interrupted");
            println!("{value}");
            return Ok(());
        }
    }
    println!("{row}");
    Ok(())
}

const HELP:&str="parley schedule add INTERWAŁ CLI MODEL EFFORT 'polecenie'   np. 30m, 4h, 1d
Modele i poziomy: parley models --json. Pomiń EFFORT tylko dla modelu bez obsługi effortu.
parley schedule list | remove ID | result ID
parley schedule start | run | stop
Zadania tylko do odczytu. Pierwsze wykonanie po interwale. Start używa GNU Screen, run działa na pierwszym planie. CLI może wysyłać dane do dostawcy i zużywać płatne tokeny.";
fn schedules() -> Result<super::db::Db> {
    let path = project::dir()?.join("schedule.sqlite");
    let db = super::db::Db::open_v1(&path, 300, true)?;
    db.init_v1(|| {
        db.run(
            "CREATE TABLE IF NOT EXISTS jobs(
                id TEXT PRIMARY KEY,period INTEGER,due INTEGER,spec TEXT,result TEXT
            )",
            &[],
        )
    })?;
    Ok(db)
}
fn interval(s: &str) -> Result<u64> {
    let count = s
        .get(..s.len().saturating_sub(1))
        .context(HELP)?
        .parse::<u64>()?;
    let unit = match s.as_bytes().last() {
        Some(b'm') => 60,
        Some(b'h') => 3600,
        Some(b'd') => 86400,
        _ => bail!(HELP),
    };
    count
        .checked_mul(unit * 1000)
        .filter(|&ms| ms > 0 && ms <= i64::MAX as u64 - project::now())
        .context("Podaj dodatni interwał mieszczący się w zakresie dat harmonogramu")
}
static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
extern "C" fn shutdown(_: libc::c_int) {
    STOP.store(true, std::sync::atomic::Ordering::Relaxed)
}
fn stopping() -> bool {
    STOP.load(std::sync::atomic::Ordering::Relaxed)
}

fn schedule(args: &[String]) -> Result<()> {
    let Some((op, args)) = args.split_first() else {
        println!("{HELP}");
        return Ok(());
    };
    match (op.as_str(), args) {
        ("add", [period, cli, selection @ .., task]) if selection.len() <= 2 => {
            ensure!(
                matches!(cli.as_str(), "codex" | "pi" | "agy" | "claude"),
                "unsupported scheduled CLI"
            );
            let ms = interval(period)?;
            let id = launcher::short_id()?;
            let mut req = Task {
                name: format!("cron-{id}"),
                backend: cli.clone(),
                model: selection.first().cloned(),
                effort: selection.get(1).cloned(),
                task: Some(task.clone()),
                ..Default::default()
            };
            let registry = config::Registry::new();
            config::require_choice(&mut req, &config::catalog(&registry)?)?;
            req.validate(&registry)?;
            let spec = json!({"name":req.name,"backend":req.backend,"model":req.model,"effort":req.effort,"task":task});
            schedules()?.run(
                "INSERT INTO jobs(id,period,due,spec) VALUES(?,?,?,?)",
                &[
                    &id,
                    &ms.to_string(),
                    &(project::now() + ms).to_string(),
                    &spec.to_string(),
                ],
            )?;
            println!("{id} · {cli} co {period} · parley schedule start");
        }
        ("list", []) => {
            let query = "SELECT json_object('id',id,'every_ms',period,'next_ms',due,
                'task',json(spec),'status',json_extract(result,'$.status')) FROM jobs ORDER BY due";
            let Some(db) = schedule_reader()? else {
                return Ok(());
            };
            for row in db.rows(query, &[])? {
                print_schedule_row(&row)?;
            }
        }
        ("remove", [id]) => schedules()?.run("DELETE FROM jobs WHERE id=?", &[id])?,
        ("result", [id]) => {
            let rows = schedule_reader()?
                .context("unknown job")?
                .rows("SELECT COALESCE(result,'{}') FROM jobs WHERE id=?", &[id])?;
            print_schedule_row(rows.first().context("unknown job")?)?;
        }
        ("start" | "stop", []) => {
            // Reject incompatible schedules before handing control to Screen.
            schedule_reader()?;
            if op == "start" {
                spawn("schedule", &["schedule".into(), "run".into()])?;
            } else {
                run("stop", &["schedule".into()])?;
            }
        }
        ("run", []) => {
            let dir = project::dir()?;
            let open = |name: &str| {
                fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(dir.join(name))
            };
            // Only the runner owns this first lock. It distinguishes a second
            // invocation from a supervisor restarting after SIGKILL.
            let owner = open("scheduler.lock")?;
            owner.try_lock().context("runner already active")?;
            let lock = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(dir.join("runner.lock"))?;
            for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
                unsafe {
                    libc::signal(signal, shutdown as *const () as libc::sighandler_t);
                }
            }
            let mut warned = false;
            loop {
                match lock.try_lock() {
                    Ok(()) => break,
                    Err(fs::TryLockError::WouldBlock) => {
                        if !warned {
                            let mut bytes = [0; 4];
                            let owner = lock
                                .read_exact_at(&mut bytes, 0)
                                .ok()
                                .map(|()| format!(" (PID CLI {})", u32::from_ne_bytes(bytes)))
                                .unwrap_or_default();
                            eprintln!(
                                "Poprzednie zadanie harmonogramu nadal pracuje{owner}. Czekam na zakończenie."
                            );
                            warned = true;
                        }
                        if stopping() {
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            ensure!(SCHEDULER.set(lock).is_ok(), "runner already initialized");
            let mut recover = true;
            while !stopping() {
                match tick(&mut recover) {
                    Ok(true) => continue,
                    Err(e) if !e.is::<super::db::Busy>() => return Err(e),
                    _ => {}
                }
                for _ in 0..20 {
                    if stopping() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        ("--help" | "-h", _) => println!("{HELP}"),
        _ => bail!(HELP),
    }
    Ok(())
}

fn answered(result: &Value) -> bool {
    result["status"] == "done" && result["question"] != true
}

fn claim(db: &super::db::Db) -> Result<Option<(String, Value, Value)>> {
    let now = project::now().to_string();
    let query = "SELECT json_array(id,json(spec),json(result))
        FROM jobs WHERE due<=? ORDER BY due LIMIT 1";
    let Some(row) = db.rows(query, &[&now])?.pop() else {
        return Ok(None);
    };
    let (id, spec, last): (String, Value, Value) = serde_json::from_str(&row)?;
    // Never nest attempts, even after a crash left a running record.
    let previous = if answered(&last) {
        last
    } else {
        last["previous"].clone()
    };
    let mut running = json!({"status":"running"});
    if previous.is_object() {
        running["previous"] = previous;
    }
    db.run(
        "UPDATE jobs SET due=?+period,result=? WHERE id=?",
        &[&now, &running.to_string(), &id],
    )?;
    Ok(Some((id, spec, running)))
}

fn tick(recover: &mut bool) -> Result<bool> {
    let db = schedules()?;
    let claimed = db.transaction(|| {
        // Only the holder of runner.lock can claim jobs. Any running
        // record predating this runner lost its owner before saving.
        if *recover {
            db.run(
                "UPDATE jobs SET result=json_set(result,'$.status','interrupted')
                 WHERE json_extract(result,'$.status')='running'",
                &[],
            )?;
        }
        claim(&db)
    })?;
    *recover = false;
    let Some((id, spec, mut running)) = claimed else {
        return Ok(false);
    };
    let mut result = execute(&spec).unwrap_or_else(|e| {
        let reason = match e.downcast_ref::<std::io::Error>().map(|io| io.kind()) {
            Some(std::io::ErrorKind::NotFound) => "missing_cli",
            Some(std::io::ErrorKind::PermissionDenied) => "denied",
            _ => "launch",
        };
        json!({"status":"failed","reason":reason,"error":format!("{e:#}")})
    });
    if result["status"] == "failed" {
        let raw = result["error"]
            .as_str()
            .or_else(|| result["result"].as_str())
            .unwrap_or_default();
        let clean = monitor::trace::clean(raw.trim());
        result["error"] = json!(clean);
        if result["result"].is_string() {
            result["result"] = result["error"].clone();
        }
    }
    if !answered(&result) && running["previous"].is_object() {
        result["previous"] = running["previous"].take();
    }
    persist(&db, &id, &result, |name, text| {
        send_notification(name, text);
    })?;
    Ok(true)
}

fn persist(
    db: &super::db::Db,
    id: &str,
    result: &Value,
    notify: impl FnOnce(&str, &str),
) -> Result<()> {
    let payload = result.to_string();
    let mut shutdown_started = None;
    let now = project::now().to_string();
    loop {
        let saved = db.transaction(|| {
            db.run(
                "UPDATE jobs SET result=?,due=?+period WHERE id=?",
                &[&payload, &now, id],
            )?;
            Ok(db
                .rows("SELECT changes()", &[])?
                .first()
                .is_some_and(|n| n == "1"))
        });
        match saved {
            Ok(changed) => {
                if changed {
                    notify(&format!("cron-{id}"), schedule_text(result));
                }
                break;
            }
            Err(e) if e.is::<super::db::Busy>() => {
                if stopping()
                    && shutdown_started.get_or_insert_with(Instant::now).elapsed()
                        >= Duration::from_secs(5)
                {
                    // Busy itself is retryable by the outer loop, but a lost
                    // result must propagate as a terminal error.
                    bail!("Nie zapisano wyniku zadania {id} przed zamknięciem: {e}");
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn failure_reason(info: &Value, cli: &str, registry: &config::Registry) -> &'static str {
    let code = info["code"].as_str();
    if code == Some("missing_cli") {
        return "missing_cli";
    }
    if info["limit"] == true {
        return "limit";
    }
    if code == Some("permission_denied") {
        return "denied";
    }
    if code == Some("exit_nonzero") || info["exit_code"].as_i64().is_some_and(|n| n != 0) {
        return "exit";
    }
    // Job::start can report a generic launch_failed (formerly just error).
    // Only then inspect the built-in program on PATH, without parsing prose.
    if code == Some("launch_failed") || (code.is_none() && info["error"].is_string()) {
        if config::installed(cli, registry) {
            return "launch";
        }
        if std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .any(|dir| dir.join(cli).exists())
        {
            return "denied";
        }
        return "missing_cli";
    }
    "other"
}

fn execute(spec: &Value) -> Result<Value> {
    let mut team = Team::new("Harmonogram")?;
    team.coordinator = "schedule".into();
    let p: Task = serde_json::from_value(spec.clone())?;
    ensure!(
        matches!(p.backend.as_str(), "codex" | "pi" | "agy" | "claude")
            && !p.writable()
            && p.task.is_some()
            && !p.delegate
            && p.peers.is_empty()
            && session::valid_id(&p.name),
        "invalid job"
    );
    // The lock, never the diagnostic PID, decides whether work may start.
    let lease = SCHEDULER.get();
    if let Some(lock) = lease {
        lock.set_len(0)?;
    }
    if stopping() {
        return Ok(json!({"status":"interrupted","team":team.id}));
    }
    team.spawn(vec![p])?;
    if let Some(lock) = lease
        && let Some(worker) = &team.jobs[0].running
    {
        let _ = lock.write_all_at(&worker.child.id().to_ne_bytes(), 0);
    }

    let mut shutdown_started = None;
    loop {
        team.poll()?;
        let j = &team.jobs[0];
        let Some(worker) = &j.running else {
            let mut outcome = j.with_selection(json!({"status":j.info["status"],"question":j.asked(),"result":j.result,"team":team.id,"at_ms":project::now()}));
            if outcome["status"] == "failed" {
                outcome["reason"] =
                    json!(failure_reason(&j.info, &j.profile.backend, &team.registry));
            }
            return Ok(outcome);
        };
        // A final event can precede process exit. Also, SIGTERM can
        // arrive during poll, after try_wait has already reported running.
        // Keep polling briefly so we still validate the actual exit status.
        if stopping() {
            let elapsed = shutdown_started.get_or_insert_with(Instant::now).elapsed();
            let stream = &worker.stream;
            // Allow extra time for a reported outcome. A blocked CLI with
            // no answer should leave time for the shutdown notification.
            let grace =
                if stream.completed || !stream.answer.trim().is_empty() || !stream.error.is_empty()
                {
                    Duration::from_secs(2)
                } else {
                    Duration::from_millis(500)
                };
            if elapsed >= grace {
                return Ok(json!({"status":"interrupted","team":team.id}));
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn stop_is_not_a_failure() {
    assert_eq!(notification_text("turn_finished", "stopped"), "zatrzymano");
}

#[test]
fn scheduled_outcomes_are_distinct() {
    for (result, expected) in [
        (
            json!({"status":"failed","error":"\nSECRET","reason":"missing_cli"}),
            "błąd: brak programu",
        ),
        (
            json!({"status":"failed","error":"SECRET","reason":"limit"}),
            "błąd: przekroczono limit",
        ),
        (
            json!({"status":"failed","error":"SECRET","reason":"denied"}),
            "błąd: odmowa dostępu",
        ),
        (json!({"status":"done"}), "wynik gotowy"),
        (json!({"status":"done","question":true}), "ma pytanie"),
        (json!({"status":"interrupted"}), "zatrzymano"),
        (json!({"status":"failed","error":"missing CLI"}), "błąd"),
    ] {
        assert_eq!(schedule_text(&result), expected);
    }
}

#[test]
fn notify_once_after_commit_and_skip_removed_jobs() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("jobs.sqlite");
    let db = super::db::Db::open(&path, 300)?;
    db.run(
        "CREATE TABLE jobs(id TEXT PRIMARY KEY,period INTEGER,due INTEGER,result TEXT)",
        &[],
    )?;
    db.run("INSERT INTO jobs VALUES('a',1000,0,NULL)", &[])?;
    let mut calls = Vec::new();
    for result in [
        json!({"status":"failed","reason":"exit","error":"\ntoken=SECRET","result":"SECRET"}),
        json!({"status":"interrupted"}),
    ] {
        persist(&db, "a", &result, |name, text| {
            let reader = super::db::Db::read_only(&path, 300).unwrap();
            assert_eq!(
                reader.rows("SELECT result FROM jobs", &[]).unwrap(),
                [result.to_string()]
            );
            let cmd = notification_command(&format!("{name} · {text}"));
            assert!(!format!("{cmd:?}").contains("SECRET"));
            calls.push(text.to_owned());
        })?;
    }
    persist(&db, "removed", &json!({"status":"done"}), |_, _| {
        panic!("removed job")
    })?;
    assert_eq!(calls, ["błąd: niezerowy kod wyjścia", "zatrzymano"]);
    Ok(())
}

#[test]
fn notification_argv_is_single_line_without_direction_overrides() {
    let c = notification_command(&clean_notification(
        "a\u{061c}b\u{200f}c\n\u{202e}d\u{2066}e\u{2069}f\x1b\0",
    ));
    assert_eq!(c.get_args().last().unwrap(), "abcdef");
}

#[cfg(test)]
mod notification_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn innermost_terminal_selects_the_notification_channel() {
        use Channel::*;
        let herdr = Herdr("w1:p2".into());
        let tmux = Tmux("%8".into(), "ghostty".into());
        for (program, flags, parents, expected) in [
            ("rex", "R", "", Osc("rex".into())),
            ("ghostty", "R", "", Osc("ghostty".into())),
            ("WezTerm", "", "", Osc("wezterm".into())),
            ("iTerm.app", "", "", Osc("iterm.app".into())),
            ("", "K", "", Osc("kitty".into())),
            ("Apple_Terminal", "R", "", Desktop),
            ("unknown", "", "", Desktop),
            ("ghostty", "H", "herdr ghostty", herdr.clone()),
            ("rex", "HR", "herdr", herdr.clone()),
            ("ghostty", "T", "tmux ghostty", tmux.clone()),
            ("ghostty", "HT", "herdr tmux", herdr),
            ("ghostty", "HT", "tmux herdr", tmux),
            ("rex", "TZR", "zellij tmux", Zellij),
            ("rex", "SR", "SCREEN", Screen),
            ("rex", "HTZRS", "ghostty", Osc("ghostty".into())),
            ("ghostty", "HT", "", Desktop),
            ("ghostty", "H", "Terminal", Desktop),
        ] {
            let chain = parents
                .split_whitespace()
                .map(|n| (7, n.to_owned()))
                .collect::<Vec<_>>();
            let channel = detect(&chain, |k| {
                match k {
                    "TERM_PROGRAM" => program,
                    "REX_BLOCK" if flags.contains('R') => "old",
                    "KITTY_WINDOW_ID" if flags.contains('K') => "7",
                    "TERM" if flags.contains('K') => "xterm-kitty",
                    "STY" if flags.contains('S') => "456.screen",
                    "ZELLIJ" if flags.contains('Z') => "0",
                    "TMUX" if flags.contains('T') => "/socket,1,1",
                    "TMUX_PANE" if flags.contains('T') => "%8",
                    "HERDR_ENV" if flags.contains('H') => "1",
                    "HERDR_PANE_ID" if flags.contains('H') => "w1:p2",
                    "HERDR_SOCKET_PATH" if flags.contains('H') => "/socket",
                    _ => "",
                }
                .to_owned()
            });
            assert_eq!(channel, expected, "{program} {flags} {parents}");
        }
    }

    #[test]
    fn multiplexers_respect_capabilities_and_pane_ownership() -> Result<()> {
        use Delivery::*;
        let chain = [
            (42, "claude".into()),
            (43, "zsh".into()),
            (44, "herdr".into()),
            (45, "zsh".into()),
        ];
        for (owner, expected) in [(43, Herdr), (45, Desktop), (999, Desktop)] {
            let channel = Channel::Herdr("w1:p2".into());
            let actual = resolve(&channel, "x", &chain, |cmd, args| {
                assert_eq!(cmd, "herdr");
                if args == ["--help"] {
                    return Ok(b"herdr notification".to_vec());
                }
                assert_eq!(args, ["pane", "process-info", "--pane", "w1:p2"]);
                Ok(serde_json::to_vec(
                    &json!({"result":{"process_info":{"shell_pid":owner,"pane_id":"w1:p2"}}}),
                )?)
            })?;
            assert_eq!(actual, expected);
        }
        for (reason, retry) in [
            ("busy", true),
            ("rate_limited", true),
            ("no_foreground_client", true),
            ("disabled", false),
        ] {
            let reply =
                json!({"result":{"type":"notification_show","shown":false,"reason":reason}});
            assert_eq!(herdr_busy(reply.to_string().as_bytes()), retry);
        }
        assert!(!herdr_busy(
            br#"{"result":{"shown":true,"reason":"shown"}}"#
        ));
        let tmux = Channel::Tmux("%8".into(), "tmux".into());
        let wrapped = Tty("\x1bPtmux;\x1b\x1b]777;notify;Parley;x\x07\x1b\\".into());
        for (info, option, expected) in [
            ("43||xterm-ghostty", "on", wrapped.clone()),
            ("43|rex|xterm-256color", "all", wrapped),
            ("43||xterm-ghostty", "off", Desktop),
            ("43||xterm-ghostty", "", Desktop),
            ("43||xterm-256color", "on", Desktop),
            ("999|rex|xterm-256color", "all", Desktop),
        ] {
            let actual = resolve(&tmux, "x", &chain, |cmd, args| {
                assert_eq!(cmd, "tmux");
                assert_eq!(args[2..4], ["-t", "%8"]);
                Ok(match args[0] {
                    "display-message" => info,
                    "show-options" => {
                        assert_eq!(args[4], "allow-passthrough");
                        option
                    }
                    _ => panic!("unexpected command"),
                }
                .as_bytes()
                .to_vec())
            })?;
            assert_eq!(actual, expected, "{info} {option}");
        }
        for (version, expected) in [
            ("0.43.1", Desktop),
            ("0.44.1", Tty(osc("kitty", "x").unwrap())),
            ("0.45.0", Tty(osc777("x"))),
        ] {
            let actual = resolve(&Channel::Zellij, "x", &chain, |cmd, args| {
                assert_eq!((cmd, args), ("zellij", ["--version"].as_slice()));
                Ok(format!("zellij {version}").into_bytes())
            })?;
            assert_eq!(actual, expected);
        }
        let chain = [(42, "claude".into()), (5119, "SCREEN".into())];
        let message = Tty("\x1b^Parley · x\x1b\\".into());
        for (state, expected) in [
            ("5119.parley\t(Attached)", message.clone()),
            (
                "5119.parley\t(12/28/2026 10:00:00 AM)\t(Attached)",
                message.clone(),
            ),
            ("5119.parley\t(Multi, attached)", message),
            ("5119.parley\t(Detached)", Desktop),
            ("5119.parley\t(Multi, detached)", Desktop),
            ("5119.parley\t(Dead ???)", Desktop),
            ("77.other\t(Attached)", Desktop),
            ("5119.parley\t(Detached)\n\t77.other\t(Attached)", Desktop),
            ("No Sockets found", Desktop),
        ] {
            let actual = resolve(&Channel::Screen, "x", &chain, |cmd, args| {
                assert_eq!((cmd, args), ("screen", ["-ls"].as_slice()));
                Ok(format!("There is a screen on:\n\t{state}\n").into_bytes())
            })?;
            assert_eq!(actual, expected, "{state}");
        }
        let failed = resolve(&Channel::Screen, "x", &chain, |_, _| bail!("timeout"))?;
        assert_eq!(failed, Desktop);
        Ok(())
    }

    #[test]
    fn tmux_passes_sequences_only_from_a_visible_pane() -> Result<()> {
        let chain = [(43, "zsh".into()), (44, "tmux".into())];
        let tmux = Channel::Tmux("%8".into(), "tmux".into());
        let sequence = Delivery::Tty("\x1bPtmux;\x1b\x1b]777;notify;Parley;x\x07\x1b\\".into());
        for (option, view, visible) in [
            ("on", "1|0|0", true),
            ("on", "2|1|1", true),
            ("on", "1|1|0", false),
            ("on", "0|0|1", false),
            ("on", "", false),
            ("all", "0|0|0", true),
        ] {
            let actual = resolve(&tmux, "x", &chain, |_, args| {
                Ok(match args {
                    ["show-options", ..] => option,
                    [.., format] if format.contains("window_active_clients") => view,
                    _ => "43||xterm-ghostty",
                }
                .as_bytes()
                .to_vec())
            })?;
            let expected = if visible {
                sequence.clone()
            } else {
                Delivery::Desktop
            };
            assert_eq!(actual, expected, "{option} {view}");
        }
        Ok(())
    }

    #[test]
    fn stale_multiplexer_variables_give_way_to_the_real_terminal() {
        let env = |term: &'static str| {
            move |k: &str| {
                match k {
                    "TERM_PROGRAM" => "ghostty",
                    "TERM" => term,
                    "STY" => "456.old",
                    _ => "",
                }
                .to_owned()
            }
        };
        let ghostty = Channel::Osc("ghostty".into());
        assert_eq!(detect(&[], env("xterm-ghostty")), ghostty);
        assert_eq!(detect(&[], env("screen.xterm-256color")), Channel::Screen);
        // Incomplete or competing leftovers prove nothing. Complete ones of
        // tmux are only a candidate, which tmux has to confirm.
        let tmux = Channel::Tmux("%8".into(), "ghostty".into());
        let pane = "TMUX=/socket,1,1 TMUX_PANE=%8 ";
        for (vars, term, expected) in [
            ("TMUX=/socket,1,1", "xterm-ghostty", &ghostty),
            ("TMUX=/socket,1,1 TMUX_PANE=8", "xterm-ghostty", &ghostty),
            ("TMUX_PANE=%8", "xterm-ghostty", &ghostty),
            ("HERDR_ENV=1", "xterm-ghostty", &ghostty),
            ("HERDR_ENV=1 HERDR_PANE_ID=w1:p2", "xterm-ghostty", &ghostty),
            ("HERDR_ENV=1 TMUX=/socket,1,1", "xterm-ghostty", &ghostty),
            ("STY=456.old TMUX=/socket,1,1", "xterm-ghostty", &ghostty),
            (&format!("{pane}STY=456.old"), "xterm-ghostty", &tmux),
            (&format!("{pane}STY=456.old"), "screen-256color", &tmux),
            (&format!("{pane}HERDR_ENV=1"), "tmux-256color", &tmux),
            // Some multiplexer is really there and would swallow a sequence.
            ("TMUX=/socket,1,1", "tmux-256color", &Channel::Desktop),
            ("", "screen", &Channel::Desktop),
            (&format!("{pane}ZELLIJ=0"), "xterm", &Channel::Desktop),
        ] {
            let actual = detect(&[], |k| match k {
                "TERM_PROGRAM" => "ghostty".into(),
                "TERM" => term.into(),
                _ => vars
                    .split_whitespace()
                    .find_map(|v| v.split_once('=').filter(|(name, _)| *name == k))
                    .map_or(String::new(), |(_, value)| value.into()),
            });
            assert_eq!(&actual, expected, "{vars} {term}");
        }

        // Our process tree ends at the login process of the new terminal.
        let chain = [(42, "claude".into()), (43, "zsh".into())];
        let osc = Delivery::Tty(osc777("x"));
        let tmux = Channel::Tmux("%8".into(), "ghostty".into());
        let herdr = Channel::Herdr("w1:p2".into());
        let missing = || std::io::Error::from(std::io::ErrorKind::NotFound).into();
        type Probe<'a> = &'a dyn Fn(&[&str]) -> Result<Vec<u8>>;
        let foreign: Probe = &|args| {
            Ok(match args {
                ["--help"] => b"herdr notification".to_vec(),
                ["pane", ..] => b"{}".to_vec(),
                _ => b"999||xterm-ghostty".to_vec(),
            })
        };
        let gone: Probe = &|_| bail!("no server running");
        let absent: Probe = &|_| Err(missing());
        for channel in [&tmux, &herdr] {
            for probe in [foreign, gone, absent] {
                for (terminal, expected) in [
                    (ghostty.clone(), osc.clone()),
                    (Channel::Desktop, Delivery::Desktop),
                ] {
                    let mut sent = vec![];
                    deliver_with(
                        channel,
                        "x",
                        &chain,
                        |_, args| probe(args),
                        terminal,
                        |d| {
                            sent.push(d);
                            true
                        },
                    );
                    assert_eq!(sent, [expected]);
                }
            }
        }
        // A server in our own process tree is never disproved by an error.
        let chain = [(42, "claude".into()), (44, "tmux".into())];
        deliver_with(
            &tmux,
            "x",
            &chain,
            |_, args| gone(args),
            ghostty,
            |d| panic!("{d:?}"),
        );
    }

    // openpty has no CLOEXEC. A child of a parallel test would keep the other
    // PTY open, and macOS waits for its output before the process can end.
    static PTY: Mutex<()> = Mutex::new(());

    // A session in Screen, without any real terminal or multiplexer.
    fn in_screen(mode: &str, state: &str) -> (String, String) {
        use std::io::Read;
        use std::os::fd::FromRawFd;
        let _pty = PTY.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in [
            ("osascript", "echo \"$*\" >> desktop".to_owned()),
            ("notify-send", "echo \"$*\" >> desktop".to_owned()),
            (
                "screen",
                format!("printf '\\t456.parley\\t({state})\\n'; exit 1"),
            ),
        ] {
            let path = dir.path().join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (mut master, mut slave) = (-1, -1);
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "team::background::notification_tests::a_detached_screen_never_hides_a_notification",
        ])
        .current_dir(dir.path())
        .env_clear()
        .env("HOME", dir.path())
        .env("PATH", dir.path())
        .env("TERM", "screen")
        .env("TERM_PROGRAM", "ghostty")
        .env("STY", "456.parley")
        .env("TEST_PARLEY_NOTIFIER", mode);
        if mode == "schedule" {
            cmd.env("PARLEY_SCREEN", "schedule");
        }
        let (mut output, slave) = unsafe {
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                0
            );
            cmd.pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
            assert_ne!(libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK), -1);
            (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave))
        };
        let mut process = cmd
            .stdin(slave)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (mut tty, start) = (vec![], Instant::now());
        loop {
            let exited = process.try_wait().unwrap().is_some();
            let mut chunk = [0; 4096];
            while let Ok(n @ 1..) = output.read(&mut chunk) {
                tty.extend_from_slice(&chunk[..n]);
            }
            if exited {
                break;
            }
            if start.elapsed() > Duration::from_secs(10) {
                let _ = process.kill();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = process.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        (
            String::from_utf8(tty).unwrap(),
            fs::read_to_string(dir.path().join("desktop")).unwrap_or_default(),
        )
    }

    #[test]
    fn a_detached_screen_never_hides_a_notification() {
        match std::env::var("TEST_PARLEY_NOTIFIER").as_deref() {
            Ok("schedule") => {
                project::write("notify", &json!(true)).unwrap();
                SCHEDULER.set(fs::File::create("lease").unwrap()).unwrap();
                assert!(send_notification("cron", "ma pytanie"));
                return;
            }
            Ok("session") => {
                assert!(attention("test", None, "question"));
                return;
            }
            _ => {}
        }
        // The runner never has a viewer, even while someone looks at its log.
        for state in ["Detached", "Attached"] {
            let (tty, desktop) = in_screen("schedule", state);
            assert!(tty.is_empty(), "{tty:?}");
            assert_eq!(desktop.lines().count(), 1, "{desktop}");
            assert!(desktop.contains("cron · ma pytanie"), "{desktop}");
        }
        let (tty, desktop) = in_screen("session", "Detached");
        assert!(tty.is_empty(), "{tty:?}");
        assert_eq!(desktop.lines().count(), 1, "{desktop}");
        assert!(desktop.contains("test · pytanie"), "{desktop}");
        let (tty, desktop) = in_screen("session", "Attached");
        assert!(tty.contains("\x1b^Parley · test · pytanie"), "{tty:?}");
        assert!(desktop.is_empty(), "{desktop}");
    }

    #[test]
    fn terminal_notification_targets_only_the_session_tty() {
        let tty = tempfile::NamedTempFile::new().unwrap();
        let body = "100% $(echo test) ' ż";
        for (program, prefix) in [
            ("rex", "777;notify;Parley;"),
            ("ghostty", "777;notify;Parley;"),
            ("WezTerm", "777;notify;Parley;"),
            ("iTerm.app", "9;Parley · "),
        ] {
            let sequence = osc(program, body).unwrap();
            assert_eq!(
                write_terminal(tty.path(), sequence.as_bytes()).unwrap(),
                sequence.len()
            );
            assert_eq!(
                fs::read_to_string(tty.path()).unwrap(),
                format!("\x1b]{prefix}{body}\x07")
            );
            tty.as_file().set_len(0).unwrap();
        }
        let kitty = osc("kitty", body).unwrap();
        assert_eq!(
            write_terminal(tty.path(), kitty.as_bytes()).unwrap(),
            kitty.len()
        );
        assert_eq!(
            fs::read_to_string(tty.path()).unwrap(),
            format!("\x1b]99;i=parley:d=0;Parley\x1b\\\x1b]99;i=parley:p=body;{body}\x1b\\")
        );
        let fifo = tty.path().with_extension("fifo");
        assert!(
            Command::new("/usr/bin/mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let start = Instant::now();
        assert_eq!(
            write_terminal(&fifo, body.as_bytes())
                .unwrap_err()
                .raw_os_error(),
            Some(libc::ENXIO)
        );
        assert!(start.elapsed() < Duration::from_millis(500));
        fs::remove_file(fifo).unwrap();
        assert!(write_terminal(&tty.path().join("missing"), body.as_bytes()).is_err());
        assert!(osc("unknown", body).is_none());
    }

    #[test]
    fn terminal_retry_resumes_short_writes_and_stops_on_hangup() {
        use std::io::ErrorKind;
        let frame = osc("rex", "żółć").unwrap();
        let mut written = Vec::new();
        let mut calls = 0;
        write_with_retry(frame.as_bytes(), |bytes| {
            calls += 1;
            match calls {
                1 => {
                    let n = frame.find('ż').unwrap() + 1;
                    written.extend_from_slice(&bytes[..n]);
                    Ok(n)
                }
                2 => Err(ErrorKind::WouldBlock.into()),
                3 => Err(std::io::Error::from_raw_os_error(libc::EBUSY)),
                _ => {
                    written.extend_from_slice(bytes);
                    Ok(bytes.len())
                }
            }
        })
        .unwrap();
        assert_eq!(written, frame.as_bytes());
        assert_eq!(calls, 4);
        // Progress, even one byte at a time, must not truncate an OSC.
        written.clear();
        write_with_retry(frame.repeat(2).as_bytes(), |bytes| {
            written.push(bytes[0]);
            Ok(1)
        })
        .unwrap();
        assert_eq!(written, frame.repeat(2).as_bytes());
        for (error, expected) in [
            (
                libc::ENXIO,
                std::io::Error::from_raw_os_error(libc::ENXIO).kind(),
            ),
            (libc::EAGAIN, ErrorKind::TimedOut),
        ] {
            let mut attempts = 0;
            let result = write_with_retry(b"x", |_| {
                attempts += 1;
                Err(std::io::Error::from_raw_os_error(error))
            });
            assert_eq!(result.unwrap_err().kind(), expected);
            assert_eq!(attempts, if error == libc::ENXIO { 1 } else { 21 });
        }
    }

    #[test]
    fn only_the_receiving_session_writes_its_terminal() -> Result<()> {
        use std::io::Read;
        use std::os::fd::FromRawFd;

        let child = |home: &std::path::Path, role: &str| {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "team::background::notification_tests::only_the_receiving_session_writes_its_terminal",
            ])
            .current_dir(home)
            .env_clear()
            .env("HOME", home)
            .env("PATH", home)
            .env("PARLEY_RUN", role)
            .env("TEST_PARLEY_NOTIFIER", "terminal");
            cmd
        };
        if std::env::var("TEST_PARLEY_NOTIFIER").as_deref() == Ok("terminal") {
            let role = std::env::var("PARLEY_RUN")?;
            let mut team = Team::new("test")?;
            team.id = role.clone();
            team.publish();
            if role == "sender" {
                project::send("sender", "recipient", "PRIVATE_TEXT")?;
                project::send("sender", "recipient", "SECOND")?;
                // This process has no controlling terminal. A failed OSC must
                // be final, even without REX_BLOCK and with alerts enabled.
                assert!(attention("test", None, "done"));
                assert!(attention("test", None, "question"));
                return Ok(());
            }
            project::write("notify", &json!(true))?;
            let mut sender = child(&std::env::current_dir()?, "sender");
            sender.env("TERM_PROGRAM", "rex");
            unsafe {
                sender.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let out = sender.output()?;
            assert!(out.status.success(), "{out:?}");
            // Saturate this artificial PTY before delivery. The parent starts
            // draining it only after both notifications have been queued.
            use std::io::Write;
            let mut tty = fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
                .open("/dev/tty")?;
            let mut filled = 0;
            loop {
                match tty.write(&[b'x'; 1024]) {
                    Ok(n) if n > 0 => filled += n,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    other => panic!("unexpected PTY write: {other:?}"),
                }
                assert!(filled < 1024 * 1024);
            }
            assert!(filled > 0);
            let start = Instant::now();
            assert!(attention("test", None, "question"));
            assert!(attention("test", None, "finished"));
            assert!(start.elapsed() < Duration::from_millis(500));
            fs::write("queued", filled.to_string())?;
            assert_eq!(project::inbox_count(&role)?, 2);
            while !std::path::Path::new("drain").exists() {
                assert!(start.elapsed() < Duration::from_secs(6));
                std::thread::sleep(Duration::from_millis(10));
            }
            return Ok(());
        }
        let _pty = PTY.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir()?;
        for binary in ["osascript", "notify-send"] {
            let path = dir.path().join(binary);
            fs::write(&path, "#!/bin/sh\n: > desktop\n")?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        let (mut master, mut slave) = (-1, -1);
        let mut cmd = child(dir.path(), "recipient");
        cmd.env("REX_BLOCK", "fixture");
        let (mut output, slave) = unsafe {
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                0
            );
            cmd.pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
            assert_ne!(libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK), -1);
            (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave))
        };
        let mut process = cmd
            .stdin(slave)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut buf = Vec::new();
        let start = Instant::now();
        while !dir.path().join("queued").exists() && start.elapsed() < Duration::from_secs(3) {
            if process.try_wait()?.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(2200));
        fs::write(dir.path().join("drain"), "")?;
        // Drain the PTY while the child is alive: macOS waits for its last
        // write before completing exit.
        loop {
            let exited = process.try_wait()?.is_some();
            let mut chunk = [0; 8192];
            while let Ok(n @ 1..) = output.read(&mut chunk) {
                buf.extend_from_slice(&chunk[..n]);
            }
            if exited {
                break;
            }
            if start.elapsed() > Duration::from_secs(5) {
                drop(output);
                let _ = process.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = process.wait_with_output()?;
        assert!(out.status.success(), "{out:?}");
        let filled: usize = fs::read_to_string(dir.path().join("queued"))?.parse()?;
        assert!(buf[..filled].iter().all(|&b| b == b'x'));
        assert_eq!(
            &buf[filled..],
            concat!(
                "\x1b]777;notify;Parley;test · pytanie, wróć do sesji\x07",
                "\x1b]777;notify;Parley;test · praca zespołu zakończona, wróć do sesji\x07"
            )
            .as_bytes()
        );
        assert!(!dir.path().join("desktop").exists());
        Ok(())
    }

    #[test]
    fn notifier_process() {
        let Ok(mode) = std::env::var("TEST_PARLEY_NOTIFIER") else {
            return;
        };
        if matches!(mode.as_str(), "sync" | "claimed") {
            project::write("notify", &json!(true)).unwrap();
            let spec = json!({"name":"cron-job","backend":"codex","model":"test","effort":"high","task":"check"});
            if mode == "claimed" {
                let db = schedules().unwrap();
                db.run(
                    "INSERT INTO jobs(id,period,due,spec) VALUES('job',3600000,0,?)",
                    &[&spec.to_string()],
                )
                .unwrap();
                let (_, spec, _) = db.transaction(|| claim(&db)).unwrap().unwrap();
                shutdown(libc::SIGTERM);
                let result = execute(&spec).unwrap();
                assert_eq!(result["status"], "interrupted", "{result}");
                return;
            }
            schedules()
                .unwrap()
                .run(
                    "INSERT INTO jobs(id,period,due,spec) VALUES('job',3600000,0,?)",
                    &[&spec.to_string()],
                )
                .unwrap();
            // Make the actual runner lock visible to the fake notification
            // command even though it runs in the project working directory.
            let lock = project::dir().unwrap().join("runner.lock");
            fs::File::create(&lock).unwrap();
            fs::hard_link(lock, "lease").unwrap();
            schedule(&["run".into()]).unwrap();
        } else {
            if mode == "pair" {
                project::write("notify", &json!(true)).unwrap();
                SCHEDULER.set(fs::File::create("lease").unwrap()).unwrap();
                assert!(send_notification("first", "first"));
                assert!(send_notification("second", "second"));
                return;
            }
            // With no setting, attention is enabled but ordinary notices are off.
            assert!(!send_notification("quiet", "ignored"));
            assert!(attention("project", Some("agent"), "question"));
            project::write("notify", &json!(true)).unwrap();
            assert!(!notify("turn_finished", "second", "done"));
            assert!(!attention("project", Some("second"), "limit"));
            // Exit as soon as both processes are recorded, while the
            // notification is still hanging. The parent checks both PIDs.
            let start = Instant::now();
            while !std::path::Path::new("pids").exists() {
                assert!(
                    start.elapsed() < Duration::from_secs(2),
                    "notifier failed to start"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[test]
    fn stop_after_claim_skips_worker_launch() {
        let tmp = tempfile::tempdir().unwrap();
        let cli = tmp.path().join("codex");
        fs::write(
            &cli,
            "#!/bin/sh\ntest \"$1\" = app-server || : > started\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(cli, fs::Permissions::from_mode(0o700)).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "team::background::notification_tests::notifier_process",
            ])
            .current_dir(tmp.path())
            .env_clear()
            .env("HOME", tmp.path())
            .env("PATH", tmp.path())
            .env("TEST_PARLEY_NOTIFIER", "claimed")
            .output()
            .unwrap();
        assert!(
            !tmp.path().join("started").exists(),
            "CLI launched after stop"
        );
        assert!(child.status.success(), "{child:?}");
    }

    fn check(mode: &str) {
        // Shutdown gives the notifier 200 ms. On a loaded computer the script
        // can start and still be killed before it records its processes, which
        // leaves nothing to check. Only that case is worth another attempt.
        for last in [false, false, false, false, true] {
            if attempt(mode, last) {
                return;
            }
        }
    }

    fn attempt(mode: &str, last: bool) -> bool {
        let tmp = tempfile::tempdir().unwrap();
        let name = if cfg!(target_os = "macos") {
            "osascript"
        } else {
            "notify-send"
        };
        let cli = tmp.path().join("codex");
        fs::write(
            &cli,
            r#"#!/bin/sh
test "$1" != app-server || exit 1
: > ready
exec /bin/sleep 60
"#,
        )
        .unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        let script = tmp.path().join(name);
        fs::write(
            &script,
            r#"#!/bin/sh
trap '' TERM
: > started
if test -f lease; then
    for fd in /dev/fd/*; do
        if test "$fd" -ef lease; then : > inherited; fi
    done
fi
for body in "$@"; do :; done
echo "$body" >> notices
if test "$TEST_PARLEY_NOTIFIER" = pair; then exec /bin/sleep 0.1; fi
/bin/sleep 300 &
echo "$$ $!" >> pids
wait
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "team::background::notification_tests::notifier_process",
            ])
            .current_dir(tmp.path())
            .env_clear()
            .env("TEST_PARLEY_NOTIFIER", mode)
            .env("HOME", tmp.path())
            .env("PATH", tmp.path())
            .arg("--nocapture")
            .spawn()
            .unwrap();
        // A slow CLI launch is not part of shutdown. Start the shutdown
        // budget only when the fixture is ready and we actually send TERM.
        let started = Instant::now();
        let mut launching = true;
        let mut deadline = started + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = process.try_wait().unwrap() {
                break Some(status);
            }
            let marker = if mode == "sync" { "ready" } else { "notices" };
            if launching && tmp.path().join(marker).exists() {
                if mode == "sync" {
                    unsafe {
                        libc::kill(process.id() as i32, libc::SIGTERM);
                    }
                }
                launching = false;
                deadline = Instant::now() + Duration::from_secs(4);
            } else if launching && mode == "sync" && tmp.path().join("notices").exists() {
                // A failed launch leaves the scheduler idle until the next period.
                break None;
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        let pids = fs::read_to_string(tmp.path().join("pids")).unwrap_or_default();
        let mut survivors = vec![];
        for line in pids.lines() {
            let ids: Vec<i32> = line
                .split_whitespace()
                .map(|s| s.parse().unwrap())
                .collect();
            assert_eq!(ids.len(), 2);
            // Give init a moment to reap the killed grandchild.
            for _ in 0..20 {
                if ids.iter().all(|&pid| unsafe { libc::kill(pid, 0) } != 0) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let live = ids
                .iter()
                .copied()
                .filter(|&pid| unsafe { libc::kill(pid, 0) } == 0);
            let before = survivors.len();
            survivors.extend(live);
            if survivors.len() > before {
                unsafe {
                    libc::kill(-ids[0], libc::SIGKILL);
                }
            }
        }
        let _ = process.kill();
        let _ = process.wait();
        assert!(
            status.is_some_and(|s| s.success()),
            "notifier test failed: mode={mode}, launching={launching}, status={status:?}, elapsed={:?}, notices={:?}",
            started.elapsed(),
            fs::read_to_string(tmp.path().join("notices"))
        );
        assert!(
            !tmp.path().join("inherited").exists(),
            "notifier inherited runner.lock"
        );
        if mode == "pair" {
            let notices = fs::read_to_string(tmp.path().join("notices")).unwrap();
            assert_eq!(notices.lines().count(), 2, "{notices}");
            assert!(notices.contains("first") && notices.contains("second"));
            return true;
        }
        if !last && pids.is_empty() && tmp.path().join("started").exists() {
            return false;
        }
        assert_eq!(pids.lines().count(), 1, "{pids}");
        assert!(survivors.is_empty(), "orphaned notifier: {survivors:?}");
        let notices = fs::read_to_string(tmp.path().join("notices")).unwrap();
        let expected = if mode == "sync" {
            "cron-job · zatrzymano"
        } else {
            "agent agent: pytanie"
        };
        assert!(notices.contains(expected), "{notices}");
        true
    }

    #[test]
    fn consecutive_schedule_notices_both_arrive() {
        check("pair");
    }

    #[test]
    fn hanging_notification_during_shutdown() {
        check("sync");
    }

    #[test]
    fn hanging_notifications_are_serialized_and_reaped_at_exit() {
        check("async");
    }
}

#[test]
fn earlier_tool_denial_does_not_hide_exit_failure() {
    assert_eq!(
        failure_reason(
            &json!({"code":"exit_nonzero","denied":true,"exit_code":2}),
            "codex",
            &config::Registry::new()
        ),
        "exit"
    );
}
