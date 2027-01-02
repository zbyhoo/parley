//! Cross-project index for the human monitor. Keep agent details out of
//! the index, including its caches, filters and non-interactive output.
mod agents;
mod content;
mod metrics;
pub(super) use agents::{Agent, Origin};
pub(super) use agents::{Roster, Source};
pub(super) use content::Content;
mod database;
use super::{path_key, runtime};
use crate::team::{journal, session::valid_id};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Catalog {
    logs: HashMap<PathBuf, (Stamp, Log)>,
    live_logs: HashMap<PathBuf, (u64, journal::ServerVersions)>,
    live_run_versions: HashMap<(String, String, u64, u32), String>,
    teams: HashMap<PathBuf, (Stamp, Saved, u64)>,
}

#[derive(Default)]
pub(super) struct Page {
    pub rows: Vec<Row>,
    pub incomplete: bool,
}

#[derive(Default)]
pub(super) struct Row {
    pub key: String,
    pub project: String,
    pub id: String,
    pub host: &'static str,
    pub source: &'static str,
    pub parley_version: Option<String>,
    pub start: u64,
    pub updated: u64,
    pub agents: Option<usize>,
    pub turns: usize,
    pub failures: usize,
    pub live: bool,
    // Source identities only. Revalidate on open, including after a refresh.
    boards: Vec<(u64, u32)>,
    live_boards: Vec<(u64, u32, Option<String>)>,
    saved: Vec<(String, Stamp)>,
    log_stamp: Option<Stamp>,
    private: bool,
    /// A running server too old to say whether the session is private.
    unverified: bool,
    closed: bool,
}

impl Row {
    pub fn same_archive(&self, previous: &Self) -> bool {
        !self.live
            && !previous.live
            && self.key == previous.key
            && self.id == previous.id
            && self.private == previous.private
            && self.saved == previous.saved
            && self.log_stamp == previous.log_stamp
            && (self.log_stamp.is_some() || !self.saved.is_empty())
    }

    /// Whether a plain list may name the session. Private ones are only in the
    /// terminal of the owner.
    pub fn listed(&self) -> bool {
        !(self.private || self.unverified)
    }

    pub fn status(&self) -> &'static str {
        if self.live {
            "active"
        } else if self.closed {
            "team_closed"
        } else {
            "unknown"
        }
    }

    pub fn matches_project(&self, query: &str) -> bool {
        self.project.to_lowercase().contains(query)
            || (query.len() >= 8 && self.key.starts_with(query))
    }

    pub fn summary(&self) -> &'static str {
        if self.live || self.closed {
            self.status()
        } else {
            self.state()
        }
    }

    pub fn state(&self) -> &'static str {
        if self.live {
            "aktywna"
        } else if self.closed {
            "zamknięta"
        } else {
            "niepotwierdzona"
        }
    }

    fn time(&mut self, start: u64, updated: u64) {
        if start > 0 && (self.start == 0 || start < self.start) {
            self.start = start;
        }
        self.updated = self.updated.max(updated);
    }
}

/// Processes of 1.x that ran without a chat. They can outlive an upgrade, and
/// not all of them said that they were private.
pub(super) fn retired(root: &str) -> bool {
    matches!(root, "service-codex" | "Parley · usługa" | "Harmonogram")
}

fn host(s: &str) -> &'static str {
    match s {
        "codex" | "Codex · MCP" => "codex",
        "claude" | "Claude Code · MCP" => "claude",
        "grok" | "Grok Build · MCP" => "grok",
        "pi" | "Pi · MCP" | "Demo · Pi" => "pi",
        _ => "—",
    }
}

#[derive(Default)]
struct Index {
    rows: BTreeMap<(String, String), Row>,
    names: HashMap<String, String>,
    aliases: HashMap<(String, String), Option<String>>,
    incomplete: bool,
}

impl Index {
    // A native session mentioned by multiple teams must remain separate.
    fn alias(&mut self, key: &str, native: &str, id: &str) {
        let entry = self
            .aliases
            .entry((key.into(), native.into()))
            .or_insert_with(|| Some(id.into()));
        if entry.as_deref() != Some(id) {
            *entry = None;
            self.incomplete = true;
        }
    }

