//! Append-only diagnostic metadata. The MCP owner writes once, regardless of
//! how many monitors are open. Never serialize a whole Job, Activity or request.
use super::{FailureReason, Job, Task, monitor, session};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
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

#[derive(Clone, Copy, Default)]
pub(super) struct TurnStats {
    pub ms: u64,
    pub total: Option<u64>,
    pub output: Option<u64>,
    pub tools: Option<u64>,
}

#[derive(Default)]
pub(super) struct Work {
    pub ms: u64,
    pub turns: VecDeque<TurnStats>,
}

// Keep cumulative runtime for legacy sessions and recent points for the charts.
// Keep an offset so refreshes only parse newly appended complete events.
#[derive(Default)]
pub(super) struct WorkLog {
    teams: HashMap<String, (u64, HashMap<String, Work>)>,
}

impl WorkLog {
    pub fn times(&mut self, id: &str) -> Option<&HashMap<String, Work>> {
        if !session::valid_id(id) || std::env::var("PARLEY_LOG").as_deref() == Ok("0") {
            return None;
        }
        let file = open(
            &monitor::existing_project_dir("logs")?.join(format!("{id}.jsonl")),
            false,
        )
        .ok()?;
        let (offset, times) = self.teams.entry(id.to_owned()).or_default();
        let size = file.metadata().ok()?.len();
        if size < *offset {
            times.clear();
            *offset = 0;
        }
        if size != *offset {
            let mut reader = BufReader::new(file);
            reader.seek(SeekFrom::Start(*offset)).ok()?;
            read_times(reader, offset, times);
        }
        Some(times)
    }
}

fn read_times(reader: impl BufRead, offset: &mut u64, times: &mut HashMap<String, Work>) {
    let mut reader = reader;
    let mut line = String::new();
    while let Ok(n) = reader.read_line(&mut line) {
        if !line.ends_with('\n') {
            break;
        }
        *offset += n as u64;
        if let Ok(row) = serde_json::from_str::<Value>(&line)
            && let Some(name) = row["agent"].as_str()
        {
            match row["event"].as_str() {
                Some("agent_created") => {
                    times.insert(name.into(), Work::default());
                }
                Some("turn_finished") => {
                    let work = times.entry(name.into()).or_default();
                    let ms = row["duration_ms"].as_u64().unwrap_or_default();
                    work.ms = work.ms.saturating_add(ms);
                    if work.turns.len() == 120 {
                        work.turns.pop_front();
                    }
                    work.turns.push_back(TurnStats {
                        ms,
                        total: row["usage"]["total"].as_u64(),
                        output: row["usage"]["output"].as_u64(),
                        tools: row["tools"].as_u64(),
                    });
                }
                _ => {}
            }
        }
        line.clear();
    }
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
        let mut fields = json!({"status":status,"duration_ms":duration_ms,
            "tools":job.activity.tools,"usage":job.activity.usage,"exit_code":job.info["exit_code"]});
        if let Some(reason) = FailureReason::for_status(status, job.activity.failure_reason) {
            fields["failure_reason"] = json!(reason);
        }
        self.event("turn_finished", Some(job), fields);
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
    if row["event"] == "turn_finished"
        && row["status"] != "done"
        && let Some(reason) = FailureReason::parse(&row["failure_reason"])
    {
        text.push_str(&format!("  {}", reason.label()));
    }
    if let Some(total) = row["usage"]["total"].as_u64() {
        text.push_str(&format!("  tokens={total}"));
    }
    if row["agent"].is_null() {
        text.push_str(&format!("  session={}", get("coordinator_session_id")));
    }
    text.trim_end().replace(char::is_control, " ")
}

#[test]
fn legacy_times_accumulate_completed_turns_until_the_role_is_recreated() {
    let mut times = HashMap::new();
    let mut pos = 0;
    let data = br#"{"event":"turn_finished","agent":"a","duration_ms":2000}
{"event":"agent_restored","agent":"a"}
{"event":"turn_finished","agent":"a","duration_ms":3500,"tools":4,"usage":{"total":720,"output":35}}
{"event":"turn_finished","agent":"b","duration_ms":900}
"#;
    read_times(&data[..data.len() - 2], &mut pos, &mut times);
    assert_eq!(times["a"].ms, 5500);
    let turns = &times["a"].turns;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].total, None);
    assert_eq!(
        (turns[1].total, turns[1].output, turns[1].tools),
        (Some(720), Some(35), Some(4))
    );
    assert!(!times.contains_key("b"));
    read_times(&data[pos as usize..], &mut pos, &mut times);
    assert_eq!(times["b"].ms, 900);
    assert_eq!(pos as usize, data.len());
    read_times(
        &b"{\"event\":\"agent_created\",\"agent\":\"a\"}\n"[..],
        &mut pos,
        &mut times,
    );
    assert_eq!(times["a"].ms, 0);
    assert!(times["a"].turns.is_empty());
}

#[test]
fn text_logs_never_echo_unrecognized_or_inapplicable_reasons() {
    for (status, reason) in [
        ("failed", json!("unknown_canary")),
        ("failed", json!({"provider_error":null})),
        ("failed", json!("permission_denied\\nCANARY")),
        ("done", json!("provider_error")),
    ] {
        let row = json!({"event":"turn_finished","status":status,"failure_reason":reason});
        assert!(!format_row(&row).contains("failure_reason"));
    }
}
