//! Read-only monitor. One atomic snapshot per team process, outside the repo.
//! Separate Rex panes need only share a working directory, not a socket or TTY.
mod agy;
mod pages;
mod ui;
use super::{Job, Usage};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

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
    #[serde(skip)]
    turns: VecDeque<super::journal::TurnStats>,
    pub model: Option<String>,
    pub effort: Option<String>,
    // A single JSONL read can include several model switches.
    #[serde(skip)]
    pub reports: Vec<(Option<String>, Option<String>)>,
    #[serde(skip)]
    pub(super) dirty: bool,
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
        Self {
            file: None,
            task: label(task, 1200),
            start,
            end: None,
            last: start,
            events: VecDeque::from([(start, "start procesu".into())]),
            tools: 0,
            started_ms,
            samples: VecDeque::new(),
            turns: VecDeque::new(),
            usage: None,
            model: None,
            effort: None,
            reports: Vec::new(),
            dirty: true,
        }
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
        let text = label(what, 220);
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
    let mut hash = DefaultHasher::new();
    path.canonicalize()?.hash(&mut hash);
    Ok(format!("{:016x}", hash.finish()))
}

pub(super) fn directory() -> Result<PathBuf> {
    // TMPDIR may be different in Codex and Rex. Refuse symlinks or shared dirs.
    let uid = unsafe { libc::geteuid() };
    let path = PathBuf::from(format!("/tmp/parley-team-{uid}-{}", project_key()?));
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&path)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "unsafe monitor directory"
    );
    Ok(path)
}

#[derive(Deserialize)]
struct Entry {
    usage: Option<Usage>,
    info: Value,
    activity: Activity,
}

#[derive(Deserialize)]
struct Snapshot {
    #[serde(default)]
    shared: bool,
    #[serde(default)]
    id: String,
    usage: Option<Usage>,
    pid: u32,
    root: String,
    start: u64,
    agents: Vec<Entry>,
}

fn fill_history(boards: &mut [Snapshot], log: &mut super::journal::WorkLog) {
    for board in boards {
        if let Some(times) = log.times(&board.id) {
            for j in &mut board.agents {
                if let Some(work) = times.get(j.field("name")) {
                    if j.info["work_ms"].is_null() {
                        j.info["work_ms"] = work.ms.into();
                    }
                    j.activity.turns.clone_from(&work.turns);
                }
            }
        }
    }
}

// Keep TUI selection, scrolling and --once in the same depth-first order.
fn tree(jobs: &[Job], parent: Option<&str>, indent: &str, rows: &mut Vec<Value>) {
    let mut siblings = jobs
        .iter()
        .filter(|j| j.profile.parent.as_deref() == parent)
        .peekable();
    while let Some(j) = siblings.next() {
        let last = siblings.peek().is_none();
        let mut info = j.info.clone();
        info["indent"] = serde_json::json!(indent);
        info["last"] = serde_json::json!(last);
        rows.push(serde_json::json!({"info":info,"activity":j.activity,"usage":j.usage()}));
        tree(
            jobs,
            Some(&j.profile.name),
            &format!("{indent}{}", if last { "  " } else { "│ " }),
            rows,
        );
    }
}

pub(super) struct Publisher {
    path: PathBuf,
    root: &'static str,
    start: u64,
    last_count: Option<usize>,
    last_id: String,
}

impl Publisher {
    pub fn new(root: &'static str) -> Result<Self> {
        let path = directory()?.join(format!("{}.json", std::process::id()));
        Ok(Self {
            path,
            root,
            start: now(),
            last_count: None,
            last_id: String::new(),
        })
    }

    pub fn update(&mut self, jobs: &mut [Job], usage: Option<Usage>, id: &str) -> Result<()> {
        if self.last_id == id
            && self.last_count == Some(jobs.len())
            && !jobs.iter().any(|j| j.activity.dirty)
        {
            return Ok(());
        }
        let mut agents = vec![];
        tree(jobs, None, "", &mut agents);
        let mut file = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(
            &mut file,
            &serde_json::json!({
                "id":id,"shared":std::env::var("PARLEY_RUN").as_deref()==Ok(id),"usage":usage,"pid":std::process::id(),"root":self.root,"start":self.start,"agents":agents
            }),
        )?;
        file.flush()?;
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

fn read() -> Result<Vec<Snapshot>> {
    let mut all = vec![];
    for f in fs::read_dir(directory()?)?.flatten() {
        let path = f.path();
        if path.extension().is_none_or(|s| s != "json") {
            continue;
        }
        let Some(pid) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|p| *p > 0)
        else {
            continue;
        };
        if unsafe { libc::kill(pid, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            let _ = fs::remove_file(&path);
            continue;
        }
        if let Ok(bytes) = fs::read(&path)
            && let Ok(mut board) = serde_json::from_slice::<Snapshot>(&bytes)
            && board.pid == pid as u32
        {
            if board.id.is_empty() {
                board.id = pid.to_string();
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
    fn filter(&self, boards: &mut Vec<Snapshot>) {
        if let Scope::Id(id) = self {
            boards.retain(|s| &s.id == id);
        }
    }
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    let mut scope = Scope::Pick;
    let mut once = false;
    let mut owner = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--once" if !once => once = true,
            "--all" if matches!(scope, Scope::Pick) => scope = Scope::All,
            "--owner" if owner.is_none() => {
                owner = args
                    .next()
                    .and_then(|v| v.parse::<i32>().ok())
                    .filter(|p| *p > 0);
                ensure!(owner.is_some(), "invalid owner");
            }
            id if matches!(scope, Scope::Pick) && super::session::valid_id(id) => {
                scope = Scope::Id(id.to_owned())
            }
            _ => anyhow::bail!("usage: parley monitor [id|--all] [--once]"),
        }
    }
    ensure!(
        owner.is_none() || matches!(scope, Scope::Id(_)),
        "missing monitor ID"
    );
    ui::run(once, scope, owner)
}

// A deliberately narrow projection. The human-facing board also has task text,
// approval prompts and tool descriptions that must never go to other teams.
pub(super) fn presence() -> Result<Vec<Value>> {
    use serde_json::json;
    let mut list = vec![];
    for s in read()?
        .into_iter()
        .filter(|s| s.shared && super::session::valid_id(&s.id))
    {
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