    fn project(&mut self, path: &Path) -> String {
        // Stored cwd values were canonical at launch. Never visit them.
        let key = path_key(path);
        if let Some(name) = path.file_name() {
            self.names
                .insert(key.clone(), super::label(&name.to_string_lossy(), 100));
        }
        key
    }

    fn row(&mut self, key: &str, id: &str) -> &mut Row {
        self.rows
            .entry((key.into(), id.into()))
            .or_insert_with(|| Row {
                key: key.into(),
                id: id.into(),
                host: "—",
                source: "sesja",
                ..Row::default()
            })
    }

    fn live(&mut self, key: &str, dir: &Path) -> Result<()> {
        if !private_dir(dir)? {
            return Ok(());
        }
        for item in fs::read_dir(dir)?.flatten() {
            let path = item.path();
            let marker = path.extension().is_some_and(|s| s == "host");
            if !marker && path.extension().is_none_or(|s| s != "json") {
                continue;
            }
            if !super::process::candidate(&path) {
                continue;
            }
            let Ok(file) = super::open_snapshot(&path) else {
                self.incomplete |= fs::symlink_metadata(&path).is_ok();
                continue;
            };
            let Ok(board) = serde_json::from_reader::<_, Board>(BufReader::new(&file)) else {
                self.incomplete = true;
                continue;
            };
            if !super::process::matches(&path, board.pid, board.start) || retired(&board.root) {
                continue;
            }
            if let Some(ref name) = board.project
                && !name.contains('/')
            {
                self.names
                    .entry(key.into())
                    .or_insert_with(|| super::label(name, 100));
            }
            let id = board.session();
            if !valid_id(&id) {
                continue;
            }
            let r = self.row(key, &id);
            r.live = true;
            match board.private {
                Some(private) => r.private |= private,
                None => r.unverified = true,
            }
            r.source = match board.root.as_str() {
                "Demo · Pi" => "demo",
                _ => "interaktywna",
            };
            r.host = host(&board.root);
            if !marker {
                r.boards.push((board.start, board.pid));
                r.agents = r.agents.max(board.agents.map(|a| a.len()));
                let ver = journal::parse_version(board.parley_version.as_deref());
                r.live_boards.push((board.start, board.pid, ver));
            }
            r.time(board.start * 1000, modified(&file));
        }
        Ok(())
    }

    fn saved(
        &mut self,
        dir: &Path,
        cache: &mut HashMap<PathBuf, (Stamp, Saved, u64)>,
    ) -> Result<()> {
        if !private_dir(dir)? {
            return Ok(());
        }
        let mut old = std::mem::take(cache);
        for entry in fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|s| s != "json") {
                continue;
            }
            let Ok(m) = fs::symlink_metadata(&path) else {
                self.incomplete = true;
                continue;
            };
            let signature = stamp(&m);
            let (s, ms) = if let Some((_, s, ms)) = old
                .remove(&path)
                .filter(|(stamp, _, _)| *stamp == signature)
            {
                (s, ms)
            } else if let Ok(file) = super::open_snapshot(&path)
                && let Ok(s) = serde_json::from_reader::<_, Saved>(BufReader::new(&file))
                && file.metadata().is_ok_and(|m| stamp(&m) == signature)
            {
                (s, modified(&file))
            } else {
                self.incomplete = true;
                continue;
            };
            if s.version != 1 || !s.cwd.is_absolute() || path.file_stem() != Some(s.id.as_ref()) {
                continue;
            }
            let key = self.project(&s.cwd);
            let id = s
                .parley_id
                .clone()
                .or_else(|| {
                    self.aliases
                        .get(&(key.clone(), s.id.clone()))
                        .cloned()
                        .flatten()
                })
                .unwrap_or_else(|| format!("legacy-{}", path_key(Path::new(&s.id))));
            if !valid_id(&id) {
                continue;
            }
            let r = self.row(&key, &id);
            if r.source == "sesja" {
                r.source = "zapis";
            }
            if r.host == "—" {
                r.host = host(&s.coordinator);
            }
            r.time(0, ms);
            r.private |= s.private.unwrap_or_default();
            r.saved.push((s.id.clone(), signature));
            cache.insert(path, (signature, s, ms));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Board<A = serde::de::IgnoredAny> {
    id: Option<String>,
    pid: u32,
    start: u64,
    root: String,
    project: Option<String>,
    #[serde(default)]
    parley_version: Option<String>,
    agents: Option<Vec<A>>,
    /// None from a server too old to tell.
    private: Option<bool>,
}

impl<A> Board<A> {
    fn session(&self) -> String {
        self.id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| format!("pid-{}", self.pid))
    }
}

