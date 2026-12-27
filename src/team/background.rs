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
                    None => "nie ustawiono (tylko pilne alarmy)",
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
pub(super) fn inherit_runner_lock(cmd: &mut Command) {
    if let Some(lock) = SCHEDULER.get() {
        super::service::inherit_lock(cmd, lock);
    }
}

pub fn notify(event: &str, name: &str, status: &str) -> bool {
    if SCHEDULER.get().is_some() && event != "message" {
        return false;
    }
    send_notification(name, notification_text(event, status), event != "message")
}

fn notification_text(event: &str, status: &str) -> &'static str {
    match (event, status) {
        ("agent_question", _) => "ma pytanie",
        ("launch_failed", _) => "nie udało się uruchomić",
        ("message", _) => "nowa wiadomość",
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
    let label = match kind {
        "reply" => "odpowiedź na zgłoszenie",
        "question" | "agent_question" => "pytanie",
        "limit" | "quota" => "limit",
        "denied" | "permission_denied" => "odmowa dostępu",
        "silent" | "silence" => "cisza",
        "loop" => "zapętlenie",
        "interrupted" => "przerwano",
        "unavailable" => "agent niedostępny",
        "done" | "ready" => "wynik gotowy",
        _ => "błąd",
    };
    let who = agent.map(|a| format!("agent {a}: ")).unwrap_or_default();
    display(&format!("{project} · {who}{label}, wróć do sesji"), false)
}

fn send_notification(name: &str, what: &str, local: bool) -> bool {
    if !matches!(notification_setting(), Ok(Some(true))) {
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
        if deliver(&body, stopping(), local) {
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
    deliver(body, wait, true)
}

fn deliver(body: &str, wait: bool, local: bool) -> bool {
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
        notification_command(body, local)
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

// OSC belongs to the controlling terminal, never to the MCP output pipe.
fn terminal_notification(
    program: &str,
    body: &str,
    tty: &std::path::Path,
    fallback: &Command,
) -> Option<Command> {
    let sequence = match program {
        "rex" | "ghostty" | "WezTerm" => "\x1b]777;notify;Parley;%s\x07",
        "iTerm.app" => "\x1b]9;Parley · %s\x07",
        "kitty" => "\x1b]99;i=parley:d=0;Parley\x1b\\\x1b]99;i=parley:p=body;%s\x1b\\",
        _ => return None,
    };
    let (prefix, suffix) = sequence.split_once("%s")?;
    // ChildGroup supervises both open and write, even on a stopped TTY.
    let mut cmd = Command::new("/bin/sh");
    cmd.args([
        "-c",
        r#"trap '' TTOU
/usr/bin/printf '%s' "$1" > "$2" &
writer=$!
for n in 1 2 3 4 5 6 7 8 9 10; do
    if ! kill -0 "$writer" 2>/dev/null; then
        if wait "$writer"; then exit 0; fi
        break
    fi
    /bin/sleep 0.05
done
# The group watchdog also reaps a blocked writer after fallback.
shift 2
exec "$@""#,
        "parley",
        &format!("{prefix}{body}{suffix}"),
    ])
    .arg(tty)
    .arg(fallback.get_program())
    .args(fallback.get_args())
    .stdout(Stdio::null());
    Some(cmd)
}

fn notification_command(body: &str, local: bool) -> Command {
    let mut body = monitor::trace::clean(body);
    body.retain(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'));
    #[cfg(target_os = "macos")]
    let mut c = {
        let program = "/usr/bin/osascript";
        #[cfg(test)]
        let program = if std::env::var_os("TEST_PARLEY_NOTIFIER").is_some() {
            "./osascript"
        } else {
            program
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
            &body,
        ]);
        c
    };
    #[cfg(not(target_os = "macos"))]
    let mut c = {
        let mut c = Command::new("notify-send");
        c.args(["--", "Parley", &body]);
        c
    };
    let program = std::env::var("TERM_PROGRAM").unwrap_or_default();
    let terminal = if std::env::var_os("KITTY_WINDOW_ID").is_some()
        && std::env::var("TERM").as_deref() == Ok("xterm-kitty")
    {
        "kitty"
    } else {
        &program
    };
    if local
        && SCHEDULER.get().is_none()
        && [
            "STY",
            "TMUX",
            "PARLEY_SCREEN",
            "HERDR_ENV",
            "HERDR_PANE_ID",
            "ZELLIJ",
            "ZELLIJ_SESSION_NAME",
        ]
        .iter()
        .all(|key| std::env::var_os(key).is_none())
        && (terminal != "rex" || std::env::var_os("REX_BLOCK").is_some())
        && let Some(cmd) =
            terminal_notification(terminal, &body, std::path::Path::new("/dev/tty"), &c)
    {
        return cmd;
    }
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
        send_notification(name, text, false);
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
            let cmd = notification_command(&format!("{name} · {text}"), false);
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
    let c = notification_command(
        "a\u{061c}b\u{200f}c\n\u{202e}d\u{2066}e\u{2069}f\x1b\0",
        true,
    );
    assert_eq!(c.get_args().last().unwrap(), "abcdef");
}

#[cfg(test)]
mod notification_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn terminal_notification_targets_only_the_session_tty() {
        let tty = tempfile::NamedTempFile::new().unwrap();
        let body = "100% $(echo test) ' ż";
        for (program, prefix) in [("rex", "777;notify;Parley;"), ("iTerm.app", "9;Parley · ")] {
            let mut cmd =
                terminal_notification(program, body, tty.path(), &Command::new("/usr/bin/false"))
                    .unwrap();
            assert!(cmd.status().unwrap().success());
            assert_eq!(
                fs::read_to_string(tty.path()).unwrap(),
                format!("\x1b]{prefix}{body}\x07")
            );
            tty.as_file().set_len(0).unwrap();
        }
        let mut kitty =
            terminal_notification("kitty", body, tty.path(), &Command::new("/usr/bin/false"))
                .unwrap();
        assert!(kitty.status().unwrap().success());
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
        let mut blocked =
            terminal_notification("rex", body, &fifo, &Command::new("/usr/bin/true")).unwrap();
        let child = super::super::quota::ChildGroup::spawn(&mut blocked).unwrap();
        let start = Instant::now();
        while child.exited().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::remove_file(fifo).unwrap();
        let mut fallback = Command::new("/usr/bin/printf");
        fallback.args(["%s", body]);
        let mut cmd =
            terminal_notification("rex", body, &tty.path().join("missing"), &fallback).unwrap();
        assert_eq!(
            cmd.stdout(Stdio::piped()).output().unwrap().stdout,
            body.as_bytes()
        );
        assert!(
            terminal_notification("unknown", body, tty.path(), &Command::new("/usr/bin/false"))
                .is_none()
        );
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
                assert!(send_notification("first", "first", true));
                assert!(send_notification("second", "second", true));
                return;
            }
            // With no setting, attention is enabled but ordinary notices are off.
            assert!(!send_notification("quiet", "ignored", true));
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
            return;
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
