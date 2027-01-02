//! Read-only monitor. One atomic snapshot per team process, outside the repo.
//! Only the global interactive drilldown also requests volatile operations.
mod agy;
mod global;

mod live;
pub(super) use global::{
    existing_log_file, existing_project_dir, public_project_paths, public_session_active,
};
pub(super) mod process;
mod pulse;
mod scene;
pub(super) mod trace;
mod ui;
use super::{Job, Usage, diagnostics, session};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
pub(super) use ui::sessions;

fn effort_label<'a>(
    backend: &str,
    model: &'a str,
    reported: Option<&'a str>,
    selected: Option<&'a str>,
    supported: Option<bool>,
) -> &'a str {
    reported
        .or_else(|| {
            if backend == "agy" {
                super::agent::agy_effort(model)
            } else {
                None
            }
        })
        .or(selected)
        .unwrap_or(if supported == Some(false) {
            "brak"
        } else {
            "nieustalony"
        })
}

/// Warnings past their thresholds, the same in both monitors. Empty if none.
fn warning(repeats: usize, silent_ms: u64) -> String {
    let mut found = vec![];
    if repeats > 0 {
        found.push(format!("możliwa pętla ×{repeats}"));
    }
    if silent_ms > 0 {
        found.push(format!("cisza {} min", silent_ms / 60_000));
    }
    if found.is_empty() {
        String::new()
    } else {
        format!("⚠ {}", found.join(" · "))
    }
}