#[derive(Deserialize)]
struct Saved {
    private: Option<bool>,
    version: u8,
    cwd: PathBuf,
    id: String,
    parley_id: Option<String>,
    #[serde(default)]
    coordinator: String,
}

// Request discovery needs a verifiable cwd. Journal and monitor labels alone
// are insufficient. Never infer public visibility from a missing privacy flag.
pub(in crate::team) fn public_project_paths() -> Vec<PathBuf> {
    let Ok(Some(root)) = state() else {
        return vec![];
    };
    let mut paths = Vec::new();
    let teams = root.join("teams");
    if private_dir(&teams).unwrap_or(false)
        && let Ok(entries) = fs::read_dir(teams)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|s| s == "json")
                && let Ok(file) = super::open_snapshot(&path)
                && let Ok(saved) = serde_json::from_reader::<_, Saved>(BufReader::new(file))
                && saved.version == 1
                && saved.private == Some(false)
                && valid_id(&saved.id)
                && path.file_stem() == Some(saved.id.as_ref())
                && saved.cwd.is_absolute()
            {
                paths.push(saved.cwd);
            }
        }
    }
    paths
}

pub(in crate::team) fn public_session_active(key: &str) -> bool {
    #[derive(Deserialize)]
    struct Presence {
        pid: u32,
        start: u64,
        id: Option<String>,
        private: bool,
        shared: Option<bool>,
        root: String,
    }
    let Ok(dir) = runtime(key) else { return false };
    if !private_dir(&dir).unwrap_or(false) {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        let marker = path.extension().is_some_and(|s| s == "host");
        if (marker || path.extension().is_some_and(|s| s == "json"))
            && super::process::candidate(&path)
            && let Ok(file) = super::open_snapshot(&path)
            && let Ok(p) = serde_json::from_reader::<_, Presence>(BufReader::new(file))
            && !p.private
            && super::process::matches(&path, p.pid, p.start)
        {
            if marker {
                (crate::team::launcher::HOSTS.contains(&p.root.as_str())
                    || p.root == crate::team::grok::BACKEND)
                    && p.shared.unwrap_or_else(|| {
                        p.id.as_deref()
                            .is_some_and(|id| crate::team::requests::registered_owner(key, id))
                    })
            } else {
                p.shared == Some(true)
                    && matches!(
                        p.root.as_str(),
                        "Codex · MCP" | "Claude Code · MCP" | "Grok Build · MCP" | "Pi · MCP"
                    )
            }
        } else {
            false
        }
    })
}

pub(super) fn private_dir(path: &Path) -> Result<bool> {
    let m = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        m => m?,
    };
    ensure!(
        m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "unsafe directory"
    );
    Ok(true)
}

pub(in crate::team) fn existing_log_file(key: &str, id: &str) -> Option<PathBuf> {
    if !valid_id(id) || !project_key(key) {
        return None;
    }
    let logs = state().ok()??.join("logs");
    if !private_dir(&logs).ok()? {
        return None;
    }
    let project = logs.join(key);
    if !private_dir(&project).ok()? {
        return None;
    }
    Some(project.join(format!("{id}.jsonl")))
}

