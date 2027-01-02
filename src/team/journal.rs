//! Append-only diagnostic metadata. The MCP owner writes once, regardless of
//! how many monitors are open. Never serialize a whole Job, Activity or request.
use super::{Job, Task, monitor, session};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;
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

#[derive(Default)]
pub(super) struct Work {
    pub ms: u64,
}

/// Accepts only strict SemVer-like strings (`MAJOR.MINOR.PATCH` with optional
/// `-prerelease` / `+build`), rejecting arbitrary or malformed text.
pub(super) fn parse_version(raw: Option<&str>) -> Option<String> {
    let s = raw?;
    if s.is_empty() || s.len() > 32 || !s.is_ascii() {
        return None;
    }
    let (without_build, build) = match s.split_once('+') {
        Some((head, b)) => (head, Some(b)),
        None => (s, None),
    };
    let (core, pre) = match without_build.split_once('-') {
        Some((head, p)) => (head, Some(p)),
        None => (without_build, None),
    };
    let mut nums = core.split('.');
    for _ in 0..3 {
        let part = nums.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    if nums.next().is_some() {
        return None;
    }
    let valid_ext = |ext: &str| {
        !ext.is_empty()
            && ext.split('.').all(|seg| {
                !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
    };
    if pre.is_some_and(|p| !valid_ext(p)) || build.is_some_and(|b| !valid_ext(b)) {
        return None;
    }
    Some(s.to_owned())
}

/// Shared journal version extractor used by both team and global monitors.
/// Binds live server versions to `(team_id, server_pid, ts_ms >= since_ms)`
/// and ignores hook events (`user_handling`).
#[derive(Default)]
pub(super) struct ServerVersions {
    by_pid: HashMap<u32, (u64, String)>,
    latest: Option<String>,
}

impl ServerVersions {
    pub fn observe(
        &mut self,
        expected_id: &str,
        team_id: Option<&str>,
        event: Option<&str>,
        server_pid: Option<u32>,
        ts_ms: Option<u64>,
        parley_version: Option<&str>,
    ) {
        if team_id != Some(expected_id) || event == Some("user_handling") {
            return;
        }
        let Some(ver) = parse_version(parley_version) else {
            return;
        };
        if let (Some(pid), Some(ts)) = (server_pid, ts_ms) {
            let update = self
                .by_pid
                .get(&pid)
                .is_none_or(|(old_ts, _)| ts >= *old_ts);
            if update {
                self.by_pid.insert(pid, (ts, ver.clone()));
            }
            self.latest = Some(ver);
        } else if matches!(event, Some("team_started" | "team_resumed")) {
            // Historical-only fallback when an archived row lacks server_pid/ts_ms.
            // Never used to guess a live server's version.
            self.latest = Some(ver);
        }
    }

    /// Version of a live server run bound by `(pid, since_ms)`.
    /// Returns `None` without a credible match (e.g. reused PID from before process birth).
    pub fn for_live(&self, pid: u32, since_ms: u64) -> Option<&str> {
        if since_ms == 0 {
            return None;
        }
        let (ts_ms, ver) = self.by_pid.get(&pid)?;
        (*ts_ms >= since_ms).then_some(ver.as_str())
    }

    /// Latest server version recorded in the journal (for historical/non-live rows).
    pub fn latest(&self) -> Option<&str> {
        self.latest.as_deref()
    }
}

#[derive(Default)]
pub(super) struct TeamLog {
    pub times: HashMap<String, Work>,
    pub versions: ServerVersions,
}

impl TeamLog {
    /// Version of the running server with `(pid, since_ms)`, or `None` if unknown.
    pub fn version(&self, pid: u32, since_ms: u64) -> Option<&str> {
        self.versions.for_live(pid, since_ms)
    }
}

/// Incrementally parses newly appended complete JSONL rows into `versions`.
pub(super) fn read_versions(
    reader: impl BufRead,
    offset: &mut u64,
    expected_id: &str,
    versions: &mut ServerVersions,
) {
    let mut reader = reader;
    let mut line = String::new();
    while let Ok(n) = reader.read_line(&mut line) {
        if !line.ends_with('\n') {
            break;
        }
        *offset += n as u64;
        if let Ok(row) = serde_json::from_str::<Value>(&line) {
            versions.observe(
                expected_id,
                row["team_id"].as_str(),
                row["event"].as_str(),
                row["server_pid"]
                    .as_u64()
                    .and_then(|p| u32::try_from(p).ok()),
                row["ts_ms"].as_u64(),
                row["parley_version"].as_str(),
            );
        }
        line.clear();
    }
}

// Keep cumulative runtime for legacy sessions and server version per run.
// Keep an offset so refreshes only parse newly appended complete events.
#[derive(Default)]
pub(super) struct WorkLog {
    teams: HashMap<String, (u64, TeamLog)>,
}

impl WorkLog {
    pub fn times(&mut self, id: &str) -> Option<&HashMap<String, Work>> {
        self.team(id).map(|log| &log.times)
    }

    pub fn team(&mut self, id: &str) -> Option<&TeamLog> {
        if !session::valid_id(id) || std::env::var("PARLEY_LOG").as_deref() == Ok("0") {
            return None;
        }
        let path = monitor::existing_log_file(&monitor::project_key().ok()?, id)?;
        let file = open(&path, false).ok()?;
        let (offset, log) = self.teams.entry(id.to_owned()).or_default();
        let size = file.metadata().ok()?.len();
        if size < *offset {
            *log = TeamLog::default();
            *offset = 0;
        }
        if size != *offset {
            let mut reader = BufReader::new(file);
            reader.seek(SeekFrom::Start(*offset)).ok()?;
            read_times(reader, offset, id, log);
        }
        Some(log)
    }
}

fn read_times(reader: impl BufRead, offset: &mut u64, expected_id: &str, log: &mut TeamLog) {
    let mut reader = reader;
    let mut line = String::new();
    while let Ok(n) = reader.read_line(&mut line) {
        if !line.ends_with('\n') {
            break;
        }
        *offset += n as u64;
        if let Ok(row) = serde_json::from_str::<Value>(&line) {
            let event = row["event"].as_str();
            log.versions.observe(
                expected_id,
                row["team_id"].as_str(),
                event,
                row["server_pid"]
                    .as_u64()
                    .and_then(|p| u32::try_from(p).ok()),
                row["ts_ms"].as_u64(),
                row["parley_version"].as_str(),
            );
            if let Some(name) = row["agent"].as_str() {
                match event {
                    Some("agent_created") => {
                        log.times.insert(name.into(), Work::default());
                    }
                    Some("turn_finished") => {
                        let work = log.times.entry(name.into()).or_default();
                        let ms = row["duration_ms"].as_u64().unwrap_or_default();
                        work.ms = work.ms.saturating_add(ms);
                    }
                    _ => {}
                }
            }
        }
        line.clear();
    }
}

#[derive(Default)]
pub(super) struct Journal {
    started: bool,
    managed: bool,
    /// Notifications name neither the agent nor the project.
    private: bool,
    file: Option<File>,
    base: Value,
}

// Only an explicit `parley notify on` is a consent to notify at once.
fn notifications_on() -> bool {
    monitor::existing_project_dir("projects")
        .and_then(|dir| open(&dir.join("notify"), false).ok())
        .is_some_and(|file| serde_json::from_reader::<_, bool>(file).unwrap_or(false))
}

// A question ends its turn too, but is announced by its own event. Accept only
// what Team::complete accepts, or nobody announces a broken question.
fn asks(result: &str) -> bool {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Question {
        parley: u8,
        confirm: String,
        #[serde(default, rename = "answer")]
        _answer: String,
        #[serde(default)]
        spawn: Vec<Value>,
        #[serde(default)]
        send: Vec<Value>,
    }
    serde_json::from_str::<Question>(result).is_ok_and(|q| {
        q.parley == 1 && !q.confirm.trim().is_empty() && q.spawn.is_empty() && q.send.is_empty()
    })
}

impl Journal {
    pub fn start(&mut self, id: &str, coordinator: &str, thread: Option<&str>, resumed: bool) {
        if self.started {
            return;
        }
        self.started = true;
        // Other sessions may only see events explicitly marked as shared.
        let shared = session::shared(id);
        // Interactive owners decide once for the whole turn, after Stop.
        // This includes parked teams, which must not interrupt another chat.
        self.managed = shared || std::env::var_os(super::route::KEY).is_some();
        self.private = session::private();
        if std::env::var("PARLEY_LOG").as_deref() == Ok("0") {
            return;
        }
        self.base = json!({
            "version":1, "parley_version":env!("CARGO_PKG_VERSION"), "team_id":id, "shared":shared,
            "private":session::private(),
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

    /// The coordinator session became known after the start.
    pub fn attach(&mut self, thread: &str) {
        if self.base.is_object() {
            self.base["coordinator_session_id"] = json!(thread);
        }
    }

    /// Returns whether a notification is on its way to the user, not a dropped
    /// one. The log does not count.
    pub fn event(&mut self, kind: &str, job: Option<&Job>, extra: Value) -> bool {
        let name = job.map(|j| j.profile.name.as_str()).unwrap_or("");
        let notified = self.started
            && !self.managed
            && matches!(kind, "turn_finished" | "agent_question" | "launch_failed")
            && !(kind == "turn_finished"
                && extra["status"] == "done"
                && job.is_some_and(|j| asks(&j.result)))
            && self.announce(kind, name, extra["status"].as_str().unwrap_or(""));
        self.write(kind, job, extra);
        notified
    }

    fn announce(&self, kind: &str, name: &str, status: &str) -> bool {
        if !self.private {
            return super::notify::notify(kind, name, status);
        }
        let what = match (kind, status) {
            ("agent_question", _) => "question",
            (_, "done") => "done",
            (_, "stopped" | "interrupted" | "restarted") => "interrupted",
            _ => "error",
        };
        // Unlike `notify`, attention also works without the setting.
        notifications_on() && super::notify::attention("Parley", None, what)
    }

    fn write(&mut self, kind: &str, job: Option<&Job>, extra: Value) {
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
            if let Some(supported) = p.effort_supported {
                row["effort_supported"] = json!(supported);
            }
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
        if self.private
            && row
                .get("quota_reason")
                .is_some_and(|v| !v.is_null() && *v != json!(false))
        {
            row["quota_reason"] = json!(true);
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
        let mut extra = profile(&j.profile);
        if let Some(reason) = &j.quota_reason {
            extra["quota_reason"] = json!(reason);
        }
        self.event(kind, Some(j), extra);
    }

    pub fn change(&mut self, kind: &str, j: &Job, from: &Task, to: &Task) {
        self.change_with_reason(kind, j, from, to, None);
    }

    pub fn change_with_reason(
        &mut self,
        kind: &str,
        j: &Job,
        from: &Task,
        to: &Task,
        quota_reason: Option<&str>,
    ) {
        let old = profile(from);
        let mut changes = json!({});
        for (k, v) in profile(to).as_object().unwrap() {
            if old[k] != *v {
                changes[k] = json!({"from":old[k],"to":v});
            }
        }
        if changes != json!({}) || quota_reason.is_some() {
            let mut extra = json!({"changes":changes});
            if let Some(reason) = quota_reason {
                extra["quota_reason"] = json!(reason);
            }
            self.event(kind, Some(j), extra);
        }
    }

    pub fn ended(&mut self, job: &Job, status: &str, duration_ms: u128) -> bool {
        self.event(
            "turn_finished",
            Some(job),
            json!({"status":status,"duration_ms":duration_ms,
            "tools":job.activity.tools,"usage":job.turn_usage(),"exit_code":job.info["exit_code"]}),
        )
    }
}

/// Minimal user-handling latency metric written to the team's JSONL journal.
/// Never carries prompt text, responses, tool arguments, or secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UserHandling {
    pub stage: &'static str,
    pub first_response_ms: u64,
    pub final_response_ms: Option<u64>,
    pub last_turn_ms: Option<u64>,
    pub async_resumed: Option<bool>,
    pub agents_busy: bool,
    pub pending_wake: bool,
    pub wake_resumes: u32,
    pub continuations: u32,
}

/// Append one coordinator-level `user_handling` metric row to `<team_id>.jsonl`.
/// Skips private sessions and `PARLEY_LOG=0`. Never prints to stdout/stderr so
/// it stays safe inside JSON and `asyncRewake` hooks.
pub(super) fn record_user_handling(
    id: &str,
    coordinator: &str,
    native: &str,
    metric: &UserHandling,
) {
    if !session::valid_id(id)
        || session::private()
        || std::env::var("PARLEY_LOG").as_deref() == Ok("0")
    {
        return;
    }
    let Ok(mut file) = directory().and_then(|d| open(&d.join(format!("{id}.jsonl")), true)) else {
        return;
    };
    let mut row = json!({
        "version": 1,
        "parley_version": env!("CARGO_PKG_VERSION"),
        "team_id": id,
        "shared": session::shared(id),
        "private": false,
        "coordinator": coordinator,
        "coordinator_session_id": native,
        "ts_ms": SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        "event": "user_handling",
        "stage": metric.stage,
        "first_response_ms": metric.first_response_ms,
    });
    if let Some(ms) = metric.final_response_ms {
        row["final_response_ms"] = json!(ms);
    }
    if let Some(ms) = metric.last_turn_ms {
        row["last_turn_ms"] = json!(ms);
    }
    if let Some(resumed) = metric.async_resumed {
        row["async_resumed"] = json!(resumed);
    }
    if metric.agents_busy {
        row["agents_busy"] = json!(true);
    }
    if metric.pending_wake {
        row["pending_wake"] = json!(true);
    }
    if metric.wake_resumes > 0 {
        row["wake_resumes"] = json!(metric.wake_resumes);
    }
    if metric.continuations > 0 {
        row["continuations"] = json!(metric.continuations);
    }
    let mut line = row.to_string();
    line.push('\n');
    let _ = file.write_all(line.as_bytes());
}

fn profile(p: &Task) -> Value {
    json!({"role":p.role,"parent":p.parent,"backend":p.backend,"model":p.model,
        "effort":p.effort,"persistent":p.persistent,
        "delegate":p.delegate,"peers":p.peers})
}

const USAGE: &str = "Nieprawidłowe argumenty. Zobacz parley help logs";

pub(super) fn show(args: &[String]) -> Result<()> {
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
        "quota_reason",
        "spawn_ms",
        "duration_ms",
        "stage",
        "first_response_ms",
        "final_response_ms",
        "last_turn_ms",
        "async_resumed",
        "agents_busy",
        "pending_wake",
        "wake_resumes",
        "continuations",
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

#[test]
fn a_question_follows_the_rules_of_the_team() {
    for text in [
        r#"{"parley":1,"confirm":"Czy kontynuować?"}"#,
        r#"{"parley":1,"confirm":"Czy kontynuować?","answer":"a","spawn":[],"send":[]}"#,
    ] {
        assert!(asks(text), "{text}");
    }
    for text in [
        "Czy kontynuować?",
        r#"{"parley":1,"answer":"ok"}"#,
        r#"{"parley":1,"confirm":" "}"#,
        r#"{"parley":2,"confirm":"a?"}"#,
        r#"{"parley":1,"confirm":"a?","other":1}"#,
        r#"{"parley":1,"confirm":"a?","answer":7}"#,
        r#"{"parley":1,"confirm":"a?","send":[{"to":"b","message":"c"}]}"#,
        r#"{"parley":1,"confirm":"a?""#,
    ] {
        assert!(!asks(text), "{text}");
    }
}

#[test]
fn consent_covers_every_session_but_a_private_one_names_nobody() {
    use super::project;
    use std::os::unix::fs::PermissionsExt;

    // The child has its own HOME, notifier and variables of the session.
    if let Ok(mode) = std::env::var("TEST_PARLEY_JOURNAL") {
        let mut job = Job::new(Task {
            name: "CANARY".into(),
            ..Default::default()
        });
        let mut journal = Journal::default();
        journal.start("test", "codex", None, false);
        assert_eq!(journal.base["shared"], mode == "shared");
        assert_eq!(journal.base["private"], mode == "private");
        assert!(!journal.ended(&job, "done", 1), "no consent yet");
        project::write("notify", &json!(true)).unwrap();
        assert!(!journal.event("agent_created", Some(&job), json!({})));
        for (result, expected) in [
            // Its own event follows.
            (r#"{"parley":1,"confirm":"a?"}"#, false),
            ("ok", mode != "shared"),
            // Dropped, because the previous one is still on the screen.
            ("ok", false),
        ] {
            job.result = result.into();
            assert_eq!(journal.ended(&job, "done", 1), expected, "{result}");
        }
        assert!(!journal.event("agent_question", Some(&job), json!({})));
        project::write("notify", &json!(false)).unwrap();
        assert!(!journal.ended(&job, "failed", 1));
        return;
    }
    for mode in ["shared", "plain", "private", "worker"] {
        let dir = tempfile::tempdir().unwrap();
        for name in ["osascript", "notify-send"] {
            let path = dir.path().join(name);
            fs::write(&path, "#!/bin/sh\necho \"$*\" >> notices\n/bin/sleep 1\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "team::journal::consent_covers_every_session_but_a_private_one_names_nobody",
            ])
            .current_dir(dir.path())
            .env_clear()
            .envs(monitor::test_env())
            .env("HOME", dir.path())
            .env("PATH", dir.path())
            .env("TEST_PARLEY_NOTIFIER", "on")
            .env("TEST_PARLEY_JOURNAL", mode);
        match mode {
            "shared" => child.env("PARLEY_RUN", "test"),
            "private" => child.env("PARLEY_RUN", "test").env("PARLEY_PRIVATE", "1"),
            "worker" => child.env("PARLEY_RUN", "test").env("PARLEY_WORKER", ""),
            _ => &mut child,
        };
        let out = child.output().unwrap();
        assert!(out.status.success(), "{mode}: {out:?}");
        if mode == "shared" {
            assert!(!dir.path().join("notices").exists());
            continue;
        }
        let text = fs::read_to_string(dir.path().join("notices")).unwrap();
        assert_eq!(text.lines().count(), 1, "{mode}: {text}");
        assert!(text.contains("wynik gotowy"), "{mode}: {text}");
        let folder = dir.path().file_name().unwrap().to_str().unwrap();
        for name in ["CANARY", folder] {
            assert_eq!(text.contains(name), mode != "private", "{mode}: {text}");
        }
    }
}

#[test]
fn legacy_times_accumulate_completed_turns_until_the_role_is_recreated() {
    let mut log = TeamLog::default();
    let mut pos = 0;
    let data = br#"{"event":"turn_finished","agent":"a","duration_ms":2000}
{"event":"agent_restored","agent":"a"}
{"event":"turn_finished","agent":"a","duration_ms":3500,"tools":4,"usage":{"total":720,"output":35}}
{"event":"turn_finished","agent":"b","duration_ms":900}
"#;
    read_times(&data[..data.len() - 2], &mut pos, "team1", &mut log);
    assert_eq!(log.times["a"].ms, 5500);
    assert!(!log.times.contains_key("b"));
    read_times(&data[pos as usize..], &mut pos, "team1", &mut log);
    assert_eq!(log.times["b"].ms, 900);
    assert_eq!(pos as usize, data.len());
    read_times(
        &b"{\"event\":\"agent_created\",\"agent\":\"a\"}\n"[..],
        &mut pos,
        "team1",
        &mut log,
    );
    assert_eq!(log.times["a"].ms, 0);
}

#[test]
fn user_handling_format_and_worklog_isolation() {
    let row = json!({
        "ts_ms": 1_700_000_000_123u64,
        "team_id": "team1",
        "coordinator": "claude",
        "coordinator_session_id": "sess-1",
        "event": "user_handling",
        "stage": "final",
        "first_response_ms": 1200,
        "final_response_ms": 15400,
        "last_turn_ms": 2300,
        "async_resumed": true,
        "wake_resumes": 2,
        "continuations": 1,
    });
    let formatted = format_row(&row);
    assert!(formatted.contains("user_handling"), "{formatted}");
    assert!(formatted.contains("stage=\"final\""), "{formatted}");
    assert!(formatted.contains("first_response_ms=1200"), "{formatted}");
    assert!(formatted.contains("final_response_ms=15400"), "{formatted}");
    assert!(formatted.contains("last_turn_ms=2300"), "{formatted}");
    assert!(formatted.contains("async_resumed=true"), "{formatted}");
    assert!(formatted.contains("wake_resumes=2"), "{formatted}");
    assert!(formatted.contains("continuations=1"), "{formatted}");
    assert!(formatted.contains("session=sess-1"), "{formatted}");

    // WorkLog only aggregates subagent turn_finished rows and ignores user_handling.
    let mut log = TeamLog::default();
    let mut pos = 0;
    let line = format!("{row}\n");
    read_times(line.as_bytes(), &mut pos, "team1", &mut log);
    assert!(log.times.is_empty());
    assert_eq!(pos as usize, line.len());
}

#[test]
fn worklog_binds_server_version_to_run_pid_start_and_team_id() {
    let mut log = TeamLog::default();
    let mut pos = 0;
    let data = concat!(
        // Old run with PID 100 at t=1000s
        r#"{"team_id":"team1","event":"team_started","parley_version":"2.8.1","server_pid":100,"ts_ms":1000500}"#,
        "\n",
        // Hook from newer binary: ignored
        r#"{"team_id":"team1","event":"user_handling","parley_version":"2.9.0","stage":"final","ts_ms":1001000}"#,
        "\n",
        // Wrong team_id: ignored
        r#"{"team_id":"other","event":"team_started","parley_version":"9.9.9","server_pid":100,"ts_ms":2000500}"#,
        "\n",
        // Missing server_pid: never accepted for live runs
        r#"{"team_id":"team1","event":"team_resumed","parley_version":"2.9.5","ts_ms":2000600}"#,
        "\n",
        // Malformed version string: ignored
        r#"{"team_id":"team1","event":"team_resumed","parley_version":"not-a-version","server_pid":250,"ts_ms":2000700}"#,
        "\n",
        // Legitimate resumed 2.9.0 run with PID 200 at t=2000s (snapshot.start = 2000, ts_ms = 2000123)
        r#"{"team_id":"team1","event":"team_resumed","parley_version":"2.9.0","server_pid":200,"ts_ms":2000123}"#,
        "\n",
        // Hook from even newer binary after resume: ignored
        r#"{"team_id":"team1","event":"user_handling","parley_version":"2.9.1","stage":"final","ts_ms":2002000}"#,
        "\n",
    );
    read_times(data.as_bytes(), &mut pos, "team1", &mut log);

    // Matching old run (PID 100, born at 1000s): returns 2.8.1.
    assert_eq!(log.version(100, 1_000_000), Some("2.8.1"));
    // Reused PID 100 from a day later (born at 90_000s): old entry rejected -> None (`?`).
    assert_eq!(log.version(100, 90_000_000), None);
    // Legitimate 2.9.0 run without snapshot parley_version (born at 2000s, ts_ms 2000123): returns 2.9.0.
    assert_eq!(log.version(200, 2_000_000), Some("2.9.0"));
    // Server born earlier (1900s) and wrote first journal event later (2000.123s): still matches.
    assert_eq!(log.version(200, 1_900_000), Some("2.9.0"));
    // Malformed version rejected.
    assert_eq!(log.version(250, 2_000_000), None);
    // Unknown PID (e.g. resumed with PARLEY_LOG=0) -> None (`?`).
    assert_eq!(log.version(300, 2_000_000), None);
    // Zero lower bound rejected.
    assert_eq!(log.version(200, 0), None);

    // Strict SemVer parser checks.
    assert_eq!(parse_version(Some("2.9.0")).as_deref(), Some("2.9.0"));
    assert_eq!(
        parse_version(Some("2.10.0-rc.1+build.4")).as_deref(),
        Some("2.10.0-rc.1+build.4")
    );
    for bad in [
        "",
        "2.9",
        "v2.9.0",
        "2.9.0 ",
        "2.9.0 extra",
        "unknown",
        "1.2.3.4",
    ] {
        assert_eq!(parse_version(Some(bad)), None, "{bad:?}");
    }
}
