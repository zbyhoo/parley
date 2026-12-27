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
// Both 0.18.1 and 0.19.0 use schema 1. Only the daemon initializes version 0.
pub fn reader() -> Result<Db> {
    let db = Db::read_only(&database_path()?, 1000)?;
    ensure!(db.version_v1()? == 1, "Niezainicjowana baza usługi");
    Ok(db)
}
fn writer() -> Result<Db> {
    let db = Db::open_v1(&database_path()?, 1000, false)?;
    db.run("PRAGMA synchronous=FULL", &[])?;
    Ok(db)
}
pub fn database() -> Result<Db> {
    let db = writer()?;
    ensure!(db.version_v1()? == 1, "Niezainicjowana baza usługi");
    Ok(db)
}
pub fn init() -> Result<Db> {
    session::private_dir("service")?;
    file("state.sqlite")?;
    let db = writer()?;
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
    ];
    db.init_v1(|| {
        for sql in SCHEMA {
            db.run(sql, &[])?;
        }
        Ok(())
    })?;
    Ok(db)
}

// Private results never enter the event stream, status or history. Read old
// NULL, JSON null and empty refusals without inventing a missing answer.
pub fn result(db: &Db, id: &str) -> Result<Value> {
    let sql = "SELECT json_array(status,result) FROM jobs WHERE id=?
        AND (status='needs_decision' OR (request IS NOT NULL AND
            status NOT IN ('queued','launching','running','cancelling','cancelled')))";
    let row = db.rows(sql, &[id])?.pop().context("result")?;
    let (state, raw): (String, Option<String>) = serde_json::from_str(&row)?;
    if let Some(raw) = raw {
        let mut value: Value = serde_json::from_str(&raw)?;
        if state == "needs_decision"
            && let Some(questions) = value.as_array_mut()
        {
            for q in questions.iter_mut().filter_map(Value::as_object_mut) {
                q.remove("_source");
            }
        }
        if !value.is_null() && value != json!([]) {
            return Ok(value);
        }
    }
    let reason = match state.as_str() {
        "denied" => "Odmowa wykonania. Starsza wersja nie zapisała przyczyny.",
        "needs_decision" => "Potrzebna decyzja. Brak zapisanej treści pytania.",
        "uncertain" => "Brak potwierdzenia zakończenia pracy wykonawcy.",
        "limit" => "Osiągnięto limit.",
        _ => "Brak zapisanego wyniku zadania.",
    };
    Ok(json!({"error":reason}))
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
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    task: String,
}

