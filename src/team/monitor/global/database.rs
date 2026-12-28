//! Read-only SQLite snapshots. Keep the index queries separate from selected content.
use super::{Stamp, private_dir, stamp};
use crate::team::db::Db;
use anyhow::{Result, ensure};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

// Immutable mode is only valid for a checkpointed,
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