pub(in crate::team) fn existing_project_dir(kind: &str) -> Option<PathBuf> {
    let folder = state().ok()??.join(kind);
    if !private_dir(&folder).ok()? {
        return None;
    }
    let project = folder.join(super::project_key().ok()?);
    private_dir(&project).ok()?.then_some(project)
}

fn state() -> Result<Option<PathBuf>> {
    let mut path = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    ensure!(path.is_absolute(), "HOME");
    // User-owned XDG parents may be group-writable under umask 002.
    for part in [".local", "state", "parley"] {
        path.push(part);
        let m = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            m => m?,
        };
        ensure!(
            m.is_dir()
                && m.uid() == unsafe { libc::geteuid() }
                && (part != "parley" || m.mode() & 0o022 == 0),
            "unsafe state"
        );
    }
    Ok(Some(path))
}

fn project_key(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn live_keys() -> Result<Vec<String>> {
    // Limit discovery to explicit worktrees in isolated environments. This
    // never redirects the publisher.
    if let Some(dirs) = std::env::var_os("PARLEY_MONITOR_DIRS") {
        return Ok(std::env::split_paths(&dirs)
            .filter(|p| p.is_absolute())
            .filter_map(|p| super::key_for(&p).ok())
            .collect());
    }
    runtime_keys(&super::runtime_root()?)
}

fn runtime_keys(root: &Path) -> Result<Vec<String>> {
    let prefix = format!("parley-team-{}-", unsafe { libc::geteuid() });
    Ok(fs::read_dir(root)?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let k = name.to_str()?.strip_prefix(&prefix)?;
            project_key(k).then(|| k.to_owned())
        })
        .collect())
}

fn modified(file: &File) -> u64 {
    file.metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |t| t.as_millis() as u64)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp(u64, u64, u64, i64, i64, i64, i64);
