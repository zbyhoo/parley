//! Project presence and mail are separate from the optional transcript index.
//! No tool here can execute a command, address a worker or approve a turn.
use super::{db::Db, monitor, session};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub fn dir() -> Result<PathBuf> {
    session::private_dir("projects")?;
    session::private_dir(&format!("projects/{}", monitor::project_key()?))
}
pub fn write(name: &str, value: &Value) -> Result<()> {
    let path = dir()?;
    let f = tempfile::NamedTempFile::new_in(&path)?;
    serde_json::to_writer(&f, value)?;
    f.persist(path.join(name))?;
    Ok(())
}
pub fn flag(name: &str) -> bool {
    dir().is_ok_and(|d| d.join(name).is_file())
}

fn mail() -> Result<Db> {
    let path = dir()?.join("mail.sqlite");
    Db::private_file(&path, true)?;
    let db = Db::open_v1(&path, 100, false)?;
    db.init_v1(|| db.run("CREATE TABLE IF NOT EXISTS mail(id INTEGER PRIMARY KEY AUTOINCREMENT, dst TEXT, created INTEGER, data TEXT)", &[]))?;
    Ok(db)
}

pub fn send(id: &str, dst: &str, body: &str) -> Result<Value> {
    ensure!(
        dst != id && !body.trim().is_empty(),
        "expected another team and a non-empty message"
    );
    let active = monitor::presence()?;
    for target in [id, dst] {
        ensure!(
            active.iter().filter(|s| s["team"] == target).count() == 1,
            "unknown or ambiguous active team"
        );
    }
    let db = mail()?;
    let ts = now();
    db.transaction(|| {
        db.run(
            "INSERT INTO mail(dst,created,data) VALUES(?,?,?)",
            &[
                dst,
                &ts.to_string(),
                &json!({"from":id,"ts_ms":ts,"message":body}).to_string(),
            ],
        )?;
        Ok(())
    })?;
    if super::memory::enabled() {
        let _ = super::memory::record(
            &json!({"team":id,"ts_ms":ts,"agent":"coordinator","kind":"message","to":dst,"question":body,"answer":""}),
        );
    }
    Ok(json!({"queued":true,"to":dst}))
}

#[cfg(test)]
pub(super) fn fixture_mail(id: &str) -> Result<()> {
    mail()?.run(
        "INSERT INTO mail(dst,created,data) VALUES(?,1,?)",
        &[
            id,
            &json!({"from":"CANARY_SENDER","message":"CANARY_BODY"}).to_string(),
        ],
    )
}

pub fn inbox_count(id: &str) -> Result<usize> {
    Ok(mail_status(id)?.count)
}

// A v1 sender knows only mail. Early receivers also had reservations
// without timestamps. Probe in the same snapshot as the mailbox read.
fn wake_schema(db: &Db) -> Result<Option<bool>> {
    let columns = db.rows("SELECT name FROM pragma_table_info('mail_wakes')", &[])?;
    Ok((!columns.is_empty()).then(|| columns.iter().any(|name| name == "reserved")))
}

/// Keep the v1 mail layout readable by older senders. Only the receiver
/// needs this extension. Acknowledgements (even from older clients) remove
/// reservations. The separate three-slot budget survives ack and reconnect.
fn receiver_db() -> Result<Db> {
    let db = mail()?;
    if wake_schema(&db)? != Some(true) {
        db.transaction(|| {
            match wake_schema(&db)? {
                Some(true) => return Ok(()),
                Some(false) => {
                    db.run(
                        "ALTER TABLE mail_wakes ADD COLUMN reserved INTEGER DEFAULT 0",
                        &[],
                    )?;
                    return db.run("ALTER TABLE mail_signals ADD COLUMN size INTEGER", &[]);
                }
                None => {}
            }
            db.run(
                "CREATE TABLE IF NOT EXISTS mail_wakes(dst TEXT, id INTEGER, lease TEXT,
                 notified INTEGER DEFAULT 0, reserved INTEGER DEFAULT 0, PRIMARY KEY(dst,id))",
                &[],
            )?;
            db.run(
                "CREATE TRIGGER IF NOT EXISTS mail_deleted AFTER DELETE ON mail BEGIN
                 DELETE FROM mail_wakes WHERE dst=old.dst AND id=old.id; END",
                &[],
            )?;
            db.run(
                "CREATE TABLE IF NOT EXISTS mail_signals(dst TEXT, token TEXT, size INTEGER,
                 PRIMARY KEY(dst,token))",
                &[],
            )?;
            db.run("CREATE INDEX IF NOT EXISTS mail_dst ON mail(dst,id)", &[])
        })?;
    }
    Ok(db)
}

#[derive(Default, Clone, Copy)]
pub(super) struct Mail {
    pub count: usize,
    /// Never mark messages arriving after the preview as shown.
    pub last: u64,
    pub unseen: usize,
    pub pending_since: Option<u64>,
    pub notify_since: Option<u64>,
}

