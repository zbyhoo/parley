//! Shared provider limits. Readers never start CLI processes.
use super::{Team, config, events::Events, journal, project::now, session};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Stale,
    Unknown,
    Local,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Window {
    pub scope: String,
    pub label: String,
    pub remaining_percent: Option<f64>,
    pub resets_at_ms: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Provider {
    pub backend: String,
    pub status: Status,
    pub windows: Vec<Window>,
    pub read_at_ms: Option<u64>,
    pub source: String,
}

const INTERVAL_MS: u64 = 5 * 60 * 1000;
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_BYTES: usize = 256 * 1024;
const MAX_WINDOWS: usize = 256;
const ACTIVE: [&str; 2] = ["agy", "codex"];
pub(super) const ACTION: &str = "Keep active turns running. Route new work to another suitable installed CLI with more quota. Spawn if needed. Ask first if user choices, privacy or cost conflict. Otherwise act now and report afterward.";

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reason {
    NotInstalled,
    InvalidFormat,
    Failed,
    Timeout,
    NoEvent,
}

impl Reason {
    fn classify(error: &anyhow::Error) -> Self {
        match error.downcast_ref::<io::Error>().map(io::Error::kind) {
            Some(io::ErrorKind::NotFound) => Self::NotInstalled,
            Some(io::ErrorKind::TimedOut) => Self::Timeout,
            Some(io::ErrorKind::InvalidData) => Self::InvalidFormat,
            _ if error.is::<serde_json::Error>() => Self::InvalidFormat,
            _ => Self::Failed,
        }
    }

    pub(super) fn message(self) -> &'static str {
        match self {
            Self::NotInstalled => "brak programu w PATH",
            Self::InvalidFormat => "nieznany format odpowiedzi",
            Self::Failed => "błąd odczytu",
            Self::Timeout => "przekroczono czas odczytu",
            Self::NoEvent => "brak zdarzenia z danymi o limicie",
        }
    }
}

impl Provider {
    pub(super) fn unknown_reason(&self) -> Option<Reason> {
        if self.status != Status::Unknown {
            return None;
        }
        match self.backend.as_str() {
            "claude" => Some(Reason::NoEvent),
            "agy" | "codex" => Record::load(&cache_dir()?, &self.backend)?.failure,
            _ => None,
        }
    }
}

// Persist only measurements, sanitized labels, timestamps and failure codes.
// Attempts (including failed reads) are throttled independently of successes.
#[derive(Default, Serialize, Deserialize)]
struct Record {
    attempted_at_ms: u64,
    read_at_ms: Option<u64>,
    windows: Vec<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<Reason>,
    // Claude may update a single window without refreshing its siblings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    observed: BTreeMap<String, u64>,
}

fn recent(ts: u64, at: u64) -> bool {
    at.checked_sub(ts).is_some_and(|age| age < INTERVAL_MS)
}

impl Record {
    fn load(dir: &Path, backend: &str) -> Option<Self> {
        let file = journal::open(&dir.join(format!("{backend}.json")), false).ok()?;
        if file.metadata().ok()?.len() > MAX_BYTES as u64 {
            return None;
        }
        let record: Self = serde_json::from_reader(file.take(MAX_BYTES as u64)).ok()?;
        if record.read_at_ms.is_none() != record.windows.is_empty()
            || record.windows.len() > MAX_WINDOWS
            || record.windows.iter().any(|w| {
                w.remaining_percent
                    .is_some_and(|n| !(0.0..=100.0).contains(&n))
                    || [&w.scope, &w.label]
                        .iter()
                        .any(|s| s.len() > 80 || s.chars().any(char::is_control))
            })
        {
            return None;
        }
        Some(record)
    }

    fn save(&self, dir: &Path, backend: &str) -> Result<()> {
        let file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&file, self)?;
        file.persist(dir.join(format!("{backend}.json")))?;
        Ok(())
    }

    fn provider(mut self, backend: &str, source: &str, at: u64) -> Provider {
        if backend == "claude" {
            let observed = |w: &Window| self.observed.get(&w.scope).copied().or(self.read_at_ms);
            let fresh = |w: &Window| {
                observed(w).is_some_and(|t| recent(t, at)) && w.resets_at_ms.is_none_or(|t| t > at)
            };
            // A partial event cannot establish recovery of a low sibling.
            // Freshness belongs to the provider in the public API, so date
            // a mixed result by its oldest retained measurement.
            if self.windows.iter().any(fresh) {
                self.windows.retain(|w| {
                    fresh(w)
                        || (observed(w).is_some_and(|t| w.is_low(t))
                            && w.resets_at_ms.is_none_or(|t| t > at))
                });
            }
            self.read_at_ms = self.windows.iter().filter_map(observed).min();
        }
        let status = match self.read_at_ms {
            _ if backend == "pi" => Status::Local,
            None => Status::Unknown,
            _ if self.windows.is_empty() => Status::Unknown,
            Some(ts)
                if !recent(ts, at)
                    || self
                        .windows
                        .iter()
                        .any(|w| w.resets_at_ms.is_some_and(|t| t <= at)) =>
            {
                Status::Stale
            }
            _ => Status::Ok,
        };
        Provider {
            backend: backend.into(),
            status,
            windows: self.windows,
            read_at_ms: self.read_at_ms,
            source: source.into(),
        }
    }
}