fn stamp(m: &fs::Metadata) -> Stamp {
    Stamp(
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}

#[derive(Default)]
struct Log {
    start: u64,
    updated: u64,
    host: &'static str,
    native: Option<String>,
    versions: journal::ServerVersions,
    private: bool,
    closed: bool,
    turns: usize,
    failures: usize,
    partial: bool,
}

#[derive(Deserialize)]
struct Event {
    team_id: Option<String>,
    coordinator: Option<String>,
    coordinator_session_id: Option<String>,
    parley_version: Option<String>,
    server_pid: Option<u32>,
    /// Missing in journals of earlier versions.
    #[serde(default)]
    private: bool,
    event: String,
    status: Option<String>,
    ts_ms: Option<u64>,
}

fn read_log(file: File, id: &str) -> Result<Log> {
    let mut log = Log {
        host: "—",
        ..Log::default()
    };
    let mut any = false;
    for line in BufReader::new(&file).split(b'\n') {
        let line = line?;
        if line.is_empty() {
            continue;
        }
        let Ok(ev) = serde_json::from_slice::<Event>(&line) else {
            log.partial = true;
            continue;
        };
        if ev.team_id.as_ref().is_some_and(|s| s != id) {
            continue;
        }
        any = true;
        if let Some(ts) = ev.ts_ms {
            if log.start == 0 {
                log.start = ts;
            }
            log.updated = ts;
        }
        if let Some(cli) = ev.coordinator {
            log.host = host(&cli);
        }
        if ev.coordinator_session_id.is_some() {
            log.native = ev.coordinator_session_id;
        }
        log.versions.observe(
            id,
            ev.team_id.as_deref(),
            Some(ev.event.as_str()),
            ev.server_pid,
            ev.ts_ms,
            ev.parley_version.as_deref(),
        );
        log.private |= ev.private;
        match ev.event.as_str() {
            "team_closed" => log.closed = true,
            "team_started" | "team_resumed" => log.closed = false,
            "turn_finished" => {
                log.turns += 1;
                if ev.status.as_deref().is_some_and(|s| s != "done") {
                    log.failures += 1;
                }
            }
            _ => {}
        }
    }
    ensure!(any, "empty log");
    if log.updated == 0 {
        log.updated = modified(&file);
    }
    Ok(log)
}

impl Catalog {
    fn resolve_live_version(&mut self, row: &Row, allow_logs: bool) -> Option<String> {
        // `live_boards` is sorted by `(start, pid)` ascending; check newest server first.
        for &(start, pid, ref snapshot_ver) in row.live_boards.iter().rev() {
            if let Some(ver) = snapshot_ver {
                return Some(ver.clone());
            }
            let run_key = (row.key.clone(), row.id.clone(), start, pid);
            if let Some(ver) = self.live_run_versions.get(&run_key) {
                return Some(ver.clone());
            }
            if !allow_logs {
                continue;
            }
            let Some(path) = existing_log_file(&row.key, &row.id) else {
                continue;
            };
            let since_ms = super::process::live_since_ms(pid, start);
            if let Some((_, log)) = self.logs.get(&path)
                && let Some(ver) = log.versions.for_live(pid, since_ms)
            {
                let ver = ver.to_owned();
                self.live_run_versions.insert(run_key, ver.clone());
                return Some(ver);
            }
            if let Some(ver) = self.tail_live_log_version(&path, &row.id, pid, since_ms) {
                self.live_run_versions.insert(run_key, ver.clone());
                return Some(ver);
            }
        }
        None
    }

    fn tail_live_log_version(
        &mut self,
        path: &Path,
        id: &str,
        pid: u32,
        since_ms: u64,
    ) -> Option<String> {
        let file = journal::open(path, false).ok()?;
        let size = file.metadata().ok()?.len();
        let (offset, versions) = self.live_logs.entry(path.to_path_buf()).or_default();
        if size < *offset {
            *versions = journal::ServerVersions::default();
            *offset = 0;
        }
        if size != *offset {
            let mut reader = BufReader::new(file);
            reader.seek(SeekFrom::Start(*offset)).ok()?;
            journal::read_versions(reader, offset, id, versions);
        }
        versions.for_live(pid, since_ms).map(str::to_owned)
    }

    fn logs(&mut self, index: &mut Index, dir: &Path) -> Result<()> {
        if !private_dir(dir)? {
            return Ok(());
        }
        let mut old = std::mem::take(&mut self.logs);
        for project in fs::read_dir(dir)?.flatten() {
            let Ok(key) = project.file_name().into_string() else {
                continue;
            };
            if !project_key(&key) {
                continue;
            }
            let path = project.path();
            if !private_dir(&path).unwrap_or(false) {
                continue;
            }
            let Ok(entries) = fs::read_dir(path) else {
                index.incomplete = true;
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|s| s != "jsonl") {
                    continue;
                }
                let Some(id) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| valid_id(s))
                else {
                    continue;
                };
                let Ok(m) = fs::symlink_metadata(&path) else {
                    continue;
                };
                let signature = stamp(&m);
                let log = if let Some((_, log)) = old.remove(&path).filter(|(s, _)| *s == signature)
                {
                    log
                } else if let Ok(log) = journal::open(&path, false).and_then(|f| read_log(f, id)) {
                    log
                } else {
                    index.incomplete = true;
                    continue;
                };
                if let Some(native) = &log.native {
                    index.alias(&key, native, id);
                }
                index.incomplete |= log.partial;
                let r = index.row(&key, id);
                r.source = "dziennik";
                r.log_stamp = Some(signature);
                r.private |= log.private;
                r.closed = log.closed;
                r.host = log.host;
                r.parley_version = log.versions.latest().map(str::to_owned);
                r.turns = log.turns;
                r.failures = log.failures;
                r.time(log.start, log.updated);
                self.logs.insert(path, (signature, log));
            }
        }
        Ok(())
    }

    pub fn read(&mut self, history: bool, project: &str) -> Page {
        let mut index = Index::default();
        if let Ok(cwd) = std::env::current_dir().and_then(|p| p.canonicalize()) {
            index.project(&cwd);
        }
        let state_root = state();
        match &state_root {
            Ok(Some(root)) => {
                if history && self.logs(&mut index, &root.join("logs")).is_err() {
                    index.incomplete = true;
                }
                if history && index.saved(&root.join("teams"), &mut self.teams).is_err() {
                    index.incomplete = true;
                }
            }
            Err(_) => index.incomplete = true,
            _ => {}
        }
        match live_keys() {
            Ok(keys) => {
                for key in keys.into_iter().collect::<std::collections::BTreeSet<_>>() {
                    if runtime(&key)
                        .and_then(|dir| index.live(&key, &dir))
                        .is_err()
                    {
                        index.incomplete = true;
                    }
                }
            }
            Err(_) => index.incomplete = true,
        }
        let allow_logs = std::env::var("PARLEY_LOG").as_deref() != Ok("0");
        let mut counts = HashMap::new();
        for name in index.names.values() {
            *counts.entry(name).or_insert(0) += 1;
        }
        let query = project.to_lowercase();
        let mut rows: Vec<_> = index
            .rows
            .into_values()
            .filter(|r| history || r.live)
            .filter_map(|mut row| {
                row.boards.sort_unstable();
                row.live_boards.sort_unstable();
                if row.project.is_empty() {
                    row.project = index.names.get(&row.key).cloned().unwrap_or_default();
                }
                if !row.matches_project(&query) {
                    return None;
                }
                if row.live {
                    row.parley_version = self.resolve_live_version(&row, allow_logs);
                }
                if counts.get(&row.project).copied().unwrap_or_default() > 1 {
                    row.project = format!("{} · {}", &row.key[..6], row.project);
                }
                Some(row)
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.updated));
        Page {
            rows,
            incomplete: index.incomplete,
        }
    }
}

