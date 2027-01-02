//! Paths stay local. Only a verified basename, key and public presence reach MCP.
use super::{Db, Value, bidi_control, json, links, monitor, project_key, projects, session};
use crate::team::journal;
use anyhow::{Context, Result, bail, ensure};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

pub(super) const MISSING: &str = "Project unavailable. Ask the user to start Parley there without --private or run parley requests link DIRECTORY in their terminal. If an older Parley session is already running there, it must be restarted.";
#[derive(PartialEq)]
pub(super) struct Project {
    pub key: String,
    pub name: String,
    // A legacy link can have a verified key but no recoverable path.
    path: Option<PathBuf>,
}

impl Project {
    pub fn open(path: &Path) -> Result<Self> {
        let path = path.canonicalize().context("project unavailable")?;
        let meta = path.metadata()?;
        ensure!(
            meta.is_dir() && meta.uid() == unsafe { libc::geteuid() },
            "project unavailable"
        );
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid project name")?;
        ensure!(
            !name.chars().any(|c| c.is_control() || bidi_control(c)),
            "invalid project name"
        );
        Ok(Self {
            key: monitor::path_key(&path),
            name: name.into(),
            path: Some(path),
        })
    }

    pub fn path(&self) -> Result<&Path> {
        self.path.as_deref().context(MISSING)
    }

    pub fn current() -> Result<Self> {
        Self::open(Path::new("."))
    }

    pub fn discoverable(&self) -> Result<bool> {
        Ok(!Exclusions::new()?.excludes(self.path()?))
    }
}

// Use the same exclusions for new registrations and historical imports.
// An explicit terminal link remains scoped to its two endpoints.
struct Exclusions {
    home: PathBuf,
    temp: Option<PathBuf>,
    state: Vec<PathBuf>,
}

impl Exclusions {
    fn new() -> Result<Self> {
        let home = fs::canonicalize(std::env::var_os("HOME").context("missing HOME")?)?;
        // The CLI catalog also resolves nonempty relative overrides from cwd.
        let custom = [
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "GROK_HOME",
            "PARLEY_GROK_SOURCE",
        ]
        .into_iter()
        .filter_map(std::env::var_os)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
        let state = [
            ".local/state/parley",
            ".config/parley",
            ".codex",
            ".claude",
            ".grok",
        ]
        .iter()
        .map(|p| home.join(p))
        .chain(custom)
        .map(|p| p.canonicalize().unwrap_or(p))
        // A setting that covers HOME must not hide every project.
        .filter(|p| !home.starts_with(p))
        .collect();
        Ok(Self {
            home,
            temp: std::env::temp_dir().canonicalize().ok(),
            state,
        })
    }

    fn excludes(&self, path: &Path) -> bool {
        !path.is_absolute()
            || path.parent().is_none()
            || path == self.home
            || self.temp.as_ref().is_some_and(|p| path.starts_with(p))
            || self.state.iter().any(|p| path.starts_with(p))
            || [
                "/tmp",
                "/private/tmp",
                "/var/tmp",
                "/private/var/tmp",
                "/private/var/folders",
            ]
            .iter()
            .any(|p| path.starts_with(p))
    }
}

// One atomic record per public project, including launches without a saved
// native session. No team identifier, activity or work data in this index.
pub(in crate::team) fn remember_project() -> Result<()> {
    let me = Project::current()?;
    if !me.discoverable()? {
        return Ok(());
    }
    let dir = session::private_dir("request-projects")?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut file, me.path()?)?;
    file.persist(dir.join(me.key))?;
    Ok(())
}

pub(super) type Catalog = BTreeMap<String, Project>;

pub(super) fn discover(me: &str, rescan: bool) -> Result<Catalog> {
    // Historical records predate the atomic registration files. Scan once
    // per server and again for names or unknown keys, since a running older
    // version writes nothing else. New launches appear in request-projects.
    static HISTORY: Mutex<Option<BTreeSet<PathBuf>>> = Mutex::new(None);
    let mut paths = {
        let mut history = HISTORY.lock().unwrap_or_else(PoisonError::into_inner);
        if rescan || history.is_none() {
            history
                .get_or_insert_default()
                .extend(monitor::public_project_paths());
        }
        history.clone().unwrap_or_default()
    };
    for entry in fs::read_dir(session::private_dir("request-projects")?)?.flatten() {
        let key = entry.file_name();
        if key.to_str().is_some_and(project_key)
            && let Ok(file) = journal::open(&entry.path(), false)
            && let Ok(path) = serde_json::from_reader::<_, PathBuf>(file)
            && key == monitor::path_key(&path).as_str()
        {
            paths.insert(path);
        }
    }
    let exclusions = Exclusions::new()?;
    let mut known = Catalog::new();
    for path in paths {
        if !exclusions.excludes(&path)
            && let Ok(p) = Project::open(&path)
            && p.path.as_ref() == Some(&path)
            && p.key != me
        {
            known.insert(p.key.clone(), p);
        }
    }
    Ok(known)
}