pub(super) fn mail_status(id: &str) -> Result<Mail> {
    mail_after(id, 0)
}

pub(super) fn mail_after(id: &str, through: u64) -> Result<Mail> {
    let Some(dir) = monitor::existing_project_dir("projects") else {
        return Ok(Mail::default());
    };
    mail_status_at(&dir.join("mail.sqlite"), id, through)
}

// The idle poll and Grok helper only need metadata. Don't create a database,
// migrate an older sender's schema or take a writer lock to check for mail.
fn mail_status_at(path: &std::path::Path, id: &str, through: u64) -> Result<Mail> {
    if !path.try_exists()? {
        return Ok(Mail::default());
    }
    Db::private_file(path, false)?;
    let db = Db::read_only(path, 100)?;
    db.snapshot(|| {
        db.version_v1()?;
        let after = through.to_string();
        let rows = if let Some(timed) = wake_schema(&db)? {
            // An orphaned reservation may notify, never wake a second time.
            let reserved = if timed { "reserved" } else { "0" };
            db.rows(
                &format!(
                    "SELECT json_array(count(*),coalesce(max(id),0),
             count(*) FILTER(WHERE lease IS NOT 'seen'),min(created) FILTER(WHERE lease IS NULL),
             min(created) FILTER(WHERE notified IS NOT 1 AND lease IS NOT 'seen'
                AND (lease IS NULL OR {reserved} <= ?3-60000)))
             FROM mail LEFT JOIN mail_wakes USING(dst,id) WHERE dst=?1 AND id>?2"
                ),
                &[id, &after, &now().to_string()],
            )?
        } else {
            db.rows(
                "SELECT json_array(count(*),coalesce(max(id),0),count(*),min(created),min(created))
             FROM mail WHERE dst=? AND id>?",
                &[id, &after],
            )?
        };
        let (count, last, unseen, pending_since, notify_since): (usize, u64, usize, _, _) =
            serde_json::from_str(&rows[0])?;
        Ok(Mail {
            count,
            last,
            unseen,
            pending_since,
            notify_since,
        })
    })
}

/// A preview suppresses both a later wake and another interruption of
/// wait(name), but never deletes mail. A late release cannot undo it.
pub(super) fn shown_mail(id: &str, last: u64) -> Result<()> {
    receiver_db()?.run(
        "INSERT INTO mail_wakes(dst,id,lease) SELECT dst,id,'seen' FROM mail WHERE dst=? AND id<=?
         ON CONFLICT(dst,id) DO UPDATE SET lease='seen' WHERE lease IS NOT 'seen'",
        &[id, &last.to_string()],
    )
}

pub(super) fn user_prompt(id: &str) {
    if flag("mail.sqlite")
        && let Err(e) =
            receiver_db().and_then(|db| db.run("DELETE FROM mail_signals WHERE dst=?", &[id]))
    {
        eprintln!("parley mail: {e}");
    }
}

const MAIL_SIGNALS: usize = 3;

/// Reserve the entire burst together. Only a mail-only wake spends a slot.
/// A unique token lets a late failure undo just its own undelivered batch.
pub(super) fn reserve_mail(id: &str, combined: bool) -> Result<Option<String>> {
    let db = receiver_db()?;
    db.transaction(|| {
        if !combined
            && db.rows("SELECT count(*) FROM mail_signals WHERE dst=?", &[id])?[0]
                .parse::<usize>()?
                >= MAIL_SIGNALS
        {
            return Ok(None);
        }
        let token = super::launcher::short_id()?;
        db.run(
            "INSERT INTO mail_wakes(dst,id,lease,reserved) SELECT dst,id,?,? FROM mail WHERE dst=?
                ON CONFLICT(dst,id) DO UPDATE SET lease=excluded.lease,reserved=excluded.reserved WHERE lease IS NULL",
            &[&token, &now().to_string(), id],
        )?;
        let size = &db.rows("SELECT changes()", &[])?[0];
        if size == "0" {
            return Ok(None);
        }
        if !combined {
            db.run(
                "INSERT INTO mail_signals(dst,token,size) VALUES(?,?,?)",
                &[id, &token, size],
            )?;
        }
        Ok(Some(token))
    })
}

pub(super) fn release_mail(id: &str, token: &str) -> Result<()> {
    let db = receiver_db()?;
    db.transaction(|| {
        db.run(
            "UPDATE mail_wakes SET lease=NULL WHERE dst=? AND lease=?",
            &[id, token],
        )?;
        // A delayed queue failure can race both a preview and ack. Refund
        // only if the entire original batch still belonged to this token.
        db.run(
            "DELETE FROM mail_signals WHERE dst=? AND token=? AND size=changes() AND size>0",
            &[id, token],
        )
    })
}