#[test]
fn plain_list_skips_private_and_unknown_sessions() {
    for (private, unverified, expected) in [
        (false, false, true),
        (true, false, false),
        (false, true, false),
    ] {
        let row = Row {
            private,
            unverified,
            ..Row::default()
        };
        assert_eq!(row.listed(), expected);
    }
}

#[test]
fn runtime_discovery_rejects_stale_and_unsafe_snapshots_without_removing_them() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let uid = unsafe { libc::geteuid() };
    let pid = std::process::id();
    let key = "1234567890abcdef";
    let dir = temp.path().join(format!("parley-team-{uid}-{key}"));
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    for other in [
        format!("parley-team-{}-{key}", uid + 1),
        format!("parley-team-{uid}-bad"),
    ] {
        fs::create_dir(temp.path().join(other)).unwrap();
    }
    assert_eq!(runtime_keys(temp.path()).unwrap(), [key]);
    let file = dir.join(format!("{pid}.json"));
    let write = |start: u64, id: &str| {
        let board = serde_json::json!({"root":"Codex · MCP","start":start,"pid":pid,"id":id,
            "agents":[{"activity":{"task":"CANARY"}}]});
        fs::write(&file, board.to_string()).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    };
    let mut index = Index::default();
    write(1, "stale");
    index.live(key, &dir).unwrap();
    assert!(index.rows.is_empty() && file.exists());
    write(super::now(), "");
    index.live(key, &dir).unwrap();
    let r = index.rows.values().next().unwrap();
    assert_eq!(r.id, format!("pid-{pid}"));
    assert_eq!(r.agents, Some(1));
    // It does not say whether it is private.
    assert!(r.unverified && !r.listed());
    let marker = dir.join(format!("{pid}.host"));
    fs::rename(&file, &marker).unwrap();
    symlink(&marker, &file).unwrap();
    let mut index = Index::default();
    index.live(key, &dir).unwrap();
    assert!(index.rows.values().next().unwrap().agents.is_none());
    assert!(file.is_symlink());
}

#[test]
fn grok_screen_global_host_mapping() {
    assert_eq!(host("grok"), "grok");
    assert_eq!(host(crate::team::grok::LABEL), "grok");
    assert_eq!(host("unknown"), "—");
}

