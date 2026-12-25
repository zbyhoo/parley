//! Append-only diagnostic metadata. The MCP owner writes once, regardless of
//! how many monitors are open. Never serialize a whole Job, Activity or request.
use super::{Job, Task, monitor, session};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn directory() -> Result<PathBuf> {
    session::private_dir("logs")?;
    session::private_dir(&format!("logs/{}", monitor::project_key()?))
}

pub(super) fn open(path: &Path, append: bool) -> Result<File> {
    let file = OpenOptions::new()
        .read(!append)
        .append(append)
        .create(append)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0,
        "unsafe Parley log file"
    );
    Ok(file)
}

#[derive(Default)]
pub(super) struct Journal {
    started: bool,
    file: Option<File>,
    base: Value,
}

impl Journal {
    pub fn start(&mut self, id: &str, coordinator: &str, thread: Option<&str>, resumed: bool) {
        if self.started {
            return;
        }
        self.started = true;
        if std::env::var("PARLEY_LOG").as_deref() == Ok("0") {
            return;
        }
        self.base = json!({
            "version":1, "parley_version":env!("CARGO_PKG_VERSION"), "team_id":id,
            "coordinator":coordinator, "coordinator_session_id":thread, "server_pid":std::process::id()
        });
        match directory().and_then(|d| open(&d.join(format!("{id}.jsonl")), true)) {
            Ok(file) => self.file = Some(file),
            Err(e) => eprintln!("parley logs: {e:#}"),
        }
        self.event(
            if resumed {
                "team_resumed"
            } else {
                "team_started"
            },
            None,
            json!({}),
        );
    }

    pub fn event(&mut self, kind: &str, job: Option<&Job>, extra: Value) {
        if matches!(
            kind,
            "turn_finished" | "approval_requested" | "launch_failed"
        ) {
            super::background::notify(
                kind,
                job.map(|j| j.profile.name.as_str()).unwrap_or(""),
                extra["status"].as_str().unwrap_or(""),
            );
        }
        let Some(file) = &mut self.file else { return };
        let mut row = self.base.clone();
        row["ts_ms"] = json!(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        );
        row["event"] = json!(kind);
        if let Some(j) = job {
            let p = &j.profile;
            row["agent"] = json!(p.name);
            if let Some(round) = j.round {
                row["round"] = json!(round);
            }
            row["backend"] = json!(p.backend);
            row["model"] = json!(p.model);
            row["effort"] = json!(p.effort);
            row["agent_session_id"] = json!(j.session_id);
            row["status"] = j.info["status"].clone();
            if let Some(pid) = j.info["pid"].as_u64() {
                row["pid"] = json!(pid);
            }
            if let Some(model) = &j.activity.model {
                row["reported_model"] = json!(model);
            }
            if let Some(effort) = &j.activity.effort {
                row["reported_effort"] = json!(effort);
            }
        }
        if let Value::Object(details) = extra {
            row.as_object_mut().unwrap().extend(details);
        }
        // One append per event. Logging failures must never cancel an agent.
        let mut line = row.to_string();
        line.push('\n');
        if let Err(e) = file.write_all(line.as_bytes()) {
            eprintln!("parley logs: {e}");
            self.file = None;
        }
    }

    pub fn agent(&mut self, kind: &str, j: &Job) {
        self.event(kind, Some(j), profile(&j.profile));
    }

    pub fn change(&mut self, kind: &str, j: &Job, from: &Task, to: &Task) {
        let old = profile(from);
        let mut changes = json!({});
        for (k, v) in profile(to).as_object().unwrap() {
            if old[k] != *v {
                changes[k] = json!({"from":old[k],"to":v});
            }
        }
        if changes != json!({}) {
            self.event(kind, Some(j), json!({"changes":changes}));
        }
    }

    pub fn ended(&mut self, job: &Job, status: &str, duration_ms: u128) {
        self.event(
            "turn_finished",
            Some(job),
            json!({"status":status,"duration_ms":duration_ms,
            "tools":job.activity.tools,"usage":job.activity.usage,"exit_code":job.info["exit_code"]}),
        );
    }
}

