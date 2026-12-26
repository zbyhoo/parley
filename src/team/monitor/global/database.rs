//! Read-only SQLite snapshots. Keep the index queries separate from selected content.
use super::{Index, JobState, Stamp, host, private_dir, stamp, valid_id};
use crate::team::{db::Db, journal};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

// As in parley-inbox, immutable mode is only valid for a checkpointed,
// standalone database. Never ignore a live WAL or create missing sidecars.
fn standalone(dir: &Path, name: &str) -> Result<Option<Stamp>> {
    let mut present = [false; 4];
    let mut main = None;
    for (i, suffix) in ["", "-wal", "-shm", "-journal"].iter().enumerate() {
        let path = dir.join(format!("{name}{suffix}"));
        let m = match fs::symlink_metadata(path) {
            Err(e) if i > 0 && e.kind() == std::io::ErrorKind::NotFound => continue,
            m => m?,
        };
        ensure!(
            m.is_file()
                && m.nlink() == 1
                && m.mode() & 0o077 == 0
                && m.uid() == unsafe { libc::geteuid() },
            "unsafe database"
        );
        present[i] = true;
        if i == 0 {
            main = Some(stamp(&m));
        }
    }
    ensure!(!present[3] && present[1] == present[2], "incomplete WAL");
    Ok(if present[1] { None } else { main })
}

#[derive(Deserialize)]
struct Record {
    team: String,
    id: Option<String>,
    status: Option<String>,
    updated: Option<u64>,
    start: Option<u64>,
    project: Option<String>,
    cwd: Option<PathBuf>,
    host: Option<String>,
    native: Option<String>,
    kind: u8,
}

// One row per prompt, including launches that have not submitted one yet.
// Ordering by launch then job insertion also handles equal timestamps.
const SQL: &str = "SELECT json_object(
    'team',l.team,'id',j.id,'status',j.status,'updated',j.updated,
    'start',(SELECT ms FROM events WHERE id=j.id ORDER BY seq LIMIT 1),
    'cwd',l.cwd,'host',l.host,'native',l.native,'kind',0)
    FROM launches l LEFT JOIN jobs j ON j.launch=l.token AND j.team=l.team
    ORDER BY l.rowid,j.rowid";
const QUEUE: &str = "SELECT json_object(
    'team',team,'id',id,'status',status,'updated',updated,'project',project,
    'start',(SELECT ms FROM events WHERE id=j.id ORDER BY seq LIMIT 1),
    'cwd',CASE WHEN json_valid(spec) THEN json_extract(spec,'$[0]') END,
    'kind',CASE WHEN json_valid(spec) THEN
        CASE WHEN json_type(spec,'$[1].coordinator')='object' THEN 2 ELSE 1 END ELSE 1 END)
    FROM jobs j WHERE request IS NOT NULL";

pub(super) fn status(value: Option<String>) -> String {
    value
        .filter(|v| {
            matches!(
                v.as_str(),
                "awaiting_prompt"
                    | "queued"
                    | "launching"
                    | "running"
                    | "cancelling"
                    | "cancelled"
                    | "coordinator_finished"
                    | "awaiting_coordinator"
                    | "idle"
                    | "needs_decision"
                    | "done"
                    | "failed"
                    | "limit"
                    | "interrupted"
                    | "denied"
                    | "uncertain"
                    | "superseded"
            )
        })
        .unwrap_or_else(|| "unknown".into())
}

pub(super) fn snapshot<T>(
    dir: &Path,
    name: &str,
    read: impl FnOnce(&Db) -> Result<T>,
) -> Result<T> {
    ensure!(private_dir(dir)?, "private directory");
    let path = dir.join(name);
    let before = standalone(dir, name)?;
    let db = if before.is_some() {
        Db::immutable(&path)?
    } else {
        Db::read_only(&path, 150)?
    };
    db.run("PRAGMA trusted_schema=OFF", &[])?;
    db.run("PRAGMA query_only=ON", &[])?;
    let result = db.snapshot(|| {
        ensure!(
            db.rows("PRAGMA user_version", &[])? == ["1"],
            "unsupported schema"
        );
        read(&db)
    })?;
    drop(db);
    if before.is_some() {
        ensure!(before == standalone(dir, name)?, "database changed");
    }
    Ok(result)
}

pub(super) fn load(index: &mut Index, dir: &Path) -> Result<()> {
    if !private_dir(dir)? || !dir.join("state.sqlite").try_exists()? {
        return Ok(());
    }
    let mut records = vec![];
    snapshot(dir, "state.sqlite", |db| {
        for sql in [SQL, QUEUE] {
            db.scan(sql, &[], |s| {
                if let Ok(r) = serde_json::from_str::<Record>(s) {
                    records.push(r);
                } else {
                    index.incomplete = true;
                }
                true
            })?;
        }
        Ok(())
    })?;

    // The service runs one job at a time. A runner can outlive the daemon
    // and its MCP servers. Probe only an existing slot and release immediately.
    let running = |r: &Record| {
        r.kind != 0
            && matches!(
                r.status.as_deref(),
                Some("launching" | "running" | "cancelling")
            )
    };
    let busy = records.iter().filter(|r| running(r)).count() == 1
        && journal::open(&dir.join("runner.lock"), false)
            .is_ok_and(|f| matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock)));

    for item in records {
        if !valid_id(&item.team) {
            index.incomplete = true;
            continue;
        }
        let live = busy && running(&item);
        let key = item
            .cwd
            .as_deref()
            .filter(|p| p.is_absolute())
            .map(|p| index.project(p))
            .unwrap_or_else(|| "—".into());
        if let Some(native) = item.native.filter(|s| valid_id(s)) {
            index.alias(&key, &native, &item.team);
        }
        let row = index.row(&key, &item.team);
        row.queue = item.kind != 0;
        row.awaiting_prompt = !row.queue && item.id.is_none();
        row.source = match item.kind {
            1 => "usługa · agenci",
            2 => "usługa · koordynator",
            _ => "interaktywna",
        };
        row.host = match item.kind {
            1 => "service",
            2 => "codex",
            _ => host(item.host.as_deref().unwrap_or_default()),
        };
        row.live = live;
        if let Some(alias) = item.project.filter(|s| valid_id(s)) {
            row.alias = alias;
        }
        if let Some(id) = item.id.filter(|s| valid_id(s)) {
            let ms = item.updated.unwrap_or_default();
            row.time(item.start.unwrap_or_default(), ms);
            row.jobs.push(JobState {
                id,
                status: status(item.status),
                ms,
            });
        }
    }
    Ok(())
}