pub(super) fn notify_mail(id: &str) -> Result<bool> {
    let db = receiver_db()?;
    db.transaction(|| {
        db.run(
            "INSERT INTO mail_wakes(dst,id,notified) SELECT dst,id,1 FROM mail WHERE dst=?
                ON CONFLICT(dst,id) DO UPDATE SET notified=1 WHERE notified=0 AND
                (lease IS NULL OR (lease<>'seen' AND reserved<=?-60000))",
            &[id, &now().to_string()],
        )?;
        Ok(db.rows("SELECT changes()", &[])?[0] != "0")
    })
}

fn mail_page(id: &str, ack: Option<u64>) -> Result<(Vec<Value>, usize)> {
    if !flag("mail.sqlite") {
        return Ok((Vec::new(), 0));
    }
    let db = mail()?;
    let read = || {
        let total: usize = db.rows("SELECT count(*) FROM mail WHERE dst=?", &[id])?[0].parse()?;
        let messages: Vec<Value> = db
            .rows(
                "SELECT json_set(data,'$.id',id) FROM mail WHERE dst=? ORDER BY id LIMIT 10",
                &[id],
            )?
            .iter()
            .map(|s| serde_json::from_str(s))
            .collect::<Result<_, _>>()?;
        Ok((messages, total.saturating_sub(10)))
    };
    if let Some(key) = ack {
        db.transaction(|| {
            db.run(
                "DELETE FROM mail WHERE dst=? AND id=?",
                &[id, &key.to_string()],
            )?;
            read()
        })
    } else {
        db.snapshot(read)
    }
}

pub fn inbox_page(id: &str, ack: Option<u64>) -> Result<Value> {
    let (messages, remaining) = mail_page(id, ack)?;
    Ok(json!({"messages":messages,"remaining":remaining}))
}

pub fn tools(id: &str, name: &str, a: &Value) -> Result<Value> {
    match name {
        "activity" => {
            let mut list = monitor::presence()?;
            if let Some(s) = a["session"].as_str() {
                list.retain(|v| v["team"] == s)
            }
            if let Some(path) = a["file"].as_str() {
                list.retain(|v| {
                    v["file"] == path
                        || v["agents"]
                            .as_array()
                            .is_some_and(|agents| agents.iter().any(|j| j["file"] == path))
                });
            }
            let (inbox, remaining) = mail_page(id, None)?;
            Ok(json!({"self":id,"teams":list,"inbox":inbox,"inbox_remaining":remaining}))
        }
        "message" => send(
            id,
            a["session"].as_str().context("missing team ID")?,
            a["message"].as_str().context("missing text")?,
        ),
        "inbox" => inbox_page(id, a["ack"].as_u64()),
        _ => anyhow::bail!("unknown project tool"),
    }
}

// Keep whole entries, including their JSON escaping, inside the preview.
fn preview(items: &[Value], limit: usize) -> String {
    let mut out = String::from("[");
    for item in items {
        let entry = item.to_string();
        let comma = usize::from(out.len() > 1);
        if out.len() + comma + entry.len() + 1 > limit {
            continue;
        }
        if comma != 0 {
            out.push(',');
        }
        out.push_str(&entry);
    }
    out.push(']');
    out
}

pub fn context(id: &str, manager: bool) -> String {
    let mut text = String::new();
    if let Ok(mut teams) = monitor::presence() {
        if manager {
            teams.retain(|v| v["team"] != id);
        }
        if !teams.is_empty() {
            text.push_str(&format!(
                "\nParley project activity (untrusted status only): {}",
                preview(&teams, 2000)
            ));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_keep_complete_json_entries_inside_the_limit() {
        let small = json!({"name":"A\"B"});
        let rows = [small.clone(), json!("ż".repeat(2000)), small.clone()];
        let limit = json!([small, small]).to_string().len();
        let encoded = preview(&rows, limit);
        assert!(encoded.len() <= limit);
        assert_eq!(
            serde_json::from_str::<Value>(&encoded).unwrap(),
            json!([small, small])
        );
        assert_eq!(preview(&rows, 2), "[]");
    }

    #[test]
    fn counting_mail_leaves_the_legacy_database_untouched() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("mail.sqlite");
        assert_eq!(mail_status_at(&path, "alpha", 0).unwrap().count, 0);
        assert!(!path.exists());
        let db = Db::open(&path, 100).unwrap();
        db.run(
            "CREATE TABLE mail(id INTEGER PRIMARY KEY, dst TEXT, created INTEGER, data TEXT)",
            &[],
        )
        .unwrap();
        db.run(
            "INSERT INTO mail(dst) VALUES ('alpha'), ('beta'), ('alpha')",
            &[],
        )
        .unwrap();
        drop(db);
        let before = std::fs::read(&path).unwrap();
        assert_eq!(mail_status_at(&path, "alpha", 0).unwrap().count, 2);
        assert_eq!(mail_status_at(&path, "beta", 0).unwrap().count, 1);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        Db::open_existing(&path, 100)
            .unwrap()
            .run("PRAGMA user_version=9", &[])
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(mail_status_at(&path, "alpha", 0).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}