fn profile(p: &Task) -> Value {
    json!({"role":p.role,"parent":p.parent,"backend":p.backend,"model":p.model,
        "effort":p.effort,"permissions":p.permissions,"persistent":p.persistent,
        "delegate":p.delegate,"peers":p.peers})
}

const USAGE: &str = "parley logs [id] [--agent name] [--json]
parley logs [id] --path";

pub(super) fn show(args: &[String]) -> Result<()> {
    if args == ["--help"] || args == ["-h"] {
        println!(
            "{USAGE}\n\nBez ID wyświetla ostatnio aktualizowany dziennik w tym katalogu.\n--json  Po jednym obiekcie JSON na zdarzenie\n--path  Ścieżka do pliku JSONL"
        );
        return Ok(());
    }
    let (mut id, mut agent, mut raw, mut path_only) = (None, None, false, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" if !path_only => raw = true,
            "--path" if !raw && agent.is_none() => path_only = true,
            "--agent" if !path_only => {
                let name = args.next().context(USAGE)?;
                super::validate_name(name)?;
                agent = Some(name.as_str());
            }
            id_arg if id.is_none() && session::valid_id(id_arg) => id = Some(id_arg),
            _ => anyhow::bail!(USAGE),
        }
    }
    let dir = directory()?;
    let path = if let Some(id) = id {
        dir.join(format!("{id}.jsonl"))
    } else {
        fs::read_dir(dir)?
            .flatten()
            .filter(|f| {
                f.file_type().is_ok_and(|t| t.is_file())
                    && f.path().extension().is_some_and(|ext| ext == "jsonl")
            })
            .max_by_key(|f| f.metadata().and_then(|m| m.modified()).ok())
            .context("Brak logów w tym katalogu")?
            .path()
    };
    let file =
        open(&path, false).with_context(|| format!("Nie można otworzyć {}", path.display()))?;
    if path_only {
        println!("{}", path.display());
        return Ok(());
    }
    let mut out = io::stdout().lock();
    for line in BufReader::new(file).lines() {
        let line = line?;
        // A live writer or an interrupted process may leave an incomplete line.
        let Ok(row) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if agent.is_some_and(|name| row["agent"] != name) {
            continue;
        }
        let text = if raw { line } else { format_row(&row) };
        if let Err(e) = writeln!(out, "{text}") {
            if e.kind() == io::ErrorKind::BrokenPipe {
                break;
            }
            return Err(e.into());
        }
    }
    Ok(())
}

fn format_row(row: &Value) -> String {
    let get = |k: &str| row[k].as_str().unwrap_or("—");
    let ms = row["ts_ms"].as_u64().unwrap_or_default();
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&((ms / 1000) as libc::time_t), &mut t);
    }
    let mut text = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}  {}  {:<16} {:<23}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec,
        ms % 1000,
        get("team_id"),
        row["agent"].as_str().unwrap_or(get("coordinator")),
        get("event")
    );
    if row["agent"].is_string() {
        text.push_str(&format!(
            " {}  {}  {}",
            get("backend"),
            get("model"),
            get("effort")
        ));
    }
    for k in [
        "role",
        "parent",
        "reported_model",
        "reported_effort",
        "status",
        "from",
        "to",
        "spawn_ms",
        "duration_ms",
        "exit_code",
        "tools",
        "changes",
        "children",
        "max_parallel",
        "max_depth",
        "agent_session_id",
    ] {
        if let Some(v) = row.get(k).filter(|v| !v.is_null()) {
            text.push_str(&format!("  {k}={v}"));
        }
    }
    if let Some(total) = row["usage"]["total"].as_u64() {
        text.push_str(&format!("  tokens={total}"));
    }
    if row["agent"].is_null() {
        text.push_str(&format!("  session={}", get("coordinator_session_id")));
    }
    text.trim_end().replace(char::is_control, " ")
}