#[test]
fn read_log_tracks_resumed_version_and_ignores_user_handling() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("team1.jsonl");
    let data = concat!(
        r#"{"team_id":"team1","event":"team_started","parley_version":"2.8.1","server_pid":101,"ts_ms":1000500}"#,
        "\n",
        r#"{"team_id":"team1","event":"user_handling","parley_version":"2.9.0","stage":"final","ts_ms":2000000}"#,
        "\n",
        r#"{"team_id":"other","event":"team_started","parley_version":"9.9.9","server_pid":101,"ts_ms":5000000}"#,
        "\n",
        r#"{"team_id":"team1","event":"team_resumed","parley_version":"2.9.0","server_pid":202,"ts_ms":3000200}"#,
        "\n",
        r#"{"team_id":"team1","event":"user_handling","parley_version":"2.9.1","stage":"final","ts_ms":4000000}"#,
        "\n",
    );
    fs::write(&path, data).unwrap();
    let log = read_log(File::open(&path).unwrap(), "team1").unwrap();
    assert_eq!(log.versions.latest(), Some("2.9.0"));
    assert_eq!(log.versions.for_live(101, 1_000_000), Some("2.8.1"));
    // Reused PID 101 started much later must not inherit the old run's version.
    assert_eq!(log.versions.for_live(101, 90_000_000), None);
    // Current 2.9.0 run matches when ts_ms >= since_ms.
    assert_eq!(log.versions.for_live(202, 3_000_000), Some("2.9.0"));
    assert_eq!(log.versions.for_live(303, 3_000_000), None);
}

#[test]
fn host_marker_never_supplies_version_and_multi_server_order_is_deterministic() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let pid = std::process::id();
    let key = "1234567890abcdef";
    let dir = temp.path().join(key);
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();

    let host_file = dir.join(format!("{pid}.host"));
    let host_json = serde_json::json!({
        "root": "claude",
        "start": super::now(),
        "pid": pid,
        "id": "teamhost1",
        "private": false,
        "parley_version": "2.9.0"
    });
    fs::write(&host_file, host_json.to_string()).unwrap();
    fs::set_permissions(&host_file, fs::Permissions::from_mode(0o600)).unwrap();

    let mut index = Index::default();
    index.live(key, &dir).unwrap();
    let r = index.rows.values().next().unwrap();
    assert!(r.live_boards.is_empty());
    let mut catalog = Catalog::default();
    assert_eq!(catalog.resolve_live_version(r, false), None);

    // Multiple servers for the same ID: newest (start, pid) wins regardless of insertion order.
    let mut row_a = Row {
        key: key.into(),
        id: "sameid".into(),
        live: true,
        live_boards: vec![
            (1000, 10, Some("2.8.1".into())),
            (2000, 20, Some("2.9.0".into())),
        ],
        ..Row::default()
    };
    let mut row_b = Row {
        live_boards: vec![
            (2000, 20, Some("2.9.0".into())),
            (1000, 10, Some("2.8.1".into())),
        ],
        ..Row::default()
    };
    row_a.live_boards.sort_unstable();
    row_b.live_boards.sort_unstable();
    assert_eq!(
        catalog.resolve_live_version(&row_a, false).as_deref(),
        Some("2.9.0")
    );
    assert_eq!(
        catalog.resolve_live_version(&row_b, false).as_deref(),
        Some("2.9.0")
    );
}

#[test]
fn live_log_version_tails_incrementally_and_caches_only_resolved_runs() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("team1.jsonl");
    let first = concat!(
        r#"{"team_id":"team1","event":"team_started","parley_version":"2.8.1","server_pid":100,"ts_ms":1000500}"#,
        "\n"
    );
    fs::write(&path, first).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    let mut catalog = Catalog::default();
    // Run (pid=200, since_ms=2_000_000) has not logged yet -> None, must not be permanently cached.
    assert_eq!(
        catalog.tail_live_log_version(&path, "team1", 200, 2_000_000),
        None
    );
    assert_eq!(catalog.live_logs[&path].0, first.len() as u64);

    // Server later appends team_resumed -> incremental tail picks it up immediately.
    let second = concat!(
        r#"{"team_id":"team1","event":"team_resumed","parley_version":"2.9.0","server_pid":200,"ts_ms":2000250}"#,
        "\n"
    );
    let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(second.as_bytes()).unwrap();
    drop(f);

    assert_eq!(
        catalog
            .tail_live_log_version(&path, "team1", 200, 2_000_000)
            .as_deref(),
        Some("2.9.0")
    );
    assert_eq!(
        catalog.live_logs[&path].0,
        (first.len() + second.len()) as u64
    );

    // Once stored in live_run_versions, resolve_live_version serves from cache without reading disk.
    let row = Row {
        key: "1234567890abcdef".into(),
        id: "team1".into(),
        live: true,
        live_boards: vec![(2000, 200, None)],
        ..Row::default()
    };
    catalog
        .live_run_versions
        .insert((row.key.clone(), row.id.clone(), 2000, 200), "2.9.0".into());
    assert_eq!(
        catalog.resolve_live_version(&row, false).as_deref(),
        Some("2.9.0")
    );
}

