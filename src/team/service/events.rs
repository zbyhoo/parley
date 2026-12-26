//! Interactive sessions retain their own terminal and MCP owner. Only a
//! matching coordinator hook can finish a prompt. A worker can only block it.
use super::*;

pub fn attach(host: &str, team: &str, native: Option<&str>) -> Result<Option<String>> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let Ok(policy) = store::policy() else {
        return Ok(None);
    };
    if !policy.values().any(|p| p.observe && p.path == cwd) {
        return Ok(None);
    }
    let db = store::database()?;
    let token = launcher::uuid()?;
    let cwd = cwd.to_str().context("cwd")?;
    db.transaction(|| {
        if let Some(native) = native {
            let stale = "SELECT id FROM jobs WHERE closed=0 AND launch IN
                (SELECT token FROM launches WHERE team=? AND host=? AND native=? AND cwd=?)";
            for id in db.rows(stale, &[team, host, native, cwd])? {
                close(&db, &id, "uncertain")?;
            }
        }
        let insert = "INSERT INTO launches(token,team,host,native,cwd) VALUES(?,?,?,?,?)";
        db.run(insert, &[&token, team, host, native.unwrap_or(""), cwd])
    })?;
    Ok(Some(token))
}

fn close(db: &Db, id: &str, status: &str) -> Result<()> {
    db.run("UPDATE jobs SET closed=1 WHERE id=?", &[id])?;
    store::transition(db, id, status)
}