pub fn policy() -> Result<BTreeMap<String, Project>> {
    let file = journal::open(&dir()?.join("policy.json"), false)?;
    ensure!(file.metadata()?.len() <= 1024 * 1024, "policy");
    Ok(serde_json::from_reader(file)?)
}
// Only an authorized submission can return details about the model catalog.
#[derive(Debug)]
pub(super) struct ChoiceError(pub String);
impl std::fmt::Display for ChoiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ChoiceError {}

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
    let refusal = |reason: &str| ipc::Refusal(reason.into());
    ensure!(
        session::valid_id(project) && session::valid_id(task),
        refusal("Niepoprawny identyfikator projektu lub zadania.")
    );
    let mut p = policy()
        .context(refusal(
            "Nie można odczytać poprawnego, prywatnego policy.json.",
        ))?
        .remove(project)
        .context(refusal("Brak projektu w policy.json."))?;
    ensure!(
        p.path.is_absolute()
            && p.path.is_dir()
            && p.path.canonicalize().is_ok_and(|path| path == p.path),
        refusal("Katalog projektu jest niedostępny lub ścieżka w policy.json nie jest kanoniczna.")
    );
    let plan = p
        .tasks
        .remove(task)
        .context(refusal("Brak zadania w policy.json."))?;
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
                refusal("Koordynator wymaga write=true i niepustego promptu.")
            );
            super::coordinator::validate_path(&p.path).context(refusal(
                "Katalog projektu nie spełnia zasad izolacji koordynatora.",
            ))?;
            let meta = p.path.metadata()?;
            spec.as_array_mut()
                .unwrap()
                .push(json!([meta.dev(), meta.ino()]));
            Work::Coordinator(coordinator.prompt)
        }
        Plan::Agents { agents, .. } => {
            ensure!(!agents.is_empty(), refusal("Brak agentów w zadaniu."));
            Work::Agents(
                tasks(&agents)
                    .context(refusal("Niepoprawna konfiguracja agenta w policy.json."))?,
            )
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
                effort: a.effort.clone(),
                task: Some(a.task.clone()),
                ..Task::default()
            };
            let registry = config::Registry::new();
            t.validate(&registry)?;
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
    ensure!(
        a.spec == spec,
        ipc::Refusal("Zmiana polityki lub katalogu projektu od chwili zlecenia.".into())
    );
    Ok(a)
}
pub fn submit(db: &Db, project: &str, task: &str, key: &str, mcp: bool) -> Result<Value> {
    ensure!(
        session::valid_id(key),
        ipc::Refusal("Niepoprawny klucz zlecenia.".into())
    );
    let Allowed { work, spec, .. } = allowed(project, task, mcp, true)?;
    let existing = || -> Result<Option<Value>> {
        let find = "SELECT id FROM jobs WHERE project=? AND task=? AND request=?";
        let Some(id) = db.rows(find, &[project, task, key])?.pop() else {
            return Ok(None);
        };
        ensure!(
            !db.rows("SELECT id FROM jobs WHERE id=? AND spec=?", &[&id, &spec])?
                .is_empty(),
            ipc::Refusal("key conflict".into())
        );
        Ok(Some(json!({"id":id})))
    };
    // A replay starts nothing. Jobs accepted before a choice was required
    // must still return their ID. Read the catalog outside the write lock.
    if let Some(job) = existing()? {
        return Ok(job);
    }
    if let Work::Agents(mut tasks) = work {
        let catalog = config::catalog(&config::Registry::new())?;
        for t in &mut tasks {
            config::require_choice(t, &catalog).map_err(|e| ChoiceError(e.to_string()))?;
        }
    }
    db.transaction(|| {
        // Another client may have submitted the same key in the meantime.
        if let Some(job) = existing()? {
            return Ok(job);
        }
        let id = launcher::short_id()?;
        let insert = "INSERT INTO jobs(id,team,status,updated,project,task,request,spec)
            VALUES(?,?,'',0,?,?,?,?)";
        db.run(insert, &[&id, &id, project, task, key, &spec])?;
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

#[test]
fn service_preserves_explicit_effort_and_legacy_agent_spec() {
    let legacy = json!({"name":"a","backend":"codex","model":"small","task":"check"});
    let agent: Agent = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(json!(agent), legacy);
    let mut explicit = legacy;
    explicit["effort"] = json!("low");
    let agent: Agent = serde_json::from_value(explicit).unwrap();
    let task = tasks(&[agent]).unwrap().remove(0);
    assert_eq!(task.effort.as_deref(), Some("low"));
    assert!(!task.writable());
}

#[test]
fn service_requires_choices_for_submissions_and_legacy_queue_entries() {
    // Run the real submission and worker paths with a private HOME and no daemon.
    if std::env::var_os("PARLEY_TEST_QUEUE_HOME").is_none() {
        let d = tempfile::tempdir().unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear().current_dir(d.path()).env("HOME",d.path()).env("PATH",d.path())
            .env("PARLEY_TEST_QUEUE_HOME", d.path())
            .args(["--exact","team::service::store::service_requires_choices_for_submissions_and_legacy_queue_entries"])
            .output().unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{out:?}"
        );
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let d = std::env::current_dir().unwrap();
    assert_eq!(
        d,
        PathBuf::from(std::env::var_os("PARLEY_TEST_QUEUE_HOME").unwrap())
            .canonicalize()
            .unwrap()
    );
    assert_eq!(
        d,
        PathBuf::from(std::env::var_os("HOME").unwrap())
            .canonicalize()
            .unwrap()
    );
    assert!(d.read_dir().unwrap().next().is_none());
    let db = init().unwrap();
    fs::create_dir_all(d.join(".codex")).unwrap();
    fs::write(
        d.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"frost-42","supported_reasoning_levels":[{"effort":"extra"}]}]}"#,
    )
    .unwrap();
    fs::write("codex", "#!/bin/sh\necho ran > started\n").unwrap();
    fs::set_permissions("codex", fs::Permissions::from_mode(0o700)).unwrap();
    let policy = dir().unwrap().join("policy.json");
    fs::write(
        &policy,
        json!({"demo":{"path":d,"tasks":{"audit":{"agents":[
            {"name":"a","backend":"codex","model":"frost-42","effort":"extra","task":"check"},
            {"name":"b","backend":"codex","task":"check"}
        ]}}}})
        .to_string(),
    )
    .unwrap();
    fs::set_permissions(&policy, fs::Permissions::from_mode(0o600)).unwrap();
    let err = submit(&db, "demo", "audit", "new", false)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("missing model and effort") && err.contains("frost-42 (extra)"),
        "{err}"
    );
    assert!(db.rows("SELECT id FROM jobs", &[]).unwrap().is_empty());
    let old = allowed("demo", "audit", false, false).unwrap();
    db.run("INSERT INTO jobs(id,team,status,updated,project,task,request,spec) VALUES('past','past','launching',0,'demo','audit','old',?)", &[&old.spec]).unwrap();
    let replay = |mcp| submit(&db, "demo", "audit", "old", mcp);
    assert_eq!(replay(false).unwrap(), json!({"id":"past"}));
    // The key never bypasses the remote access policy.
    assert_eq!(replay(true).unwrap_err().to_string(), "denied");
    assert_eq!(db.rows("SELECT id FROM jobs", &[]).unwrap(), ["past"]);
    super::runner::worker("past").unwrap();
    let result = db
        .rows(
            "SELECT result FROM jobs WHERE id='past' AND status='failed'",
            &[],
        )
        .unwrap();
    assert!(result[0].contains("missing model and effort"), "{result:?}");
    assert!(!d.join("started").exists());
    assert_eq!(replay(false).unwrap(), json!({"id":"past"}));
    let changed = fs::read_to_string(&policy)
        .unwrap()
        .replace("check", "other");
    fs::write(&policy, changed).unwrap();
    assert_eq!(replay(false).unwrap_err().to_string(), "key conflict");
}
