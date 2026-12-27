//! SQLite is the shared boundary between the daemon, hooks and isolated runners.
//! The event stream contains only opaque identifiers and state transitions.
use super::*;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;

pub fn root() -> Result<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME")?);
    ensure!(home.is_absolute(), "HOME");
    Ok(home.join(".local/state/parley/service"))
}
pub fn dir() -> Result<PathBuf> {
    let d = root()?;
    let m = fs::symlink_metadata(&d)?;
    ensure!(
        m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "Niebezpieczny katalog usługi"
    );
    Ok(d)
}
pub fn file(name: &str) -> Result<File> {
    journal::open(&dir()?.join(name), true)
}
fn database_path() -> Result<PathBuf> {
    let path = dir()?.join("state.sqlite");
    // Closing a second descriptor can release SQLite's process-wide POSIX locks.
    let m = fs::symlink_metadata(&path)?;
    ensure!(
        m.is_file()
            && m.nlink() == 1
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0,
        "unsafe database"
    );
    Ok(path)
}
pub fn reader() -> Result<Db> {
    Db::read_only(&database_path()?, 1000)
}
pub fn database() -> Result<Db> {
    let db = Db::open(&database_path()?, 1000)?;
    db.run("PRAGMA synchronous=FULL", &[])?;
    Ok(db)
}
pub fn init() -> Result<Db> {
    session::private_dir("service")?;
    file("state.sqlite")?;
    let db = database()?;
    ensure!(
        matches!(
            db.rows("PRAGMA user_version", &[])?
                .first()
                .map(String::as_str),
            Some("0" | "1")
        ),
        "Nieznana wersja bazy"
    );
    db.run("PRAGMA journal_mode=WAL", &[])?;
    const SCHEMA: &[&str] = &[
        "CREATE TABLE IF NOT EXISTS jobs(
            id TEXT PRIMARY KEY,team TEXT NOT NULL,status TEXT NOT NULL,updated INTEGER NOT NULL,
            project TEXT,task TEXT,request TEXT,spec TEXT,result TEXT,
            launch TEXT,turn TEXT,closed INTEGER DEFAULT 0,
            UNIQUE(project,task,request), UNIQUE(launch,turn))",
        "CREATE INDEX IF NOT EXISTS pending ON jobs(status)",
        "CREATE INDEX IF NOT EXISTS by_session ON jobs(team)",
        "CREATE TABLE IF NOT EXISTS events(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT NOT NULL,team TEXT NOT NULL,
            status TEXT NOT NULL,ms INTEGER NOT NULL)",
        "CREATE INDEX IF NOT EXISTS by_task ON events(id,seq)",
        "CREATE INDEX IF NOT EXISTS by_team ON events(team,seq)",
        "CREATE TABLE IF NOT EXISTS launches(
            token TEXT PRIMARY KEY,team TEXT,host TEXT,native TEXT,cwd TEXT,
            workers TEXT DEFAULT 'unknown')",
        "CREATE TABLE IF NOT EXISTS consultations(
            id TEXT NOT NULL, server TEXT NOT NULL, state TEXT NOT NULL, PRIMARY KEY(id,server))",
        "PRAGMA user_version=1",
    ];
    db.transaction(|| {
        for sql in SCHEMA {
            db.run(sql, &[])?;
        }
        Ok(())
    })?;
    Ok(db)
}