fn outcome(input: &Value, workers: &str) -> Option<(&'static str, bool)> {
    let event = input["hook_event_name"].as_str()?;
    if matches!(event, "PreToolUse" | "PostToolUse") {
        return Some(("running", false));
    }
    if event == "PermissionRequest" {
        return Some(("needs_decision", false));
    }
    if !matches!(event, "Stop" | "StopFailure") {
        return None;
    }
    // A generic completed status can accompany a partial answer.
    let mut codes = [
        input["error"]["code"].as_str(),
        input["error"].as_str(),
        input["status"].as_str(),
        input["stop_reason"].as_str(),
    ]
    .into_iter()
    .flatten();
    if codes.clone().any(super::super::stream::is_limit) {
        return Some(("limit", true));
    }
    if codes
        .clone()
        .any(|c| matches!(c, "interrupted" | "cancelled" | "canceled" | "aborted"))
    {
        return Some(("interrupted", true));
    }
    if event == "StopFailure"
        || !input["error"].is_null()
        || input["is_error"] == true
        || codes.clone().any(|c| matches!(c, "error" | "failed"))
    {
        return Some(("failed", true));
    }
    if workers == "decision"
        || codes
            .clone()
            .any(|c| matches!(c, "needs_confirmation" | "needs_decision"))
    {
        return Some(("needs_decision", false));
    }
    if workers != "idle"
        || !codes.all(|c| {
            matches!(
                c,
                "" | "done" | "success" | "completed" | "stop" | "end_turn"
            )
        })
        || !input["last_assistant_message"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    {
        return Some(("awaiting_coordinator", false));
    }
    // A final answer is evidence of a reply, never proof that its contents are correct.
    Some(("coordinator_finished", true))
}

#[test]
fn stop_reason_overrides_completed_with_partial_answer() {
    for (reason, expected) in [
        ("max_tokens", "limit"),
        ("aborted", "interrupted"),
        ("cancelled", "interrupted"),
        ("end_turn", "coordinator_finished"),
    ] {
        let input = json!({"hook_event_name":"Stop","status":"completed",
            "stop_reason":reason,"last_assistant_message":"partial"});
        assert_eq!(outcome(&input, "idle"), Some((expected, true)), "{reason}");
    }
}

pub fn hook(host: &str, team: &str, native: &str, turn: &str, input: &Value) -> Result<()> {
    let token = std::env::var("PARLEY_LAUNCH")?;
    let cwd = std::env::current_dir()?.canonicalize()?;
    ensure!(
        store::policy()?
            .values()
            .any(|p| p.observe && p.path == cwd),
        "disabled"
    );
    ensure!(turn.is_empty() || session::valid_id(turn), "turn");
    let db = store::database()?;
    db.transaction(|| {
        let find = "SELECT workers FROM launches WHERE token=? AND team=? AND host=?
            AND (native='' OR native=?) AND cwd=?";
        let workers = db
            .rows(
                find,
                &[&token, team, host, native, cwd.to_str().context("cwd")?],
            )?
            .pop()
            .context("launch")?;
        if input["hook_event_name"] == "UserPromptSubmit" {
            return begin(&db, &token, team, native, turn);
        }
        let Some((status, closed)) = outcome(input, &workers) else {
            return Ok(());
        };
        let find = "SELECT id FROM jobs WHERE launch=? AND coalesce(turn,'')=? AND closed=0";
        let Some(id) = db.rows(find, &[&token, turn])?.pop() else {
            return Ok(());
        };
        if closed {
            close(&db, &id, status)
        } else {
            store::transition(&db, &id, status)
        }
    })
}

fn begin(db: &Db, token: &str, team: &str, native: &str, turn: &str) -> Result<()> {
    db.run(
        "UPDATE launches SET native=? WHERE token=? AND native=''",
        &[native, token],
    )?;
    if !turn.is_empty() {
        let duplicate = "SELECT id FROM jobs WHERE launch=? AND turn=?";
        if !db.rows(duplicate, &[token, turn])?.is_empty() {
            return Ok(());
        }
    }
    // A prompt without a stable turn ID cannot be assumed to resume an interrupted one.
    for id in db.rows("SELECT id FROM jobs WHERE launch=? AND closed=0", &[token])? {
        close(db, &id, "superseded")?;
    }
    let id = launcher::short_id()?;
    let insert =
        "INSERT INTO jobs(id,team,status,updated,launch,turn) VALUES(?,?,'',0,?,NULLIF(?,''))";
    db.run(insert, &[&id, team, token, turn])?;
    store::transition(db, &id, "running")
}

pub struct Observer {
    team: String,
    last: &'static str,
}
impl Observer {
    pub fn new(team: &Team) -> Option<Self> {
        std::env::var_os("PARLEY_LAUNCH")?;
        Some(Self {
            team: team.id.clone(),
            last: "unknown",
        })
    }
    pub fn update(&mut self, team: &Team, decision: bool) {
        let has = |state: &str| team.jobs.iter().any(|j| j.info["status"] == state);
        let state = if decision || has("needs_confirmation") {
            "decision"
        } else if has("running") || has("waiting") || has("queued") {
            "busy"
        } else {
            "idle"
        };
        if self.last != state && workers(&self.team, state).is_ok() {
            self.last = state;
        }
    }
}
impl Drop for Observer {
    fn drop(&mut self) {
        let _ = workers(&self.team, "disconnected");
    }
}

fn workers(team: &str, state: &str) -> Result<()> {
    let token = std::env::var("PARLEY_LAUNCH")?;
    let db = store::database()?;
    db.transaction(|| {
        db.run(
            "UPDATE launches SET workers=? WHERE token=? AND team=?",
            &[state, &token, team],
        )?;
        let find = "SELECT id FROM jobs WHERE team=? AND launch=? AND closed=0";
        for id in db.rows(find, &[team, &token])? {
            match state {
                "decision" => store::transition(&db, &id, "needs_decision")?,
                "busy" => store::transition(&db, &id, "running")?,
                "disconnected" => store::transition(&db, &id, "awaiting_coordinator")?,
                _ => {
                    db.run(
                        "UPDATE jobs SET updated=? WHERE id=?",
                        &[&project::now().to_string(), &id],
                    )?;
                    let pending = "SELECT 1 FROM jobs WHERE id=? AND status='needs_decision'";
                    if !db.rows(pending, &[&id])?.is_empty() {
                        store::transition(&db, &id, "running")?;
                    }
                }
            }
        }
        Ok(())
    })
}

pub fn idle(db: &Db, seconds: u64) -> Result<()> {
    let before = project::now().saturating_sub(seconds * 1000).to_string();
    let stale = "SELECT id FROM jobs JOIN launches ON launch=token WHERE workers='idle'
        AND status IN ('running','awaiting_coordinator') AND updated<?";
    if db.rows(stale, &[&before])?.is_empty() {
        return Ok(());
    }
    db.transaction(|| {
        for id in db.rows(stale, &[&before])? {
            store::transition(db, &id, "idle")?;
        }
        Ok(())
    })
}
