//! GNU Screen supplies an optional, reconnectable PTY. The regular foreground
//! launcher, CLI and MCP lifecycle remain unchanged.
use super::{Task, Team, config, launcher, monitor, project, session};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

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
                "off" => {
                    if project::flag("notify") {
                        fs::remove_file(project::dir()?.join("notify"))?
                    }
                }
                "status" => {}
                _ => bail!("parley notify on|off|status"),
            }
            println!(
                "Powiadomienia · {}",
                if project::flag("notify") { "on" } else { "off" }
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

pub fn notify(event: &str, name: &str, status: &str) {
    if !project::flag("notify") {
        return;
    }
    let what = match (event, status) {
        ("agent_question", _) => "ma pytanie",
        ("launch_failed", _) => "nie udało się uruchomić",
        ("message", _) => "nowa wiadomość",
        (_, "done") => "wynik gotowy",
        (_, "timeout") => "limit czasu",
        (_, "interrupted") => "przerwano",
        _ => "błąd",
    };
    let folder = std::env::current_dir()
        .ok()
        .and_then(|d| d.file_name().map(|s| s.to_string_lossy().to_string()))
        .unwrap_or_default();
    let body = format!("{folder} · {name} · {what}");
    #[cfg(target_os = "macos")]
    let mut c = {
        let mut c = Command::new("/usr/bin/osascript");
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
    if let Ok(mut child) = c
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

const HELP:&str="parley schedule add INTERWAŁ CLI MODEL EFFORT 'polecenie'   np. 30m, 4h, 1d
Modele i poziomy: parley models --json. Pomiń EFFORT tylko dla modelu bez obsługi effortu.
parley schedule list | remove ID | result ID
parley schedule start | run | stop
Zadania tylko do odczytu. Pierwsze wykonanie po interwale. Start używa GNU Screen, run działa na pierwszym planie. CLI może wysyłać dane do dostawcy i zużywać płatne tokeny.";
fn schedules() -> Result<super::db::Db> {
    let db = super::db::Db::open(&project::dir()?.join("schedule.sqlite"), 300)?;
    db.run("CREATE TABLE IF NOT EXISTS jobs(id TEXT PRIMARY KEY,period INTEGER,due INTEGER,spec TEXT,result TEXT)",&[])?;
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
            for row in schedules()?.rows(query, &[])? {
                println!("{row}")
            }
        }
        ("remove", [id]) => schedules()?.run("DELETE FROM jobs WHERE id=?", &[id])?,
        ("result", [id]) => {
            let rows =
                schedules()?.rows("SELECT COALESCE(result,'{}') FROM jobs WHERE id=?", &[id])?;
            println!("{}", rows.first().context("unknown job")?);
        }
        ("start", []) => spawn("schedule", &["schedule".into(), "run".into()])?,
        ("stop", []) => run("stop", &["schedule".into()])?,
        ("run", []) => {
            let lock = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(project::dir()?.join("runner.lock"))?;
            lock.try_lock().context("runner already active")?;
            for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
                unsafe {
                    libc::signal(signal, shutdown as *const () as libc::sighandler_t);
                }
            }
            while !stopping() {
                if !tick()? {
                    std::thread::sleep(Duration::from_secs(2))
                }
            }
        }
        ("--help" | "-h", _) => println!("{HELP}"),
        _ => bail!(HELP),
    }
    Ok(())
}

fn tick() -> Result<bool> {
    let db = schedules()?;
    let now = project::now().to_string();
    let Some(record) = db.transaction(|| {
        let record = db
            .rows(
                "SELECT json_array(id,json(spec)) FROM jobs WHERE due<=? ORDER BY due LIMIT 1",
                &[&now],
            )?
            .pop();
        if let Some(record) = &record {
            let v: Value = serde_json::from_str(record)?;
            db.run(
                "UPDATE jobs SET due=?+period,result='{\"status\":\"running\"}' WHERE id=?",
                &[&now, v[0].as_str().context("job id")?],
            )?;
        }
        Ok(record)
    })?
    else {
        return Ok(false);
    };
    let v: Value = serde_json::from_str(&record)?;
    let id = v[0].as_str().context("job id")?;
    let result =
        execute(&v[1]).unwrap_or_else(|e| json!({"status":"failed","error":e.to_string()}));
    db.run(
        "UPDATE jobs SET result=?,due=?+period WHERE id=?",
        &[&result.to_string(), &project::now().to_string(), id],
    )?;
    Ok(true)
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
    team.spawn(vec![p])?;
    loop {
        if stopping() {
            return Ok(json!({"status":"interrupted","team":team.id}));
        }
        team.poll()?;
        let j = &team.jobs[0];
        if j.running.is_none() {
            return Ok(
                j.with_selection(json!({"status":j.info["status"],"question":j.asked(),"result":j.result,"team":team.id,"at_ms":project::now()})),
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