fn now() -> u64 {
    now_ms() / 1000
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn label(text: &str, limit: usize) -> String {
    let mut t = text
        .chars()
        .filter(|c| !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(limit + 1)
        .collect::<String>();
    if t.chars().count() > limit {
        t.pop();
        t.push('…');
    }
    t.trim().into()
}

const SAMPLE_SECONDS: u64 = 5;

// Cumulative counters at the last update of each occupied interval.
// Tool activity never advances the timestamp of a CLI usage report.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Sample {
    bucket: u64,
    tools: u32,
    report_ms: u64,
    total: u64,
    output: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Activity {
    #[serde(skip)]
    pub trace: trace::Trace,
    #[serde(skip)]
    pulse: pulse::Pulse,
    #[serde(skip)]
    preview_task: String,
    #[serde(skip)]
    prior_deltas: VecDeque<(u64, Option<u64>)>,
    #[serde(default)]
    pub file: Option<String>,
    task: String,
    start: u64,
    end: Option<u64>,
    last: u64,
    events: VecDeque<(u64, String)>,
    #[serde(default)]
    pub usage: Option<Usage>,
    pub tools: u32,
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    samples: VecDeque<Sample>,
    #[serde(skip)]
    started_ms: u64,
    pub model: Option<String>,
    pub effort: Option<String>,
    // A single JSONL read can include several model switches.
    #[serde(skip)]
    pub reports: Vec<(Option<String>, Option<String>)>,
    // Drain every occurrence into the journal, independently of MCP notification deduplication.
    #[serde(skip)]
    pub denials: Vec<String>,
    #[serde(skip)]
    pub(super) dirty: bool,
    /// Whole minutes of a silence past its threshold, as last published.
    #[serde(skip)]
    silent_minutes: u64,
}

fn sample_deltas(
    samples: impl Iterator<Item = Sample>,
) -> impl Iterator<Item = (u64, Option<u64>)> {
    let mut prev = Sample::default();
    samples.filter_map(move |s| {
        let report = s.report_ms != 0 && (prev.report_ms != s.report_ms || prev.total != s.total);
        let delta = s.total.checked_sub(prev.total);
        prev = s;
        report.then_some((s.bucket, delta))
    })
}

impl Activity {
    pub fn idle() -> Self {
        let mut a = Self::new("");
        a.events = VecDeque::from([(a.start, "czeka na zadanie".into())]);
        a
    }

    pub fn current(&self) -> &str {
        self.events.back().map(|(_, s)| s.as_str()).unwrap_or("—")
    }

    pub fn new(task: &str) -> Self {
        let started_ms = now_ms();
        let start = started_ms / 1000;
        let preview_task = trace::clean(task);
        Self {
            trace: Default::default(),
            pulse: Default::default(),
            task: label(&preview_task, 1200),
            preview_task,
            prior_deltas: Default::default(),
            file: None,
            start,
            end: None,
            last: start,
            events: VecDeque::from([(start, "start procesu".into())]),
            tools: 0,
            started_ms,
            samples: VecDeque::new(),
            usage: None,
            model: None,
            effort: None,
            reports: Vec::new(),
            denials: Vec::new(),
            dirty: true,
            silent_minutes: 0,
        }
    }

    // Transfer only numeric deltas, once, at a real turn boundary. A tool-only
    // sample copies report_ms and must not manufacture a token observation.
    pub fn next_turn(&mut self, task: &str) {
        let mut next = Self::new(task);
        let cutoff = (next.start / SAMPLE_SECONDS).saturating_sub(11);
        let mut prior = std::mem::take(&mut self.prior_deltas);
        prior.retain(|(bucket, _)| *bucket >= cutoff);
        for (bucket, delta) in sample_deltas(self.samples.iter().copied()) {
            if bucket < cutoff {
                continue;
            }
            if let Some((b, current)) = prior.back_mut()
                && *b == bucket
            {
                *current = current.zip(delta).map(|(a, b)| a.saturating_add(b));
            } else {
                prior.push_back((bucket, delta));
            }
        }
        next.prior_deltas = prior;
        next.pulse = std::mem::take(&mut self.pulse);
        *self = next;
    }

    /// Work reported by the CLI: new tool calls and written characters.
    pub fn worked(&mut self, tools: u32, chars: usize) {
        self.pulse.add(tools, chars);
    }

    pub fn sample(&mut self, usage_changed: bool) {
        self.sample_at(now_ms(), usage_changed);
    }

    fn sample_at(&mut self, ms: u64, usage_changed: bool) {
        let mut sample = self.samples.back().copied().unwrap_or_default();
        let bucket = (ms / 1000 / SAMPLE_SECONDS).max(sample.bucket);
        if sample.bucket == bucket {
            self.samples.pop_back();
        }
        sample.bucket = bucket;
        sample.tools = self.tools;
        if usage_changed && let Some(u) = self.usage {
            self.last = ms / 1000;
            sample.report_ms = ms.saturating_sub(self.started_ms).max(1);
            sample.total = u.total;
            sample.output = u.output;
        }
        self.samples.push_back(sample);
        // Keep one preceding observation to calculate the first visible delta.
        while self.samples.len() > 1 && self.samples[1].bucket + 60 <= bucket {
            self.samples.pop_front();
        }
        self.dirty = true;
    }

    pub fn report(&mut self, model: Option<&str>, effort: Option<&str>) {
        let mut changed = false;
        for (field, raw) in [(&mut self.model, model), (&mut self.effort, effort)] {
            if let Some(raw) = raw {
                let value = label(raw, 200);
                if !value.is_empty() && field.as_ref() != Some(&value) {
                    *field = Some(value);
                    changed = true;
                }
            }
        }
        if changed {
            self.dirty = true;
            self.reports.push((self.model.clone(), self.effort.clone()));
        }
    }

    pub fn note(&mut self, what: &str) {
        let t = now();
        let text = label(&trace::strip(what), 220);
        if self.events.back().is_none_or(|(_, last)| last != &text) {
            if self.events.len() == 24 {
                self.events.pop_front();
            }
            self.events.push_back((t, text));
            self.dirty = true;
        }
        self.dirty |= self.last != t;
        self.last = t;
    }

    pub fn finish(&mut self, status: &str, error: &str) {
        self.end = Some(now());
        self.note(match status {
            "done" => "wynik gotowy",
            "stopped" => "zatrzymany",
            "timeout" => "limit czasu",
            _ => error,
        });
        self.dirty = true;
    }
}

pub(super) fn project_key() -> Result<String> {
    key_for(&std::env::current_dir()?)
}
pub(super) fn key_for(path: &std::path::Path) -> Result<String> {
    Ok(path_key(&path.canonicalize()?))
}

pub(super) fn path_key(path: &std::path::Path) -> String {
    let mut hash = DefaultHasher::new();
    path.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

#[cfg(test)]
#[path = "../../tests/common/runtime.rs"]
mod test_runtime;

#[cfg(test)]
pub(super) fn test_env() -> [(&'static str, PathBuf); 1] {
    [("TEST_PARLEY_RUNTIME", runtime_root().unwrap())]
}

fn runtime_root() -> Result<PathBuf> {
    if let Some(root) = std::env::var_os("TEST_PARLEY_RUNTIME")
        && (cfg!(test)
            || std::env::var_os("HOME")
                .is_some_and(|home| super::test_marker(std::path::Path::new(&home)).is_some()))
    {
        let root = PathBuf::from(root);
        ensure!(
            root.is_absolute() && global::private_dir(&root)?,
            "unsafe test runtime directory"
        );
        return Ok(root);
    }
    #[cfg(test)]
    let root = test_runtime::root();
    // TMPDIR may be different in Codex and Rex.
    #[cfg(not(test))]
    let root = PathBuf::from("/tmp");
    Ok(root)
}

fn runtime(key: &str) -> Result<PathBuf> {
    let uid = unsafe { libc::geteuid() };
    Ok(runtime_root()?.join(format!("parley-team-{uid}-{key}")))
}

pub(super) fn existing_directory() -> Result<Option<PathBuf>> {
    let path = runtime(&project_key()?)?;
    Ok(global::private_dir(&path)?.then_some(path))
}

fn project_name() -> Option<String> {
    Some(
        std::env::current_dir()
            .ok()?
            .file_name()?
            .to_string_lossy()
            .into(),
    )
}

// exec replaces the launcher, retaining its PID. An abandoned marker is
// never evidence of life by itself, even if the OS reuses that PID.
pub(super) fn host_marker(host: &str, id: &str, private: bool, shared: bool) -> Result<()> {
    let pid = std::process::id();
    let dir = directory()?;
    let file = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(
        &file,
        &serde_json::json!({
            "pid":pid, "id":id, "private":private, "shared":shared, "start":now(), "project":project_name(), "root":host
        }),
    )?;
    file.persist(dir.join(format!("{pid}.host")))?;
    Ok(())
}

pub(super) fn directory() -> Result<PathBuf> {
    directory_for(&project_key()?)
}

pub(super) fn directory_for(key: &str) -> Result<PathBuf> {
    let path = runtime(key)?;
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&path)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    ensure!(global::private_dir(&path)?, "missing monitor directory");
    Ok(path)
}

#[derive(Deserialize)]
struct Entry {
    /// Changes with every new agent of this name.
    #[serde(default)]
    generation: u64,
    usage: Option<Usage>,
    info: Value,
    activity: Activity,
}

impl Entry {
    fn cause(&self) -> Option<&'static str> {
        matches!(self.field("status"), "failed" | "timeout")
            .then(|| diagnostics::cause(self.field("code")))
            .flatten()
    }

    /// Show the cause instead of the raw CLI error, which ends the activity.
    /// Servers of earlier versions do not publish the code.
    fn explain(&mut self) {
        let Some(cause) = self.cause() else { return };
        let text = match self.info["exit_code"].as_i64() {
            Some(n) if self.field("code") == "exit_nonzero" => format!("{cause} (kod {n})"),
            _ => cause.into(),
        };
        let last = self.activity.last;
        self.activity.events.pop_back();
        self.activity.events.push_back((last, text));
    }

    /// Repetition and silence of a running agent, without any tool data.
    fn alert(&self, t: u64, closed: bool) -> String {
        if closed || !self.running() {
            return String::new();
        }
        let times = self.info["repeated_at"].as_array().into_iter().flatten();
        let times: Vec<_> = times.filter_map(Value::as_u64).collect();
        // The clock of the view has whole seconds.
        let repeats = trace::repeats(&times, t * 1000 + 999);
        warning(repeats, self.info["silent_ms"].as_u64().unwrap_or_default())
    }
}

#[derive(Deserialize)]
struct Snapshot {
    launch: Option<String>,
    #[serde(default)]
    shared: bool,
    /// None from a server too old to tell.
    private: Option<bool>,
    #[serde(default)]
    id: String,
    #[serde(default)]
    parley_version: Option<String>,
    usage: Option<Usage>,
    pid: u32,
    root: String,
    start: u64,
    agents: Vec<Entry>,
}

impl Snapshot {
    /// Agents and tasks may leave the terminal of the owner.
    fn public(&self) -> bool {
        self.private == Some(false)
    }
}

fn fill_history(boards: &mut [Snapshot], log: &mut super::journal::WorkLog) {
    for board in boards {
        if let Some(team_log) = log.team(&board.id) {
            for j in &mut board.agents {
                if j.info["work_ms"].is_null()
                    && let Some(work) = team_log.times.get(j.field("name"))
                {
                    j.info["work_ms"] = work.ms.into();
                }
            }
            if board.parley_version.is_none() {
                let since_ms = process::live_since_ms(board.pid, board.start);
                board.parley_version = team_log.version(board.pid, since_ms).map(str::to_owned);
            }
        }
    }
}

// Keep cards and --once in the same depth-first order.
fn tree(jobs: &[Job], parent: Option<&str>, indent: &str, rows: &mut Vec<Value>) {
    let mut siblings = jobs
        .iter()
        .filter(|j| j.profile.parent.as_deref() == parent)
        .peekable();
    while let Some(j) = siblings.next() {
        let last = siblings.peek().is_none();
        let mut info = j.selection_info();
        info["indent"] = serde_json::json!(indent);
        info["last"] = serde_json::json!(last);
        let times = j.activity.trace.repeated_at();
        if times.len() >= 4 {
            info["repeated_at"] = serde_json::json!(times);
        }
        if j.activity.silent_minutes > 0 {
            info["silent_ms"] = serde_json::json!(j.activity.silent_minutes * 60_000);
        }
        let mut activity = serde_json::json!(j.activity);
        activity["usage"] = serde_json::json!(j.turn_usage());
        rows.push(serde_json::json!({"info":info,"activity":activity,"usage":j.usage(),"generation":j.generation,"prior_deltas":j.activity.prior_deltas,"repeated_at":times}));
        tree(
            jobs,
            Some(&j.profile.name),
            &format!("{indent}{}", if last { "  " } else { "│ " }),
            rows,
        );
    }
}

pub(super) struct Publisher {
    server: Option<live::Server>,
    path: PathBuf,
    project: Option<String>,
    root: &'static str,
    start: u64,
    last_count: Option<usize>,
    last_id: String,
}

impl Publisher {
    pub fn new(root: &'static str) -> Result<Self> {
        let path = directory()?.join(format!("{}.json", std::process::id()));
        let start = now();
        Ok(Self {
            server: live::Server::bind(&path, start).ok(),
            path,
            project: project_name(),
            root,
            start,
            last_count: None,
            last_id: String::new(),
        })
    }

    pub fn update(&mut self, jobs: &mut [Job], usage: Option<Usage>, id: &str) -> Result<()> {
        // Silence changes nothing else in a job, so it has to ask for a snapshot.
        let ms = now_ms();
        for j in jobs.iter_mut() {
            let m = diagnostics::metrics(j, ms);
            let silent = m.silent_ms.filter(|_| m.stalled()).unwrap_or_default() / 60_000;
            if j.activity.silent_minutes != silent {
                j.activity.silent_minutes = silent;
                j.activity.dirty = true;
            }
            let open = j.activity.trace.open();
            j.activity.pulse.tick(ms, j.running.is_some(), open);
        }
        if let Some(server) = &self.server {
            server.serve(jobs, id, self.start);
        }
        if self.last_id == id
            && self.last_count == Some(jobs.len())
            && !jobs.iter().any(|j| j.activity.dirty)
        {
            return Ok(());
        }
        let mut agents = vec![];
        tree(jobs, None, "", &mut agents);
        let mut file = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        let snapshot = serde_json::json!({
            "project":self.project,"id":id,"launch":super::route::current().ok().flatten().map(|r|r.launch),"private":session::private(),"shared":session::shared(id),
            "parley_version":env!("CARGO_PKG_VERSION"),
            "usage":usage,"pid":std::process::id(),"root":self.root,"start":self.start,"agents":agents
        });
        file.write_all(&serde_json::to_vec(&snapshot)?)?;
        file.persist(&self.path)?;
        self.last_count = Some(jobs.len());
        id.clone_into(&mut self.last_id);
        for j in jobs {
            j.activity.dirty = false;
        }
        Ok(())
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

// An atomic replacement between open and fstat may leave the old file
// with zero links. Reopen the current name once without relaxing checks.
fn open_snapshot(path: &std::path::Path) -> Result<fs::File> {
    super::journal::open(path, false).or_else(|_| super::journal::open(path, false))
}

/// Whether the process that wrote this snapshot or marker still runs.
pub(super) fn process_matches(path: &std::path::Path, pid: u32, start: u64) -> bool {
    process::matches(path, pid, start)
}

fn read() -> Result<Vec<Snapshot>> {
    let mut all = vec![];
    let Some(dir) = existing_directory()? else {
        return Ok(all);
    };
    for f in fs::read_dir(dir)?.flatten() {
        let path = f.path();
        if path.extension().is_none_or(|s| s != "json") {
            continue;
        }
        if process::candidate(&path)
            && let Ok(file) = open_snapshot(&path)
            && let Ok(mut board) =
                serde_json::from_reader::<_, Snapshot>(std::io::BufReader::new(file))
            && process_matches(&path, board.pid, board.start)
            && !global::retired(&board.root)
        {
            if board.id.is_empty() {
                board.id = board.pid.to_string();
            }
            board.parley_version = super::journal::parse_version(board.parley_version.as_deref());
            for j in &mut board.agents {
                j.explain();
                // An older server only strips terminal sequences.
                j.activity.task = trace::clean(&j.activity.task);
            }
            all.push(board);
        }
    }
    all.sort_by_key(|s| (s.start, s.pid));
    Ok(all)
}

enum Scope {
    Pick,
    All,
    Id(String),
}

impl Scope {
    fn has(&self, id: &str) -> bool {
        match self {
            Scope::Id(wanted) => wanted == id,
            _ => true,
        }
    }

    fn filter(&self, boards: &mut Vec<Snapshot>) {
        boards.retain(|s| self.has(&s.id) || s.launch.as_deref().is_some_and(|id| self.has(id)));
    }
}

const HELP: &str = "Nieprawidłowe argumenty. Zobacz parley help monitor";

pub(crate) fn run(args: &[String]) -> Result<()> {
    let mut scope = None;
    let mut once = false;
    let mut history = false;
    let mut project = None;
    let mut owner = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--once" if !once => once = true,
            "--history" if !history => history = true,
            "--project" if project.is_none() => {
                project = args
                    .next()
                    .filter(|v| !v.starts_with('-') && !v.trim().is_empty());
                ensure!(project.is_some(), HELP);
            }
            "--local" if scope.is_none() => scope = Some(Scope::Pick),
            "--all" if scope.is_none() => scope = Some(Scope::All),
            "--owner" if owner.is_none() => {
                owner = args
                    .next()
                    .and_then(|v| v.parse::<i32>().ok())
                    .filter(|p| *p > 0);
                ensure!(owner.is_some(), "invalid owner");
            }
            id if scope.is_none() && super::session::valid_id(id) => {
                scope = Some(Scope::Id(id.to_owned()))
            }
            _ => anyhow::bail!(HELP),
        }
    }
    ensure!(owner.is_none() || matches!(scope, Some(Scope::Id(_))), HELP);
    if let Some(scope) = scope {
        ensure!(!history && project.is_none(), HELP);
        ui::run(once, scope, owner)
    } else {
        ui::overview::run(once, history, project.cloned().unwrap_or_default())
    }
}

// A deliberately narrow projection. The human-facing board also has task text,
// approval prompts and tool descriptions that must never go to other teams.
pub(super) fn presence() -> Result<Vec<Value>> {
    use serde_json::json;
    let mut list = vec![];
    let route = super::route::current()?;
    for s in read()?
        .into_iter()
        .filter(|s| s.shared && s.public() && session::valid_id(&s.id))
    {
        if route
            .as_ref()
            .is_some_and(|r| r.current.id != s.id && r.belongs(&s.id))
        {
            continue;
        }
        let live = super::project::dir()?.join(format!("live-{}.json", s.id));
        let current: Value = fs::read(live)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let agents:Vec<_>=s.agents.iter().map(|a|{
            let p=&a.info;
            json!({"agent":p["name"],"backend":p["backend"],"model":p["model"],"status":p["status"],"file":a.activity.file,"last":a.activity.last})
        }).collect();
        list.push(json!({"team":s.id,"coordinator":s.root,"status":current["status"],"tool":current["tool"],"file":current["file"],"at":current["at"],"agents":agents}));
    }
    Ok(list)
}

pub(super) fn retarget(pid: u32, id: &str, route: &std::path::Path) -> Result<()> {
    let dir = route.parent().context("missing runtime directory")?;
    let path = dir.join(format!("{pid}.host"));
    let mut data: Value = serde_json::from_reader(super::journal::open(&path, false)?)?;
    data["id"] = serde_json::json!(id);
    let file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&file, &data)?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn report(a: &mut Activity, at: u64, total: u64, output: u64) {
        a.usage = Some(Usage {
            total,
            output,
            ..Usage::default()
        });
        a.sample_at(at * 1000, true);
    }

    #[test]
    fn publishing_replaces_the_snapshot_without_changing_open_copies() {
        let dir = tempfile::tempdir().unwrap();
        let mut publisher = Publisher {
            server: None,
            path: dir.path().join("snapshot.json"),
            project: None,
            root: "test",
            start: now(),
            last_count: None,
            last_id: String::new(),
        };
        publisher.update(&mut [], None, "first").unwrap();
        let previous = open_snapshot(&publisher.path).unwrap();
        publisher.update(&mut [], None, "second").unwrap();
        let current = open_snapshot(&publisher.path).unwrap();
        for (file, id) in [(previous, "first"), (current, "second")] {
            assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
            let snapshot: Snapshot = serde_json::from_reader(file).unwrap();
            assert_eq!(snapshot.id, id);
            assert!(snapshot.agents.is_empty());
        }
    }

    #[test]
    fn snapshots_keep_the_last_report_per_interval_and_tool_only_samples() {
        let mut a = Activity::new("test");
        a.started_ms = 100_000;
        report(&mut a, 101, 80, 10);
        report(&mut a, 104, 100, 20);
        a.tools = 2;
        a.sample_at(109000, false);
        report(&mut a, 119, 190, 50);
        let a: Activity = serde_json::from_value(serde_json::to_value(a).unwrap()).unwrap();
        let samples: Vec<_> = a
            .samples
            .iter()
            .map(|s| (s.bucket, s.tools, s.report_ms, s.total, s.output))
            .collect();
        assert_eq!(
            samples,
            [
                (20, 0, 4000, 100, 20),
                (21, 2, 4000, 100, 20),
                (23, 2, 19000, 190, 50)
            ]
        );
        let deltas: Vec<_> = sample_deltas(a.samples.into_iter()).collect();
        assert_eq!(deltas, [(20, Some(100)), (23, Some(90))]);
    }

    #[test]
    fn rolling_window_keeps_a_baseline_and_handles_revised_cli_totals() {
        let mut a = Activity::new("test");
        a.started_ms = 100_000;
        for n in 1..=90 {
            report(&mut a, 100 + 5 * n, n * 10, n);
        }
        assert_eq!(a.samples.len(), 61);
        assert_eq!(
            sample_deltas(a.samples.iter().copied()).nth(1),
            Some((51, Some(10)))
        );
        report(&mut a, 555, 750, 81);
        assert_eq!(a.samples.back().unwrap().total, 750);
        assert_eq!(
            sample_deltas(a.samples.into_iter()).last(),
            Some((111, None))
        );
    }
}