// The monitor can start before the first measurement. Do not create state
// directories or acquire locks on the read path.
fn existing_dir(home: &Path) -> Option<PathBuf> {
    if !home.is_absolute() {
        return None;
    }
    let dir = home.join(".local/state/parley/quota");
    let meta = dir.symlink_metadata().ok()?;
    (meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0)
        .then_some(dir)
}

fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .as_deref()
        .and_then(|home| existing_dir(Path::new(home)))
}

pub fn cached() -> Vec<Provider> {
    let dir = cache_dir();
    [
        ("agy", "agy usage --json"),
        ("codex", "account/rateLimits/read"),
        ("claude", "rate_limit_event"),
        ("pi", "local"),
    ]
    .into_iter()
    .map(|(backend, source)| {
        let record = dir
            .as_ref()
            .filter(|_| backend != "pi")
            .and_then(|d| Record::load(d, backend))
            .unwrap_or_default();
        record.provider(backend, source, now())
    })
    .collect()
}

#[test]
fn read_path_never_creates_a_directory_or_follows_a_link() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    assert!(existing_dir(root).is_none());
    assert!(!root.join(".local").exists());
    let state = root.join(".local/state/parley");
    std::fs::create_dir_all(&state).unwrap();
    std::os::unix::fs::symlink(root, state.join("quota")).unwrap();
    assert!(existing_dir(root).is_none());
}

impl Window {
    // All three readers store the period in this normalized cache format.
    // AGY may append a changing balance, which is not part of the window ID.
    fn period(&self) -> &str {
        self.label.split(" · ").next().unwrap()
    }

    fn duration_ms(&self) -> Option<u64> {
        let (count, unit) = self.period().split_once(' ')?;
        let minutes = match unit {
            "min" => 1,
            "h" => 60,
            "dni" => 1440,
            _ => return None,
        };
        let n = count.parse::<u64>().ok()?;
        n.checked_mul(minutes * 60_000).filter(|&ms| ms > 0)
    }

    pub fn is_low(&self, at: u64) -> bool {
        let fraction = match (self.resets_at_ms, self.duration_ms()) {
            (Some(end), Some(length)) => end.saturating_sub(at).min(length) as f64 / length as f64,
            _ => 0.0,
        };
        self.remaining_percent
            .is_some_and(|n| (0.0..=10_f64.max(25.0 * fraction)).contains(&n))
    }
}

impl Provider {
    // A measured shortage remains relevant until a new reading or a reset.
    pub fn low_window(&self, w: &Window, at: u64) -> bool {
        match w.resets_at_ms {
            Some(end) => end > at && self.read_at_ms.is_some_and(|t| t <= at && w.is_low(t)),
            None => self.status == Status::Ok && w.is_low(at),
        }
    }

    pub(super) fn pools(self) -> Vec<Self> {
        if self.backend != "agy" || self.windows.is_empty() {
            return vec![self];
        }
        let mut pools = BTreeMap::new();
        for w in self.windows {
            pools
                .entry(w.scope.clone())
                .or_insert_with(Vec::new)
                .push(w);
        }
        pools
            .into_values()
            .map(|windows| Self {
                backend: self.backend.clone(),
                windows,
                status: self.status,
                read_at_ms: self.read_at_ms,
                source: self.source.clone(),
            })
            .collect()
    }

    pub fn tightest(&self, at: u64) -> Option<&Window> {
        self.windows.iter().min_by_key(|w| {
            let percent = w.remaining_percent.unwrap_or(f64::INFINITY);
            let low = self.low_window(w, at);
            (!low, (percent * 100.).round() as u16)
        })
    }

    pub(super) fn summary(&self, at: u64) -> Value {
        let Some(w) = self.tightest(at) else {
            return json!({"status":self.status});
        };
        let status = match self.status {
            _ if self.low_window(w, at) && w.remaining_percent == Some(0.) => "exhausted",
            _ if self.low_window(w, at) => "low",
            Status::Ok if self.windows.iter().all(|v| v.remaining_percent.is_some()) => "ok",
            Status::Stale => "stale",
            _ => "unknown",
        };
        let age = self.read_at_ms.and_then(|t| at.checked_sub(t));
        let reset = w.resets_at_ms.and_then(|t| t.checked_sub(at));
        let mut row = json!({"status":status,"window":w.duration_ms().map(|_| w.period()),"remaining_percent":w.remaining_percent,
               "reset_in_s":reset.map(|ms| ms.div_ceil(1000)),"age_s":age.map(|ms| ms/1000)});
        if self.backend == "agy" {
            row["scope"] = json!(w.scope);
        }
        row
    }
}

pub fn low(p: &Provider, at: u64) -> Option<&Window> {
    p.tightest(at).filter(|w| p.low_window(w, at))
}