#[test]
fn private_dir_rejects_group_writable_project_log_directory() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("1234567890abcdef");
    fs::create_dir(&project).unwrap();
    fs::set_permissions(&project, fs::Permissions::from_mode(0o770)).unwrap();
    assert!(private_dir(&project).is_err());
    fs::set_permissions(&project, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(private_dir(&project).unwrap());
}

#[test]
fn parked_conversation_keeps_version_and_pre_birth_pid_gives_unknown() {
    use std::os::unix::fs::PermissionsExt;
    let pid = std::process::id();
    let born_ms = super::process::started_ms(pid).expect("current process birth time");
    let temp = tempfile::tempdir().unwrap();

    // Case 1: Parked/restored conversation (hide() -> show()):
    // team_started occurred right after process birth, while recreated Publisher has a much later start.
    let parked_path = temp.path().join("parked1.jsonl");
    let parked_ts = born_ms.saturating_add(1);
    let later_snapshot_start = born_ms / 1000 + 600;
    let parked_row = format!(
        r#"{{"team_id":"parked1","event":"team_started","parley_version":"2.9.0","server_pid":{pid},"ts_ms":{parked_ts}}}"#
    ) + "\n";
    fs::write(&parked_path, &parked_row).unwrap();
    fs::set_permissions(&parked_path, fs::Permissions::from_mode(0o600)).unwrap();

    let since_ms = super::process::live_since_ms(pid, later_snapshot_start);
    assert!(since_ms <= parked_ts && parked_ts < later_snapshot_start * 1000);

    // Global view path:
    let mut catalog = Catalog::default();
    assert_eq!(
        catalog
            .tail_live_log_version(&parked_path, "parked1", pid, since_ms)
            .as_deref(),
        Some("2.9.0")
    );
    // Team view path (WorkLog / ServerVersions):
    let mut team_versions = journal::ServerVersions::default();
    let mut pos = 0;
    journal::read_versions(
        parked_row.as_bytes(),
        &mut pos,
        "parked1",
        &mut team_versions,
    );
    assert_eq!(team_versions.for_live(pid, since_ms), Some("2.9.0"));

    // Case 2: Reused PID from before this process was born -> None (`?`) in both views.
    let reused_path = temp.path().join("reused1.jsonl");
    let pre_birth_ts = born_ms.saturating_sub(5_000);
    let reused_row = format!(
        r#"{{"team_id":"reused1","event":"team_started","parley_version":"2.8.1","server_pid":{pid},"ts_ms":{pre_birth_ts}}}"#
    ) + "\n";
    fs::write(&reused_path, &reused_row).unwrap();
    fs::set_permissions(&reused_path, fs::Permissions::from_mode(0o600)).unwrap();

    let since_birth = super::process::live_since_ms(pid, born_ms / 1000);
    assert_eq!(
        catalog.tail_live_log_version(&reused_path, "reused1", pid, since_birth),
        None
    );
    let mut team_reused = journal::ServerVersions::default();
    let mut pos = 0;
    journal::read_versions(reused_row.as_bytes(), &mut pos, "reused1", &mut team_reused);
    assert_eq!(team_reused.for_live(pid, since_birth), None);
}
