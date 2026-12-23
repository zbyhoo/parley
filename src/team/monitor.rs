//! Read-only monitor. One atomic snapshot per team process, outside the repo.
//! Separate Rex panes need only share a working directory, not a socket or TTY.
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
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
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

#[derive(Serialize, Deserialize)]
pub(super) struct Activity {
    task: String,
    start: u64,
    end: Option<u64>,
    last: u64,
    events: VecDeque<(u64, String)>,
    #[serde(default)]
    pub usage: Option<Usage>,
    pub tools: u32,
    pub model: Option<String>,
    pub effort: Option<String>,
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
        let start = now();
        Self {
            task: label(task, 1200),
            start,
            end: None,
            last: start,
            events: VecDeque::from([(start, "start procesu".into())]),
            tools: 0,
            usage: None,
            model: None,
            effort: None,
            dirty: true,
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

fn directory() -> Result<PathBuf> {
    // TMPDIR may be different in Codex and Rex. Refuse symlinks or shared dirs.
    let uid = unsafe { libc::geteuid() };
    let mut hash = DefaultHasher::new();
    std::env::current_dir()?.canonicalize()?.hash(&mut hash);
    let path = PathBuf::from(format!("/tmp/parley-team-{uid}-{:016x}", hash.finish()));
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
    usage: Option<Usage>,
    pid: u32,
    root: String,
    start: u64,
    agents: Vec<Entry>,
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
}

impl Publisher {
    pub fn new(root: &'static str) -> Result<Self> {
        let path = directory()?.join(format!("{}.json", std::process::id()));
        Ok(Self {
            path,
            root,
            start: now(),
            last_count: None,
        })
    }

    pub fn update(&mut self, jobs: &mut [Job], usage: Option<Usage>) -> Result<()> {
        if self.last_count == Some(jobs.len()) && !jobs.iter().any(|j| j.activity.dirty) {
            return Ok(());
        }
        let mut agents = vec![];
        tree(jobs, None, "", &mut agents);
        let mut file = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(
            &mut file,
            &serde_json::json!({
                "usage":usage,"pid":std::process::id(),"root":self.root,"start":self.start,"agents":agents
            }),
        )?;
        file.flush()?;
        file.persist(&self.path)?;
        self.last_count = Some(jobs.len());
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
            && let Ok(board) = serde_json::from_slice::<Snapshot>(&bytes)
        {
            all.push(board);
        }
    }
    all.sort_by_key(|s| (s.start, s.pid));
    Ok(all)
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    ensure!(
        args.is_empty() || args == ["--once"],
        "usage: parley monitor [--once]"
    );
    ui::run(!args.is_empty())
}