pub(super) fn check(team: &mut Team, providers: &[Provider], at: u64) -> Value {
    let mut report = json!({});
    for j in &team.jobs {
        report[&j.profile.backend] = json!({"status":"unknown"});
    }
    let mut changed = false;
    for p in providers {
        let used = report.get(&p.backend).is_some();
        if !used && !config::installed(&p.backend, &team.registry) {
            continue;
        }
        let row = &mut report[&p.backend];
        *row = p.summary(at);
        let Some(tightest) = low(p, at) else { continue };
        for w in p.windows.iter().filter(|w| p.low_window(w, at)) {
            let left = w.remaining_percent.unwrap();
            let alternatives: Vec<_> = providers
                .iter()
                .filter(|q| {
                    q.status == Status::Ok
                        && !q.windows.is_empty()
                        && q.windows.iter().all(|v| {
                            !q.low_window(v, at) && v.remaining_percent.is_some_and(|n| n > left)
                        })
                        && config::installed(&q.backend, &team.registry)
                })
                .map(|q| q.backend.as_str())
                .collect();
            if used {
                changed |= alert(&mut team.events, p, w, at, &alternatives);
            }
            if std::ptr::eq(w, tightest) {
                row["alternatives"] = json!(alternatives);
            }
        }
    }
    if changed {
        team.checkpoint();
    }
    report
}

// Keep the first known deadline even when subsequent readings fluctuate.
fn alert(events: &mut Events, p: &Provider, w: &Window, at: u64, others: &[&str]) -> bool {
    let left = w.remaining_percent.unwrap();
    let empty = left == 0.0;
    let key = format!("{}:{}:{}", p.backend, w.scope, w.period());
    let alerts = &mut events.quota_alerts;
    alerts.retain(|_, (end, _)| end.is_none_or(|t| t > at));
    let old = alerts.get(&key).copied();
    let end = old.and_then(|(end, _)| end).or(w.resets_at_ms);
    if let Some((previous, exhausted)) = old
        && (exhausted || !empty)
    {
        alerts.insert(key, (end, exhausted));
        return end != previous;
    }
    let code = if empty {
        "quota_exhausted"
    } else {
        "quota_low"
    };
    let Some(event) = events.push_with_notification(None, "quota", code, false) else {
        return false;
    };
    event.backend = Some(p.backend.clone());
    event.hint = ACTION.into();
    let mut summary = p.backend.clone();
    if p.backend == "agy" {
        summary.push_str(&format!(" {}", w.scope));
    }
    summary.push_str(&format!(" ({}): zostało {left}%", w.period()));
    if let Some(ms) = w.resets_at_ms.and_then(|t| t.checked_sub(at)) {
        summary.push_str(&format!(", odnowienie za {}", reset_in(ms)));
    }
    if !others.is_empty() {
        summary.push_str(&format!(". Więcej: {}", others.join(", ")));
    }
    event.summary = summary;
    events.quota_alerts.insert(key, (end, empty));
    true
}

pub(super) fn reset_in(ms: u64) -> String {
    let minutes = ms.div_ceil(60_000);
    let hours = minutes / 60;
    if hours >= 24 {
        let days = hours / 24;
        let unit = if days == 1 { "dzień" } else { "dni" };
        let mut text = format!("{days} {unit}");
        if !hours.is_multiple_of(24) {
            text.push_str(&format!(" {} godz.", hours % 24));
        }
        text
    } else if hours == 0 {
        format!("{minutes} min")
    } else if minutes.is_multiple_of(60) {
        format!("{hours} godz.")
    } else {
        format!("{hours} godz. {} min", minutes % 60)
    }
}

// A short-lived quota command owns signal handling and child cleanup. Never
// change signal handlers of a running MCP server, worker or monitor.
pub fn refresh_in_background() {
    static LAST_CHECK: AtomicU64 = AtomicU64::new(0);
    let at = now();
    let last = LAST_CHECK.load(Ordering::Relaxed);
    if at.checked_sub(last).is_some_and(|age| age < 30_000)
        || LAST_CHECK
            .compare_exchange(last, at, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let _ = std::thread::Builder::new().spawn(move || {
        let Ok(dir) = session::private_dir("quota") else {
            return;
        };
        if ACTIVE
            .iter()
            .all(|b| Record::load(&dir, b).is_some_and(|r| recent(r.attempted_at_ms, now())))
        {
            return;
        }
        run_refresh();
    });
}

// A probe saves its attempt before it has a result. In that case the
// helper waits on the existing writer lock and reuses the result.
pub(super) fn refresh_for_models() -> Option<std::sync::mpsc::Receiver<()>> {
    let dir = session::private_dir("quota").ok()?;
    let at = now();
    if ACTIVE.iter().all(|backend| {
        Record::load(&dir, backend).is_some_and(|r| {
            recent(r.attempted_at_ms, at)
                && (r.failure.is_some() || r.read_at_ms >= Some(r.attempted_at_ms))
        })
    }) {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            run_refresh();
            let _ = tx.send(());
        })
        .ok()?;
    Some(rx)
}