// Call only inside a transaction. An identical transition is a no-op.
pub fn transition(db: &Db, id: &str, status: &str) -> Result<()> {
    let now = project::now().to_string();
    db.run("INSERT INTO events(id,team,status,ms) SELECT id,team,?,? FROM jobs WHERE id=? AND status<>?",&[status,&now,id,status])?;
    db.run(
        "UPDATE jobs SET status=?,updated=? WHERE id=?",
        &[status, &now, id],
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub path: PathBuf,
    #[serde(default)]
    pub observe: bool,
    #[serde(default)]
    pub tasks: BTreeMap<String, Plan>,
}
#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Plan {
    Agents {
        #[serde(default)]
        mcp: Access,
        agents: Vec<Agent>,
    },
    Coordinator {
        #[serde(default)]
        mcp: Access,
        coordinator: Coordinator,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coordinator {
    write: bool,
    prompt: String,
}
#[derive(Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    #[default]
    None,
    Read,
    Submit,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    name: String,
    backend: String,
    model: Option<String>,
    task: String,
}

pub fn policy() -> Result<BTreeMap<String, Project>> {
    let file = journal::open(&dir()?.join("policy.json"), false)?;
    ensure!(file.metadata()?.len() <= 1024 * 1024, "policy");
    Ok(serde_json::from_reader(file)?)
}
pub enum Work {
    Agents(Vec<Task>),
    Coordinator(String),
}
pub struct Allowed {
    pub path: PathBuf,
    pub work: Work,
    pub spec: String,
}
pub fn allowed(project: &str, task: &str, remote: bool, submit: bool) -> Result<Allowed> {
    ensure!(session::valid_id(project) && session::valid_id(task), "id");
    let mut p = policy()?.remove(project).context("project")?;
    ensure!(
        p.path.is_absolute() && p.path.is_dir() && p.path.canonicalize()? == p.path,
        "path"
    );
    let plan = p.tasks.remove(task).context("task")?;
    let mcp = match &plan {
        Plan::Agents { mcp, .. } | Plan::Coordinator { mcp, .. } => mcp,
    };
    ensure!(
        !remote || *mcp == Access::Submit || (!submit && *mcp == Access::Read),
        "denied"
    );
    // Keep the original agents spec byte-for-byte compatible with queued jobs.
    let mut spec = json!([p.path, plan]);
    let work = match plan {
        Plan::Coordinator { coordinator, .. } => {
            ensure!(
                coordinator.write && !coordinator.prompt.trim().is_empty(),
                "write"
            );
            super::coordinator::validate_path(&p.path)?;
            let meta = p.path.metadata()?;
            spec.as_array_mut()
                .unwrap()
                .push(json!([meta.dev(), meta.ino()]));
            Work::Coordinator(coordinator.prompt)
        }
        Plan::Agents { agents, .. } => {
            ensure!(!agents.is_empty(), "no agents");
            Work::Agents(tasks(&agents)?)
        }
    };
    Ok(Allowed {
        path: p.path,
        work,
        spec: spec.to_string(),
    })
}

fn tasks(agents: &[Agent]) -> Result<Vec<Task>> {
    agents
        .iter()
        .map(|a| {
            ensure!(
                matches!(a.backend.as_str(), "codex" | "pi" | "agy" | "claude")
                    && a.model.as_ref().is_none_or(|m| !m.starts_with('-')),
                "backend"
            );
            let mut t = Task {
                name: a.name.clone(),
                backend: a.backend.clone(),
                model: a.model.clone(),
                task: Some(a.task.clone()),
                ..Task::default()
            };
            t.validate(&config::Registry::new())?;
            Ok(t)
        })
        .collect()
}
pub fn lookup(db: &Db, id: &str, mcp: bool) -> Result<Allowed> {
    let s = db
        .rows(
            "SELECT json_array(project,task,spec) FROM jobs WHERE id=? AND request IS NOT NULL",
            &[id],
        )?
        .pop()
        .context("job")?;
    let (p, t, spec): (String, String, String) = serde_json::from_str(&s)?;
    let a = allowed(&p, &t, mcp, false)?;
    ensure!(a.spec == spec, "policy changed");
    Ok(a)
}
pub fn submit(db: &Db, project: &str, task: &str, key: &str, mcp: bool) -> Result<Value> {
    ensure!(session::valid_id(key), "key");
    let a = allowed(project, task, mcp, true)?;
    db.transaction(|| {
        let find = "SELECT id FROM jobs WHERE project=? AND task=? AND request=?";
        if let Some(id) = db.rows(find, &[project, task, key])?.pop() {
            ensure!(
                !db.rows("SELECT id FROM jobs WHERE id=? AND spec=?", &[&id, &a.spec])?
                    .is_empty(),
                "key conflict"
            );
            return Ok(json!({"id":id}));
        }
        let id = launcher::short_id()?;
        let insert = "INSERT INTO jobs(id,team,status,updated,project,task,request,spec)
            VALUES(?,?,'',0,?,?,?,?)";
        db.run(insert, &[&id, &id, project, task, key, &a.spec])?;
        transition(db, &id, "queued")?;
        Ok(json!({"id":id}))
    })
}

pub fn status(db: &Db, id: &str, mcp: bool) -> Result<Value> {
    ensure!(session::valid_id(id), "id");
    if mcp {
        lookup(db, id, true)?;
    }
    let sql = "SELECT json_object('id',id,'team',team,'status',status,'updated_ms',updated)
        FROM jobs WHERE id=? OR team=? ORDER BY id=? DESC,rowid DESC LIMIT 1";
    let team = if mcp { "" } else { id };
    let row = db.rows(sql, &[id, team, id])?.pop();
    if let Some(row) = row {
        return Ok(serde_json::from_str(&row)?);
    }
    if !mcp
        && !db
            .rows("SELECT 1 FROM launches WHERE team=? LIMIT 1", &[id])?
            .is_empty()
    {
        return Ok(json!({"team":id,"status":"awaiting_prompt"}));
    }
    bail!("Brak zadania lub obserwowanej sesji")
}
pub fn events(db: &Db, id: &str, cursor: u64, mcp: bool) -> Result<Value> {
    db.snapshot(|| {
        let latest = status(db, id, mcp)?;
        let task = latest["id"] == id;
        let team = if task { "" } else { id };
        let n = cursor.to_string();
        let args = &[id, team, &n];
        if cursor != 0 {
            let check = "SELECT seq FROM events WHERE (id=? OR team=?) AND seq=?";
            ensure!(!db.rows(check, args)?.is_empty(), "Niepoprawny kursor");
        }
        let sql = "SELECT json_object('seq',seq,'id',id,'team',team,'status',status,'ts_ms',ms)
            FROM events WHERE (id=? OR team=?) AND seq>? ORDER BY seq LIMIT 100";
        let events = db
            .rows(sql, args)?
            .iter()
            .map(|s| serde_json::from_str(s))
            .collect::<std::result::Result<Vec<Value>, _>>()?;
        let cursor = events
            .last()
            .and_then(|v| v["seq"].as_u64())
            .unwrap_or(cursor);
        let terminal = task
            && match latest["status"].as_str() {
                Some("needs_decision") => latest["team"] == id,
                Some(
                    "running"
                    | "launching"
                    | "queued"
                    | "idle"
                    | "awaiting_coordinator"
                    | "cancelling",
                ) => false,
                _ => true,
            };
        Ok(json!({"events":events,"cursor":cursor,"status":latest["status"],"terminal":terminal}))
    })
}

#[cfg(feature = "desktop")]
mod desktop;
