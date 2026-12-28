//! Only a runner holding the execution lock may cross the side-effect boundary.
use super::*;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

// Only the dedicated runner sets this. Keep its file description open across
// worker exec so that an orphaned CLI still holds the single execution slot.
static SLOT: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();
pub fn holds_slot() -> bool {
    SLOT.get().is_some()
}

pub fn inherit_slot(cmd: &mut Command) {
    if let Some(lock) = SLOT.get() {
        inherit_lock(cmd, lock);
    }
}

pub(in crate::team) fn inherit_lock(cmd: &mut Command, lock: &std::fs::File) {
    use std::os::fd::AsRawFd;
    let fd = lock.as_raw_fd();
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

pub fn cancel(db: &Db, id: &str) -> Result<Value> {
    db.transaction(|| {
        let find = "SELECT status FROM jobs WHERE id=? AND request IS NOT NULL";
        let status = match db.rows(find, &[id])?.pop().as_deref() {
            Some("queued" | "launching" | "cancelled") => "cancelled",
            Some("running" | "cancelling") => "cancelling",
            _ => bail!("inactive"),
        };
        store::transition(db, id, status)?;
        Ok(json!({"id":id,"status":status}))
    })
}

pub fn tick(db: &Db, child: &mut Option<Child>) -> Result<()> {
    if let Some(c) = child {
        if c.try_wait()?.is_none() {
            return Ok(());
        }
        *child = None;
    }
    let ready = "SELECT 1 FROM jobs WHERE request IS NOT NULL
        AND status IN ('queued','launching','running','cancelling') LIMIT 1";
    if db.rows(ready, &[])?.is_empty() {
        return Ok(());
    }
    let lock = store::file("runner.lock")?;
    match lock.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(()) => {}
    }
    let next = db.transaction(|| {
        // No process owns this attempt any more. Never reissue a claim.
        let stale = "SELECT id FROM jobs WHERE request IS NOT NULL
            AND status IN ('launching','running','cancelling')";
        for id in db.rows(stale, &[])? {
            db.run(
                "UPDATE jobs SET result=? WHERE id=?",
                &[
                    &json!({"error":"Utracono wykonawcę przed zapisem wyniku."}).to_string(),
                    &id,
                ],
            )?;
            store::transition(db, &id, "uncertain")?;
        }
        let first = "SELECT id FROM jobs WHERE status='queued' ORDER BY rowid LIMIT 1";
        let next = db.rows(first, &[])?.pop();
        if let Some(id) = &next {
            store::transition(db, id, "launching")?;
        }
        Ok(next)
    })?;
    if let Some(id) = next {
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.args(["service", "worker", &id])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_clear()
            .env("PARLEY_LOG", "0")
            .env("PARLEY_PRIVATE", "1");
        for key in [
            "HOME",
            "LANG",
            "TMPDIR",
            "PI_CODING_AGENT_DIR",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs = std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .peekable();
        if dirs.peek().is_some() {
            cmd.env("PATH", std::env::join_paths(dirs)?);
        } else {
            cmd.env("PATH", "/usr/bin:/bin");
        }
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        match cmd.spawn() {
            Ok(c) => *child = Some(c),
            Err(e) => {
                // No runner was created. Preserve the queue until the executable is restored.
                db.transaction(|| {
                    let claim = "SELECT 1 FROM jobs WHERE id=? AND status='launching'";
                    if !db.rows(claim, &[&id])?.is_empty() {
                        store::transition(db, &id, "queued")?;
                    }
                    Ok(())
                })?;
                return Err(e.into());
            }
        }
    }
    Ok(())
}
pub fn worker(id: &str) -> Result<()> {
    ensure!(session::valid_id(id), "id");
    let lock = store::file("runner.lock")?;
    lock.lock()?;
    SLOT.set(lock)
        .map_err(|_| anyhow::anyhow!("runner already active"))?;
    let db = store::database()?;
    db.transaction(|| {
        ensure!(
            !db.rows(
                "SELECT id FROM jobs WHERE id=? AND status='launching' AND request IS NOT NULL",
                &[id]
            )?
            .is_empty(),
            "claim"
        );
        store::transition(&db, id, "running")
    })?;
    let (state, result) = execute(id, &db).unwrap_or_else(|_| {
        (
            "uncertain",
            json!({"error":"Błąd wykonawcy. Sprawdź skutki przed ponowieniem."}),
        )
    });
    retry_busy(|| {
        db.transaction(|| {
            // Only execute knows whether cancellation actually stopped work.
            // A request made while committing cannot undo the outcome.
            db.run(
                "UPDATE jobs SET result=? WHERE id=?",
                &[&result.to_string(), id],
            )?;
            store::transition(&db, id, state)
        })
    })
}

// Retry only the database operation after SQLite's busy timeout, never execution.
pub(super) fn retry_busy<T>(mut op: impl FnMut() -> Result<T>) -> Result<T> {
    match op() {
        Err(e) if e.is::<super::super::db::Busy>() => op(),
        result => result,
    }
}

pub(super) fn cancelling(db: &Db, id: &str) -> Result<bool> {
    let sql = "SELECT 1 FROM jobs WHERE id=? AND status='cancelling'";
    Ok(!db.rows(sql, &[id])?.is_empty())
}

fn execute(id: &str, db: &Db) -> Result<(&'static str, Value)> {
    let a = match store::lookup(db, id, false) {
        Ok(a) => a,
        Err(e) => {
            let reason = e
                .downcast_ref::<ipc::Refusal>()
                .map(|r| r.0.as_str())
                .unwrap_or("Nie udało się potwierdzić zapisanej specyfikacji zadania.");
            return Ok(("denied", json!({"error":reason})));
        }
    };
    std::env::set_current_dir(&a.path)?;
    ensure!(
        std::env::current_dir()?.canonicalize()? == a.path,
        "project changed"
    );
    let tasks = match a.work {
        store::Work::Coordinator(prompt) => return coordinator::run(db, id, &prompt),
        store::Work::Agents(tasks) => tasks,
    };
    let mut team = Team::new("Parley · usługa")?;
    team.id = id.into();
    team.coordinator = "service".into();
    if retry_busy(|| cancelling(db, id))? {
        return Ok(("cancelled", json!({"error":"Anulowano zadanie."})));
    }
    // A refusal comes before the first launch, so the outcome is certain.
    if let Err(e) = team.spawn(tasks) {
        return Ok(("failed", json!({"error":e.to_string()})));
    }
    loop {
        let cancel = match cancelling(db, id) {
            Ok(cancel) => cancel,
            Err(e) if e.is::<super::super::db::Busy>() => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return Err(e),
        };
        // Reap completed agents even if cancel arrived between polls.
        team.poll()?;
        if team.jobs.iter().all(|j| j.running.is_none()) {
            let state = if team.jobs.iter().any(|j| j.asked()) {
                "needs_decision"
            } else if team.jobs.iter().any(|j| j.info["limit"] == true) {
                "limit"
            } else if team.jobs.iter().all(|j| j.info["status"] == "done") {
                "done"
            } else {
                "failed"
            };
            let results = team
                .jobs
                .iter()
                .filter(|j| j.info["status"] == "done")
                .map(|j| {
                    let mut row = json!({"agent":j.profile.name});
                    row[if j.asked() { "question" } else { "answer" }] = json!(j.result);
                    j.with_selection(row)
                })
                .collect::<Vec<_>>();
            let result = if !results.is_empty() {
                Value::Array(results)
            } else if state == "limit" {
                json!({"error":"Osiągnięto limit agenta."})
            } else {
                json!({"error":"Żaden agent nie zwrócił pełnej odpowiedzi."})
            };
            return Ok((state, result));
        }
        if cancel {
            return Ok(("cancelled", json!({"error":"Anulowano zadanie."})));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