fn run_refresh() {
    if let Ok(exe) = std::env::current_exe() {
        // Pass the owner's PID before spawn. The server may already be
        // gone by the time the helper initializes its first probe.
        let _ = Command::new(exe)
            .args(["team", "refresh-quota", &std::process::id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

static STOP: AtomicBool = AtomicBool::new(false);
pub(super) fn interrupted() -> bool {
    STOP.load(Ordering::Relaxed)
}

extern "C" fn interrupt(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

// Only standalone CLI commands install handlers. The MCP event loop keeps
// its own handlers even when it performs a short catalog lookup.
pub(super) fn guarded<T>(read: impl FnOnce() -> Result<T>) -> Result<T> {
    STOP.store(false, Ordering::Relaxed);
    let handlers = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP].map(|sig| {
        (sig, unsafe {
            libc::signal(sig, interrupt as *const () as libc::sighandler_t)
        })
    });
    let result = read();
    for (sig, previous) in handlers {
        if previous != libc::SIG_ERR {
            unsafe {
                libc::signal(sig, previous);
            }
        }
    }
    ensure!(!interrupted(), "Przerwano działanie CLI");
    result
}

#[derive(Clone, Copy)]
struct Budget {
    deadline: Instant,
    parent: Option<libc::pid_t>,
}

impl Budget {
    fn check(self) -> io::Result<()> {
        if interrupted() || self.parent.is_some_and(|p| unsafe { libc::getppid() } != p) {
            return Err(io::Error::other("cancelled"));
        }
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

pub fn refresh() -> Vec<Provider> {
    refresh_for(unsafe { libc::getppid() });
    cached()
}

pub(super) fn refresh_for(parent: libc::pid_t) {
    let budget = Budget {
        deadline: Instant::now() + TIMEOUT,
        parent: Some(parent),
    };
    if budget.check().is_ok()
        && let Ok(dir) = session::private_dir("quota")
    {
        std::thread::scope(|scope| {
            for backend in ACTIVE {
                let dir = &dir;
                scope.spawn(move || {
                    let _ = update(dir, backend, budget);
                });
            }
        });
    }
}

fn writer_lock(dir: &Path, backend: &str, budget: Budget) -> Result<std::fs::File> {
    // Lock a separate inode: the data file is atomically replaced. Concurrent
    // sessions wait only within the same budget, then read the shared result.
    let lock = journal::open(&dir.join(format!("{backend}.lock")), true)?;
    loop {
        budget.check()?;
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.into()),
        }
    }
}

fn update(dir: &Path, backend: &str, budget: Budget) -> Result<()> {
    let _lock = writer_lock(dir, backend, budget)?;
    let mut record = Record::load(dir, backend).unwrap_or_default();
    let at = now();
    if recent(record.attempted_at_ms, at) {
        return Ok(());
    }
    record.attempted_at_ms = at;
    record.failure = None;
    record.save(dir, backend)?;
    match fetch(backend, budget) {
        Ok(windows) => {
            record.windows = windows;
            record.read_at_ms = Some(now());
        }
        Err(error) => record.failure = Some(Reason::classify(&error)),
    }
    record.save(dir, backend)
}

pub fn observe(backend: &str, event: &Value) {
    if backend != "claude" || event["type"] != "rate_limit_event" {
        return;
    }
    let windows = claude(&event["rate_limit_info"]);
    if windows.is_empty() {
        return;
    }
    let at = now();
    let budget = Budget {
        deadline: Instant::now() + Duration::from_millis(100),
        parent: None,
    };
    if let Ok(dir) = session::private_dir("quota")
        && let Ok(_lock) = writer_lock(&dir, backend, budget)
    {
        let mut record = Record::load(&dir, backend).unwrap_or_default();
        record.merge_claude(windows, at);
        let _ = record.save(&dir, backend);
    }
}

impl Record {
    fn merge_claude(&mut self, windows: Vec<Window>, at: u64) {
        // Old cache entries only contain the time of the whole record.
        for w in &self.windows {
            self.observed
                .entry(w.scope.clone())
                .or_insert(self.read_at_ms.unwrap_or_default());
        }
        for mut new in windows {
            if let Some(old) = self.windows.iter_mut().find(|w| w.scope == new.scope) {
                let ts = self.observed[&old.scope];
                if ts > at {
                    continue;
                }
                if old.resets_at_ms.is_none_or(|t| t > at) && (recent(ts, at) || old.is_low(ts)) {
                    // A reset-only notification is not a new percentage.
                    if new.resets_at_ms.is_some_and(|t| t <= at)
                        || (new.remaining_percent.is_none() && old.remaining_percent.is_some())
                    {
                        continue;
                    }
                    new.resets_at_ms = new.resets_at_ms.or(old.resets_at_ms);
                }
                *old = new;
                self.observed.insert(old.scope.clone(), at);
            } else {
                self.observed.insert(new.scope.clone(), at);
                self.windows.push(new);
            }
            self.read_at_ms = Some(at.max(self.read_at_ms.unwrap_or_default()));
            self.attempted_at_ms = self.read_at_ms.unwrap_or_default();
        }
    }
}

fn seconds(value: &Value) -> Option<u64> {
    value.as_u64()?.checked_mul(1000).filter(|&t| t > 0)
}

fn optional<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    object.get(key).filter(|v| !v.is_null())
}

fn claude(info: &Value) -> Vec<Window> {
    let scope = info["rateLimitType"].as_str().unwrap_or_default();
    let Some(unified) = optional(info, "unifiedWindows") else {
        return claude_window(scope, info, false).into_iter().collect();
    };
    // Never copy arbitrary keys or usageScopes from the account envelope.
    let mut windows: Vec<_> = ["five_hour", "seven_day"]
        .into_iter()
        .filter_map(|scope| claude_window(scope, &unified[scope], true))
        .collect();
    // A rejected request is authoritative for the named window only.
    // overageStatus describes a separate allowance.
    if info["status"] == "rejected"
        && let Some(rejected) = claude_window(scope, info, false)
    {
        if let Some(w) = windows.iter_mut().find(|w| w.scope == rejected.scope) {
            w.remaining_percent = Some(0.0);
            w.resets_at_ms = rejected.resets_at_ms.or(w.resets_at_ms);
        } else {
            windows.push(rejected);
        }
    }
    windows
}

fn claude_window(scope: &str, info: &Value, unified: bool) -> Option<Window> {
    let status = info["status"].as_str();
    if !matches!(status, Some("allowed" | "allowed_warning" | "rejected"))
        && !(unified && info["status"].is_null())
    {
        return None;
    }
    let (scope, label) = match scope {
        "five_hour" => ("five_hour", "5 h"),
        "seven_day" => ("seven_day", "7 dni"),
        _ => ("current", "bieżący limit"),
    };
    let remaining_percent = if status == Some("rejected") {
        Some(0.0)
    } else if let Some(value) = optional(info, "utilization") {
        let used = value.as_f64().filter(|&n| n >= 0.0)?;
        Some(((1.0 - used).max(0.0) * 10000.0).round() / 100.0)
    } else {
        None
    };
    let resets_at_ms = match optional(info, "resetsAt") {
        Some(v) => Some(seconds(v)?),
        None => None,
    };
    (remaining_percent.is_some() || resets_at_ms.is_some()).then(|| Window {
        scope: scope.into(),
        label: label.into(),
        remaining_percent,
        resets_at_ms,
    })
}

// AGY serializes a timestamp as RFC 3339. Accept UTC and numeric zone
// offsets. timegm normalizes invalid dates, so check the result as well.
fn timestamp(text: &str) -> Option<u64> {
    let (date, time) = text.split_once('T')?;
    let (clock, offset) = if let Some(clock) = time.strip_suffix('Z') {
        (clock, 0)
    } else {
        let i = time.find(['+', '-'])?;
        let (clock, zone) = time.split_at(i);
        let (hours, minutes) = zone.get(1..)?.split_once(':')?;
        let h = digits(hours, 2)?;
        let m = digits(minutes, 2)?;
        if h >= 24 || m >= 60 {
            return None;
        }
        (
            clock,
            (h * 60 + m) * if zone.starts_with('-') { -60 } else { 60 },
        )
    };
    let (clock, ms) = if let Some((clock, frac)) = clock.split_once('.') {
        if frac.len() > 9 {
            return None;
        }
        (
            clock,
            digits(frac, frac.len())? as u64 * 1_000 / 10u64.pow(frac.len() as u32),
        )
    } else {
        (clock, 0)
    };
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let (hour, rest) = clock.split_once(':')?;
    let (minute, second) = rest.split_once(':')?;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    t.tm_year = digits(year, 4)? - 1900;
    t.tm_mon = digits(month, 2)? - 1;
    t.tm_mday = digits(day, 2)?;
    t.tm_hour = digits(hour, 2)?;
    t.tm_min = digits(minute, 2)?;
    t.tm_sec = digits(second, 2)?;
    let fields = |t: &libc::tm| {
        (
            t.tm_year, t.tm_mon, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec,
        )
    };
    let before = fields(&t);
    let seconds = unsafe { libc::timegm(&mut t) } - offset as libc::time_t;
    (fields(&t) == before && seconds > 0).then(|| seconds as u64 * 1000 + ms)
}

fn digits(s: &str, width: usize) -> Option<i32> {
    if s.len() != width || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn agy(data: &Value) -> Option<Vec<Window>> {
    let data = match optional(data, "command") {
        Some(cmd) if cmd["name"] == "usage" && data["status"] == "SUCCESS" => &cmd["data"],
        Some(_) => return None,
        None => data, // Older CLI versions return the usage data directly.
    };
    if !data["error"].is_null() {
        return None;
    }
    let mut windows = Vec::new();
    for (i, group) in data["groups"].as_array()?.iter().enumerate() {
        // Keep only the public group title, never bucket IDs, descriptions
        // or the free-form response from the outer command.
        let scope = group["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 80
                    && s.chars()
                        .all(|c| c.is_alphanumeric() || " +&/()._-".contains(c))
            })
            .map(str::to_owned)
            .unwrap_or_else(|| format!("grupa {}", i + 1));
        for (j, bucket) in group["buckets"].as_array()?.iter().enumerate() {
            if let Some(disabled) = optional(bucket, "disabled")
                && disabled.as_bool()?
            {
                continue;
            }
            let mut label = match bucket["window"].as_str() {
                Some("weekly") => "7 dni".into(),
                Some("5h") => "5 h".into(),
                _ => format!("limit {}.{}", i + 1, j + 1),
            };
            let remaining_percent = if let Some(v) = optional(bucket, "remaining_fraction") {
                let fraction = v.as_f64().filter(|n| (0.0..=1.0).contains(n))?;
                Some((fraction * 10000.0).round() / 100.0)
            } else {
                None
            };
            if let Some(v) = optional(bucket, "remaining_amount") {
                label.push_str(&format!(" · {} jedn.", v.as_u64()?));
            } else if remaining_percent.is_none() {
                return None;
            }
            let resets_at_ms = match optional(bucket, "reset_time") {
                Some(v) => Some(timestamp(v.as_str()?)?),
                None => None,
            };
            if windows.len() >= MAX_WINDOWS {
                return None;
            }
            windows.push(Window {
                scope: scope.clone(),
                label,
                remaining_percent,
                resets_at_ms,
            });
        }
    }
    (!windows.is_empty()).then_some(windows)
}

fn codex(data: &Value) -> Option<Vec<Window>> {
    let limits = data["rateLimits"].as_object()?;
    let mut windows = Vec::new();
    for (scope, fallback) in [("primary", "główny"), ("secondary", "dodatkowy")] {
        let Some(v) = limits.get(scope).filter(|v| !v.is_null()) else {
            continue;
        };
        let used = v["usedPercent"].as_u64().filter(|&n| n <= 100)?;
        let label = match &v["windowDurationMins"] {
            Value::Null => fallback.into(),
            m => {
                let minutes = m.as_u64().filter(|&n| n > 0)?;
                if minutes % 1440 == 0 {
                    format!("{} dni", minutes / 1440)
                } else if minutes.is_multiple_of(60) {
                    format!("{} h", minutes / 60)
                } else {
                    format!("{minutes} min")
                }
            }
        };
        let resets_at_ms = match &v["resetsAt"] {
            Value::Null => None,
            v => Some(seconds(v)?),
        };
        windows.push(Window {
            scope: scope.into(),
            label,
            remaining_percent: Some((100 - used) as f64),
            resets_at_ms,
        });
    }
    (!windows.is_empty()).then_some(windows)
}

// Never reap the leader before killing its group: its PID pins the group ID.
pub(super) struct ChildGroup(Child);

impl Drop for ChildGroup {
    fn drop(&mut self) {
        self.0.stdin.take();
        self.signal(libc::SIGKILL);
        let _ = self.0.wait();
    }
}

impl ChildGroup {
    pub(super) fn group(&self) -> libc::pid_t {
        self.0.id() as libc::pid_t
    }

    pub(super) fn spawn(cmd: &mut Command) -> io::Result<Self> {
        cmd.process_group(0).spawn().map(Self)
    }

    pub(super) fn signal(&self, signal: libc::c_int) {
        unsafe {
            libc::kill(-self.group(), signal);
        }
    }

    pub(super) fn exited(&self) -> io::Result<Option<libc::siginfo_t>> {
        self.status(libc::WEXITED)
    }

    pub(super) fn terminal_status(&self) -> io::Result<Option<libc::siginfo_t>> {
        self.status(libc::WEXITED | libc::WSTOPPED)
    }

    fn status(&self, events: libc::c_int) -> io::Result<Option<libc::siginfo_t>> {
        let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        let flags = events | libc::WNOHANG | libc::WNOWAIT;
        if unsafe { libc::waitid(libc::P_PID, self.0.id() as libc::id_t, &mut info, flags) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                return Ok(None);
            }
            return Err(error);
        }
        Ok((unsafe { info.si_pid() } != 0).then_some(info))
    }

    fn start(cmd: &mut Command, budget: Budget) -> Result<(Self, BufReader<Output>)> {
        budget.check()?;
        let mut child = Self::spawn(cmd.stdout(Stdio::piped()).stderr(Stdio::null()))?;
        let reader = BufReader::new(Output {
            pipe: child.0.stdout.take().context("missing stdout")?,
            budget,
            remaining: MAX_BYTES,
        });
        Ok((child, reader))
    }

    fn finish(&mut self, budget: Budget, server: bool) -> Result<()> {
        self.0.stdin.take();
        let grace = Instant::now() + Duration::from_millis(150);
        loop {
            budget.check()?;
            if let Some(info) = self.exited()? {
                ensure!(
                    info.si_code == libc::CLD_EXITED && unsafe { info.si_status() } == 0,
                    "CLI failed"
                );
                return Ok(());
            }
            // An app-server can stay alive after a complete reply and stdin EOF.
            if server && Instant::now() >= grace {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

struct Output {
    pipe: ChildStdout,
    budget: Budget,
    remaining: usize,
}

impl Read for Output {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut fd = libc::pollfd {
            fd: self.pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            self.budget.check()?;
            match unsafe { libc::poll(&mut fd, 1, 50) } {
                -1 => return Err(io::Error::last_os_error()),
                0 => continue,
                _ => break,
            }
        }
        let n = self.pipe.read(buf)?;
        self.remaining = self
            .remaining
            .checked_sub(n)
            .ok_or(io::ErrorKind::FileTooLarge)?;
        Ok(n)
    }
}

fn reply(reader: &mut impl BufRead, id: u64) -> Result<Value> {
    loop {
        let mut line = String::new();
        ensure!(reader.read_line(&mut line)? > 0, "app-server closed");
        ensure!(
            line.ends_with('\n'),
            io::Error::from(io::ErrorKind::InvalidData)
        );
        let msg: Value = serde_json::from_str(&line)?;
        ensure!(msg.get("error").is_none(), "app-server error");
        if msg.get("id").is_none() && msg["method"].is_string() && msg.get("result").is_none() {
            continue;
        }
        ensure!(
            msg["id"] == id && msg.get("method").is_none() && msg["result"].is_object(),
            io::Error::from(io::ErrorKind::InvalidData)
        );
        return Ok(msg);
    }
}

pub(super) fn read_catalog(cmd: &mut Command, timeout: Duration) -> Result<Vec<u8>> {
    // A detached catalog refresh deliberately outlives its launching parent.
    capture(
        cmd,
        Budget {
            deadline: Instant::now() + timeout,
            parent: None,
        },
    )
}

fn capture(cmd: &mut Command, budget: Budget) -> Result<Vec<u8>> {
    let (mut child, mut reader) = ChildGroup::start(cmd.stdin(Stdio::null()), budget)?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    child.finish(budget, false)?;
    Ok(bytes)
}

fn fetch(backend: &str, budget: Budget) -> Result<Vec<Window>> {
    let mut cmd = Command::new(backend);
    for key in [
        "PARLEY_SELF",
        "PARLEY_DIR",
        "PARLEY_RUN",
        "PARLEY_PROJECT",
        "PARLEY_LAUNCH",
        "PARLEY_WAKE",
        "PARLEY_COORDINATOR",
        "PARLEY_PENDING_REQUESTS",
        "PARLEY_HOOK_SESSION",
        "PARLEY_HOOK_BINDING",
        "PARLEY_LOG",
        "PARLEY_WORKER",
    ] {
        cmd.env_remove(key);
    }
    if backend == "agy" {
        let bytes = capture(cmd.args(["usage", "--json"]), budget)?;
        let data: Value = serde_json::from_slice(&bytes)?;
        ensure!(
            data["error"].is_null() && optional(&data, "status").is_none_or(|s| s == "SUCCESS"),
            "usage failed"
        );
        return agy(&data).context(io::Error::from(io::ErrorKind::InvalidData));
    }
    cmd.arg("app-server").stdin(Stdio::piped());
    let (mut child, mut reader) = ChildGroup::start(&mut cmd, budget)?;
    let input = child.0.stdin.as_mut().context("missing stdin")?;
    let mut send = |msg: Value| writeln!(input, "{msg}");
    let info = json!({"name":"parley","version":env!("CARGO_PKG_VERSION")});
    send(json!({"id":1,"method":"initialize","params":{"clientInfo":info}}))?;
    reply(&mut reader, 1)?;
    send(json!({"method":"initialized"}))?;
    send(
        json!({"id":2,"method":"account/rateLimits/read","params":{"excludeResetCreditDetails":true}}),
    )?;
    let windows = codex(&reply(&mut reader, 2)?["result"])
        .context(io::Error::from(io::ErrorKind::InvalidData))?;
    child.finish(budget, true)?;
    Ok(windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixteen_percent_warns_with_four_hours_left_but_not_ten_minutes() {
        let end = 4_102_444_800_000;
        let early = end - 4 * 3_600_000;
        let late = end - 10 * 60_000;
        for mut w in [
            agy(
                &json!({"groups":[{"buckets":[{"window":"5h","remaining_fraction":0.16,
                "remaining_amount":17,"reset_time":"2100-01-01T00:00:00Z"}]}]}),
            )
            .unwrap()
            .remove(0),
            codex(&json!({"rateLimits":{"primary":{"usedPercent":84,
                "windowDurationMins":300,"resetsAt":end/1000}}}))
            .unwrap()
            .remove(0),
            claude(&json!({"rateLimitType":"five_hour","status":"allowed",
                "utilization":0.84,"resetsAt":end/1000}))
            .remove(0),
        ] {
            assert!(w.is_low(early));
            assert!(!w.is_low(late));
            w.remaining_percent = Some(20.);
            assert!(w.is_low(early));
            w.remaining_percent = Some(20.01);
            assert!(!w.is_low(early));
            w.resets_at_ms = None;
            w.remaining_percent = Some(16.);
            assert!(!w.is_low(early));
            w.remaining_percent = Some(10.);
            assert!(w.is_low(early));
        }
    }

    #[test]
    fn the_urgent_window_wins_and_renews_independently() {
        let at = 1_798_400_000_000;
        let end = at + 240 * 60_000;
        let mut p = Record {
            windows: claude(&json!({"unifiedWindows":{
                "seven_day":{"utilization":0.88,"resetsAt":at/1000+600},
                "five_hour":{"utilization":0.84,"resetsAt":end/1000}
            }})),
            read_at_ms: Some(at),
            ..Default::default()
        }
        .provider("claude", "test", at);
        let mut events = Events::default();
        let mut w = low(&p, at).unwrap().clone();
        assert_eq!(w.scope, "five_hour");
        assert!(alert(&mut events, &p, &w, at, &[]));
        w.resets_at_ms = Some(end + 1_000);
        assert!(!alert(&mut events, &p, &w, at, &[]));
        w.resets_at_ms = Some(end + 300 * 60_000);
        assert!(alert(&mut events, &p, &w, end, &[]));
        assert_eq!(events.pending.len(), 2);
        p.status = Status::Stale;
        let late = end - 600_000;
        assert_eq!(p.summary(late)["status"], "low");
        assert_eq!(p.summary(late)["age_s"], (late - at) / 1000);
        p.windows
            .iter_mut()
            .find(|w| w.scope == "five_hour")
            .unwrap()
            .remaining_percent = Some(0.);
        assert_eq!(p.summary(late)["status"], "exhausted");
        assert!(low(&p, end).is_none());
        assert_eq!(p.summary(end)["status"], "stale");
    }

    #[test]
    fn claude_overage_and_rejection_are_exhausted_limits() {
        for info in [
            json!({"unifiedWindows":{"seven_day":{"utilization":1.12}}}),
            json!({"status":"rejected","rateLimitType":"seven_day","utilization":0.65}),
            json!({"status":"rejected","rateLimitType":"seven_day","unifiedWindows":{
                "five_hour":{"utilization":0.5},"seven_day":{"utilization":0.65}}}),
            json!({"status":"rejected","rateLimitType":"seven_day","unifiedWindows":{
                "five_hour":{"utilization":0.5}}}),
        ] {
            let windows = claude(&info);
            assert!(
                windows
                    .iter()
                    .any(|w| w.scope == "seven_day" && w.remaining_percent == Some(0.0)),
                "{info}"
            );
            if !info["unifiedWindows"]["five_hour"].is_null() {
                assert_eq!(windows.len(), 2);
                assert_eq!(windows[0].remaining_percent, Some(50.0));
            }
        }
    }

    #[test]
    fn claude_optional_nulls_are_absent() {
        let windows = claude(&json!({"unifiedWindows":{
            "five_hour":{"utilization":0.95,"status":null,"resetsAt":null},
            "seven_day":{"utilization":null,"resetsAt":1798830000}
        }}));
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].remaining_percent, Some(5.0));
        assert_eq!(windows[1].remaining_percent, None);
        assert_eq!(windows[1].resets_at_ms, Some(1798830000000));
        let old = claude(
            &json!({"unifiedWindows":null,"status":"rejected","resetsAt":null,"utilization":null}),
        );
        assert_eq!(old[0].remaining_percent, Some(0.0));
    }

    #[test]
    fn partial_updates_do_not_imply_weekly_recovery() {
        let mut record = Record::default();
        let start = 1_798_400_000_000;
        record.merge_claude(
            claude(&json!({"unifiedWindows":{
                "seven_day":{"utilization":0.98,"resetsAt":1798830000}
            }})),
            start,
        );
        record.merge_claude(
            claude(&json!({"unifiedWindows":{
                "five_hour":{"utilization":0.2}
            }})),
            start + INTERVAL_MS,
        );
        let p = record.provider("claude", "rate_limit_event", start + INTERVAL_MS);
        assert_eq!(p.windows.len(), 2);
        assert_eq!(p.windows[0].remaining_percent, Some(2.0));
        assert_eq!(p.windows[1].remaining_percent, Some(80.0));
        assert!(p.status == Status::Stale);
        assert_eq!(p.read_at_ms, Some(start));
        assert_eq!(low(&p, start + INTERVAL_MS).unwrap().scope, "seven_day");
    }

    #[test]
    fn reset_time_uses_days_hours_and_minutes() {
        for (min, expected) in [
            (8988, "6 dni 5 godz."),
            (1440, "1 dzień"),
            (90, "1 godz. 30 min"),
            (60, "1 godz."),
            (5, "5 min"),
        ] {
            assert_eq!(reset_in(min * 60_000), expected);
        }
        assert_eq!(reset_in(1), "1 min");
    }

    #[test]
    fn claude_windows_have_independent_utilization_and_expiry() {
        let start = 1_798_400_000_000;
        let info = json!({
            "status":"allowed","resetsAt":1798406400,"rateLimitType":"five_hour",
            "overageStatus":"rejected","isUsingOverage":false,
            "unifiedWindows":{
                "five_hour":{"utilization":0.07,"resetsAt":1798406400,"status":"allowed"},
                "seven_day":{"utilization":0.06,"resetsAt":1798830000,"status":"allowed"},
                "PRIVATE":{"utilization":0.99,"status":"allowed"}
            },
            "usageScopes":{"id":"PRIVATE"}
        });
        let mut record = Record::default();
        record.merge_claude(claude(&info), start);
        assert_eq!(record.windows.len(), 2);
        assert_eq!(record.windows[0].remaining_percent, Some(93.0));
        assert_eq!(record.windows[1].remaining_percent, Some(94.0));
        assert_eq!(record.windows[0].resets_at_ms, Some(1798406400000));
        assert_eq!(record.windows[1].resets_at_ms, Some(1798830000000));
        let partial = json!({"unifiedWindows":{
            "five_hour":{"utilization":0.999,"status":"allowed_warning"},
            "seven_day":{"utilization":-0.1,"status":"allowed"}
        }});
        record.merge_claude(claude(&partial), start + 60_000);
        record.merge_claude(claude(&info), start - 1);
        assert_eq!(record.windows[0].remaining_percent, Some(0.1));
        assert_eq!(record.windows[0].resets_at_ms, Some(1798406400000));
        assert_eq!(record.windows[1].remaining_percent, Some(94.0));
        let saved = serde_json::to_string(&record).unwrap();
        assert!(!saved.contains("PRIVATE") && !saved.contains("usageScopes"));
        let p = record.provider("claude", "rate_limit_event", start + INTERVAL_MS);
        assert_eq!(p.windows.len(), 1);
        assert_eq!(low(&p, start + INTERVAL_MS).unwrap().scope, "five_hour");
    }
}
