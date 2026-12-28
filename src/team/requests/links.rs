//! All mutations run under the caller's BEGIN IMMEDIATE. Older clients also
//! write links directly, so enforce both kinds of block in SQLite.
use super::{Db, Project, catalog::has_table, project_key};
use anyhow::{Context, Result, bail, ensure};

const PAIR_BLOCKED: &str =
    "Pair blocked. Only the user can run parley requests link DIRECTORY in their terminal.";
const FIND: &str = "SELECT id FROM links WHERE (a=?1 AND b=?2) OR (a=?2 AND b=?1)";

fn controls(db: &Db) -> Result<()> {
    let legacy = !has_table(db, "blocks")?;
    db.run(
        "CREATE TABLE IF NOT EXISTS blocks(
        a TEXT NOT NULL, b TEXT NOT NULL, PRIMARY KEY(a,b)) WITHOUT ROWID",
        &[],
    )?;
    if legacy {
        // Old unlink retained requests but removed the link. Import this
        // evidence once, before global blocks can also retire links.
        db.run(
            "INSERT OR IGNORE INTO blocks
            SELECT min(src,dst),max(src,dst) FROM requests
            WHERE NOT EXISTS (SELECT 1 FROM links WHERE
                (a=src AND b=dst) OR (a=dst AND b=src))",
            &[],
        )?;
    }
    db.run(
        "CREATE TABLE IF NOT EXISTS blocked_projects(key TEXT PRIMARY KEY) WITHOUT ROWID",
        &[],
    )?;
    db.run(
        "CREATE TABLE IF NOT EXISTS link_paths(
        link INTEGER PRIMARY KEY, apath TEXT NOT NULL,bpath TEXT NOT NULL)",
        &[],
    )?;
    db.run(
        "CREATE TRIGGER IF NOT EXISTS guard_link BEFORE INSERT ON links
        WHEN EXISTS (SELECT 1 FROM blocked_projects WHERE key IN (NEW.a,NEW.b))
          OR EXISTS (SELECT 1 FROM blocks WHERE a=min(NEW.a,NEW.b) AND b=max(NEW.a,NEW.b))
        BEGIN SELECT RAISE(ABORT,'project or pair blocked'); END",
        &[],
    )?;
    db.run(
        "CREATE TRIGGER IF NOT EXISTS retire_link AFTER DELETE ON links BEGIN
        DELETE FROM notices WHERE req IN (SELECT id FROM requests WHERE link=OLD.id);
        DELETE FROM link_paths WHERE link=OLD.id;
        INSERT OR IGNORE INTO blocks SELECT min(OLD.a,OLD.b),max(OLD.a,OLD.b)
            WHERE NOT EXISTS (SELECT 1 FROM blocked_projects WHERE key IN (OLD.a,OLD.b));
        END",
        &[],
    )
}

pub(super) fn project_blocked(db: &Db, key: &str) -> Result<bool> {
    Ok(has_table(db, "blocked_projects")?
        && !db
            .rows("SELECT 1 FROM blocked_projects WHERE key=?", &[key])?
            .is_empty())
}

pub(super) fn pair_blocked(db: &Db, me: &str, dst: &str) -> Result<bool> {
    let query = if has_table(db, "blocks")? {
        "SELECT 1 FROM blocks WHERE a=min(?1,?2) AND b=max(?1,?2)"
    } else {
        "SELECT 1 WHERE NOT EXISTS (
            SELECT 1 FROM links WHERE (a=?1 AND b=?2) OR (a=?2 AND b=?1))
         AND EXISTS (SELECT 1 FROM requests WHERE (src=?1 AND dst=?2) OR (src=?2 AND dst=?1))"
    };
    Ok(!db.rows(query, &[me, dst])?.is_empty())
}

fn check_projects(db: &Db, me: &str, dst: &str) -> Result<()> {
    for key in [me, dst] {
        if project_blocked(db, key)? {
            bail!(
                "Project blocked. Only the user can run parley requests unblock {key} in their terminal."
            );
        }
    }
    Ok(())
}

pub(super) fn checked_link(db: &Db, me: &str, dst: &str) -> Result<Option<String>> {
    check_projects(db, me, dst)?;
    ensure!(!pair_blocked(db, me, dst)?, PAIR_BLOCKED);
    Ok(db.rows(FIND, &[me, dst])?.pop())
}

pub(super) fn automatic(db: &Db, me: &Project, other: &Project) -> Result<String> {
    controls(db)?;
    insert(db, me, other)
}

fn insert(db: &Db, me: &Project, other: &Project) -> Result<String> {
    let (a, b) = if me.key < other.key {
        (me, other)
    } else {
        (other, me)
    };
    db.run(
        "INSERT INTO links(a,b,aname,bname) VALUES(?,?,?,?)",
        &[&a.key, &b.key, &a.name, &b.name],
    )?;
    let id = db
        .rows(FIND, &[&a.key, &b.key])?
        .pop()
        .context("missing link")?;
    save_paths(db, me, other, &id)?;
    Ok(id)
}

pub(super) fn manual(db: &Db, me: &Project, other: &Project) -> Result<()> {
    ensure!(me.key != other.key, "choose another project");
    controls(db)?;
    check_projects(db, &me.key, &other.key)?;
    let pair = [me.key.as_str(), other.key.as_str()];
    db.run(
        "DELETE FROM blocks WHERE a=min(?1,?2) AND b=max(?1,?2)",
        &pair,
    )?;
    if let Some(id) = db.rows(FIND, &pair)?.pop() {
        save_paths(db, me, other, &id)
    } else {
        insert(db, me, other).map(|_| ())
    }
}

fn save_paths(db: &Db, me: &Project, other: &Project, id: &str) -> Result<()> {
    db.run("INSERT OR REPLACE INTO link_paths SELECT id,
        CASE WHEN a=?1 THEN ?2 ELSE ?3 END, CASE WHEN a=?1 THEN ?3 ELSE ?2 END FROM links WHERE id=?4",
        &[&me.key, me.path()?.to_str().context("invalid path")?, other.path()?.to_str().context("invalid path")?, id])
}

pub(super) fn change(db: &Db, me: &str, op: &str, key: &str) -> Result<()> {
    ensure!(project_key(key), "invalid project key");
    controls(db)?;
    match op {
        "unlink" => {
            ensure!(me != key, "choose another project");
            db.run(
                "INSERT OR IGNORE INTO blocks VALUES(min(?1,?2),max(?1,?2))",
                &[me, key],
            )?;
            db.run(
                "DELETE FROM links WHERE (a=?1 AND b=?2) OR (a=?2 AND b=?1)",
                &[me, key],
            )
        }
        "block" => {
            db.run("INSERT OR IGNORE INTO blocked_projects VALUES(?)", &[key])?;
            db.run("DELETE FROM links WHERE a=?1 OR b=?1", &[key])
        }
        "unblock" => db.run("DELETE FROM blocked_projects WHERE key=?", &[key]),
        _ => bail!("unknown operation"),
    }
}