pub(super) fn has_table(db: &Db, table: &str) -> Result<bool> {
    match db
        .rows(
            "SELECT type FROM sqlite_master WHERE name=? COLLATE NOCASE",
            &[table],
        )?
        .first()
        .map(String::as_str)
    {
        None => Ok(false),
        Some("table") => Ok(true),
        _ => bail!("invalid requests schema"),
    }
}

// 1.0.x persisted only a canonical basename and key. For common relative
// links, compare the key *before* touching any candidate on disk. A matching
// path that disappeared or became a symlink is no longer a valid endpoint.
fn legacy(key: &str, name: &str, cwd: &Path) -> Option<Project> {
    let name = if name.is_empty()
        || name.contains('/')
        || matches!(name, "." | "..")
        || name.chars().any(|c| c.is_control() || bidi_control(c))
    {
        key
    } else {
        name
    };
    for base in cwd.ancestors() {
        let path = base.join(name);
        if monitor::path_key(&path) == key {
            return Project::open(&path)
                .ok()
                .filter(|p| p.key == key && p.path.as_ref() == Some(&path));
        }
    }
    // Preserve the address and access to previous work. A new send still
    // needs a verified directory from a public launch or terminal link.
    Some(Project {
        key: key.into(),
        name: name.into(),
        path: None,
    })
}

// Only the linked party may use a manually supplied address. Track those
// separately so a racing unlink cannot turn one into a new automatic link.
pub(super) fn include_manual(db: &Db, me: &str, known: &mut Catalog) -> Result<BTreeSet<String>> {
    let mut manual_only = BTreeSet::new();
    let paths = if has_table(db, "link_paths")? {
        "(SELECT CASE WHEN a=?1 THEN bpath ELSE apath END FROM link_paths WHERE link=links.id)"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT json_array(CASE WHEN a=?1 THEN b ELSE a END,
        CASE WHEN a=?1 THEN bname ELSE aname END, {paths}) FROM links WHERE a=?1 OR b=?1"
    );
    let cwd = std::env::current_dir()?.canonicalize()?;
    for row in super::rows(db, &sql, &[me])? {
        let key = row[0].as_str().context("invalid link")?;
        if !project_key(key) || key == me || known.contains_key(key) {
            continue;
        }
        let project = match row[2].as_str() {
            Some(path) => Project::open(Path::new(path))
                .ok()
                .filter(|p| p.key == key && p.path.as_deref() == Some(Path::new(path))),
            None => legacy(key, row[1].as_str().context("invalid link")?, &cwd),
        };
        if let Some(p) = project {
            manual_only.insert(p.key.clone());
            known.insert(p.key.clone(), p);
        }
    }
    Ok(manual_only)
}

pub(super) fn resolve<'a>(known: &'a Catalog, address: &str) -> Result<&'a Project> {
    if let Some(p) = known.get(address) {
        return Ok(p);
    }
    // A stale project key must never be redirected to a namesake.
    ensure!(!project_key(address), MISSING);
    let mut matches = known.values().filter(|p| p.name == address);
    let first = matches.next().context(MISSING)?;
    if let Some(second) = matches.next() {
        let options: Vec<_> = [first, second]
            .into_iter()
            .chain(matches)
            .take(PAGE_SIZE)
            .map(summary)
            .collect();
        bail!(
            "Ambiguous project. Ask for a key. Matches (up to {PAGE_SIZE}) {}",
            json!(options)
        );
    }
    Ok(first)
}

const PAGE_SIZE: usize = 10;

fn summary(p: &Project) -> Value {
    json!({"key":p.key,"name":p.name,"active":monitor::public_session_active(&p.key)})
}

pub(super) fn page(result: &mut Value, known: &Catalog, linked: &BTreeSet<String>, cursor: &str) {
    let mut projects = vec![];
    let mut available = vec![];
    let mut rest = known.values().filter(|p| p.key.as_str() > cursor);
    let mut last = "";
    for p in rest.by_ref().take(PAGE_SIZE) {
        last = &p.key;
        if linked.contains(&p.key) {
            projects.push(summary(p));
        } else {
            available.push(summary(p));
        }
    }
    result["projects"] = json!(projects);
    result["available"] = json!(available);
    let remaining = rest.count();
    result["projects_remaining"] = json!(remaining);
    if remaining > 0 {
        result["next_project_after"] = json!(last);
    }
}

pub(super) fn cli_list(db: &Db, me: &str, terminal: bool) -> Result<Vec<Value>> {
    let mut known = discover(me, false)?;
    include_manual(db, me, &mut known)?;
    let mut result = Vec::new();
    for mut item in projects(db, me)? {
        // Keep links to removed directories: unlink needs their keys.
        let path = known
            .remove(item["key"].as_str().unwrap_or_default())
            .and_then(|p| p.path);
        item["linked"] = json!(true);
        item["available"] = json!(path.is_some());
        if terminal && let Some(path) = path {
            item["path"] = json!(path);
        }
        result.push(item);
    }
    for p in known.values() {
        let mut item = json!({"key":p.key,"name":p.name,"linked":false,
            "blocked":links::project_blocked(db,&p.key)?,
            "pair_blocked":links::pair_blocked(db,me,&p.key)?});
        if terminal && let Some(path) = &p.path {
            item["path"] = json!(path);
        }
        result.push(item);
    }
    Ok(result)
}
