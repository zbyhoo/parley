//! Interactive sessions retain their own terminal and MCP owner. Only a
//! matching coordinator hook can finish a prompt. A worker can only block it.
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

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
                (SELECT token FROM launches WHERE team=? AND host=? AND native=? AND cwd=?)
                ORDER BY rowid DESC";
            for (index, id) in db
                .rows(stale, &[team, host, native, cwd])?
                .iter()
                .enumerate()
            {
                if index == 0 && pending(&db, id)?.is_some() {
                    // Same native chat, fresh hook token. Do not replay the turn
                    // or let the old launch answer it after a resume.
                    db.run("UPDATE jobs SET launch=? WHERE id=?", &[&token, id])?;
                } else {
                    close(&db, id, "uncertain")?;
                }
            }
        }
        let insert = "INSERT INTO launches(token,team,host,native,cwd) VALUES(?,?,?,?,?)";
        db.run(insert, &[&token, team, host, native.unwrap_or(""), cwd])
    })?;
    Ok(Some(token))
}

fn close(db: &Db, id: &str, status: &str) -> Result<()> {
    db.run("UPDATE jobs SET closed=1,result=NULL WHERE id=?", &[id])?;
    store::transition(db, id, status)
}

// Keep the source on the private question itself: a launch (and its
// workers flag) can disappear while the same turn is still open.
fn pending(db: &Db, id: &str) -> Result<Option<Vec<Value>>> {
    let sql = "SELECT coalesce(result,'null') FROM jobs WHERE id=? AND status='needs_decision'";
    db.rows(sql, &[id])?
        .pop()
        .map(|raw| Ok(serde_json::from_str::<Option<Vec<Value>>>(&raw)?.unwrap_or_default()))
        .transpose()
}

fn tool_id(input: &Value) -> Option<String> {
    input["tool_use_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(|id| format!("id:{id}"))
}

// PermissionRequest may omit tool_use_id. Match the name AND arguments
// without writing a command, file or other tool input into the database.
fn tool_fingerprint(input: &Value) -> Option<String> {
    let name = input["tool_name"].as_str().filter(|s| !s.is_empty())?;
    let mut hash = DefaultHasher::new();
    (name, &input["tool_input"]).hash(&mut hash);
    Some(format!("input:{:x}", hash.finish()))
}

// Keep single keys readable from older rows. When both are available, the
// completion may still carry only one of them.
fn tool_source(input: &Value) -> Value {
    match (tool_id(input), tool_fingerprint(input)) {
        (Some(id), Some(key)) => json!({"id":id,"input":key}),
        (Some(key), None) | (None, Some(key)) => json!(key),
        (None, None) => json!("prompt"),
    }
}

fn same_id(source: &Value, id: &str) -> bool {
    source == id || source["id"] == id
}

fn resolve_tool(questions: &mut Vec<Value>, input: &Value) {
    let id = tool_id(input);
    if let Some(id) = &id {
        let before = questions.len();
        questions.retain(|q| !same_id(&q["_source"], id));
        if questions.len() != before {
            return;
        }
    }
    let Some(key) = tool_fingerprint(input) else {
        return;
    };
    // Never override conflicting IDs or guess between parallel calls.
    let mut matching = questions
        .iter()
        .map(|q| &q["_source"])
        .filter(|s| **s == key || (id.is_none() && s["input"] == key));
    if let Some(source) = matching.next().cloned()
        && matching.all(|s| *s == source)
    {
        questions.retain(|q| q["_source"] != source);
    }
}

fn worker_question(q: &Value, host: &str) -> bool {
    q["_source"] == "worker" || (q["_source"].is_null() && q["agent"] != host)
}

fn decision(db: &Db, id: &str, questions: &[Value]) -> Result<()> {
    if questions.is_empty() {
        db.run("UPDATE jobs SET result=NULL WHERE id=?", &[id])?;
        return store::transition(db, id, "running");
    }
    db.run(
        "UPDATE jobs SET result=? WHERE id=?",
        &[&serde_json::to_string(questions)?, id],
    )?;
    store::transition(db, id, "needs_decision")
}

// A hook can carry a full command, file contents or a prompt. Persist only
// explicit questions, never the hook body or arbitrary tool arguments.
fn hook_questions(host: &str, input: &Value) -> Vec<Value> {
    let mut questions = Vec::new();
    let mut add = |value: &Value| {
        if let Some(q) = value.as_str().filter(|q| !q.trim().is_empty()) {
            questions.push(json!({"agent":host,"question":q}));
        }
    };
    add(&input["question"]);
    if input["tool_name"] == "AskUserQuestion" {
        if let Some(items) = input["tool_input"]["questions"].as_array() {
            for item in items {
                add(&item["question"]);
            }
        }
    } else if input["hook_event_name"] == "Stop" && input["question"].is_null() {
        add(&input["last_assistant_message"]);
    }
    if questions.is_empty() {
        questions.push(
            json!({"agent":host,"question":"CLI nie przekazało treści pytania. Sprawdź źródłowy czat."}),
        );
    }
    questions
}

fn outcome(input: &Value) -> Option<(&'static str, bool)> {
    let event = input["hook_event_name"].as_str()?;
    if event == "PermissionRequest"
        || (event == "PreToolUse" && input["tool_name"] == "AskUserQuestion")
    {
        return Some(("needs_decision", false));
    }
    if matches!(
        event,
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" | "PostToolBatch"
    ) {
        return Some(("running", false));
    }
    if !matches!(event, "Stop" | "StopFailure") {
        return None;
    }
    // A generic completed status can accompany a partial answer.
    let mut codes = [
        input["error"]["code"].as_str(),
        input["error"].as_str(),
        input["code"].as_str(),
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
    if codes
        .clone()
        .any(|c| matches!(c, "denied" | "permission_denied"))
    {
        return Some(("denied", true));
    }
    if event == "StopFailure"
        || !input["error"].is_null()
        || input["is_error"] == true
        || codes.clone().any(|c| matches!(c, "error" | "failed"))
    {
        return Some(("failed", true));
    }
    if codes
        .clone()
        .any(|c| matches!(c, "needs_confirmation" | "needs_decision"))
    {
        return Some(("needs_decision", false));
    }
    if !codes.all(|c| {
        matches!(
            c,
            "" | "done" | "success" | "completed" | "stop" | "end_turn"
        )
    }) || !input["last_assistant_message"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return Some(("awaiting_coordinator", false));
    }
    // A final answer is evidence of a reply, never proof that its contents are correct.
    Some(("coordinator_finished", true))
}

#[test]
fn explicit_tool_questions_are_retained_without_other_arguments() {
    let input = json!({"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion",
        "tool_input":{"questions":[{"question":"First?","options":["SECRET"]},{"question":"Second?"}]}});
    assert_eq!(outcome(&input), Some(("needs_decision", false)));
    assert_eq!(
        hook_questions("claude", &input),
        vec![
            json!({"agent":"claude","question":"First?"}),
            json!({"agent":"claude","question":"Second?"}),
        ]
    );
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
        assert_eq!(outcome(&input), Some((expected, true)), "{reason}");
    }
}

pub fn hook(host: &str, team: &str, native: &str, turn: &str, input: &Value) -> Result<()> {
    let token = crate::team::route::token(team)?;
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
        let Some((status, closed)) = outcome(input) else {
            return Ok(());
        };
        let find = "SELECT id FROM jobs WHERE launch=? AND coalesce(turn,'')=? AND closed=0";
        let Some(id) = db.rows(find, &[&token, turn])?.pop() else {
            return Ok(());
        };
        if closed && status != "coordinator_finished" {
            return close(&db, &id, status);
        }
        let current = pending(&db, &id)?;
        if status == "needs_decision" {
            let mut questions = current.unwrap_or_default();
            let source = tool_source(input);
            if let Some(id) = tool_id(input) {
                questions.retain(|q| !same_id(&q["_source"], &id));
            } else {
                questions.retain(|q| q["_source"] != source);
            }
            for mut q in hook_questions(host, input) {
                q["_source"] = source.clone();
                questions.push(q);
            }
            return decision(&db, &id, &questions);
        }
        if status == "coordinator_finished" {
            let mut questions = current.unwrap_or_default();
            // A final answer resolves the host's prompts, never a worker's.
            // Legacy rows only have the name of the agent.
            questions.retain(|q| worker_question(q, host));
            if questions.is_empty() && workers == "idle" {
                return close(&db, &id, status);
            }
            if !questions.is_empty() {
                return decision(&db, &id, &questions);
            }
            db.run("UPDATE jobs SET result=NULL WHERE id=?", &[&id])?;
            return store::transition(&db, &id, "awaiting_coordinator");
        }
        if let Some(mut questions) = current {
            let before = questions.len();
            match input["hook_event_name"].as_str() {
                Some("PostToolUse" | "PostToolUseFailure" | "PermissionDenied") => {
                    resolve_tool(&mut questions, input)
                }
                Some("PostToolBatch") => {
                    if let Some(calls) = input["tool_calls"].as_array() {
                        for call in calls {
                            resolve_tool(&mut questions, call);
                        }
                    }
                }
                _ => {}
            }
            if questions.len() != before {
                return decision(&db, &id, &questions);
            }
            return Ok(());
        }
        store::transition(&db, &id, status)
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
    bound: bool,
    last: &'static str,
    questions: Vec<Value>,
}
impl Observer {
    pub fn new(team: &Team) -> Option<Self> {
        std::env::var_os("PARLEY_LAUNCH")?;
        Some(Self {
            team: team.id.clone(),
            bound: false,
            last: "unknown",
            questions: Vec::new(),
        })
    }
    pub fn update(&mut self, team: &Team) {
        if self.team != team.id {
            return;
        }
        let bound = team.store.is_some();
        let has = |state: &str| team.jobs.iter().any(|j| j.info["status"] == state);
        let questions = coordinator::questions(team);
        let state = if !questions.is_empty() {
            "needs_decision"
        } else if has("running") || has("waiting") || has("queued") {
            "busy"
        } else {
            "idle"
        };
        // The first call can bind and remove the last question in one step,
        // leaving the same idle state we observed before bind.
        if (self.bound != bound || self.last != state || self.questions != questions)
            && self
                .workers(state, &questions, bound.then_some(&team.coordinator))
                .is_ok()
        {
            self.bound = bound;
            self.last = state;
            self.questions = questions;
        }
    }
}
impl Drop for Observer {
    fn drop(&mut self) {
        let _ = self.workers("disconnected", &[], None);
    }
}

impl Observer {
    fn workers(&self, state: &str, questions: &[Value], bound_host: Option<&str>) -> Result<()> {
        let team = self.team.as_str();
        let token = crate::team::route::token(team)?;
        let db = store::database()?;
        db.transaction(|| {
            db.run(
                "UPDATE launches SET workers=? WHERE token=? AND team=?",
                &[state, &token, team],
            )?;
            let find = "SELECT id FROM jobs WHERE team=? AND launch=? AND closed=0";
            for id in db.rows(find, &[team, &token])? {
                let current = pending(&db, &id)?;
                let was_pending = current.is_some();
                let mut all = current.unwrap_or_default();
                let before = all.len();
                if let Some(host) = bound_host {
                    all.retain(|q| !worker_question(q, host));
                }
                if all.len() != before || !questions.is_empty() {
                    for mut q in questions.iter().cloned() {
                        q["_source"] = json!("worker");
                        if !all.contains(&q) {
                            all.push(q);
                        }
                    }
                    decision(&db, &id, &all)?;
                    continue;
                }
                if was_pending {
                    continue;
                }
                match state {
                    "busy" => store::transition(&db, &id, "running")?,
                    "disconnected" => store::transition(&db, &id, "awaiting_coordinator")?,
                    _ => {
                        db.run(
                            "UPDATE jobs SET updated=? WHERE id=?",
                            &[&project::now().to_string(), &id],
                        )?;
                    }
                }
            }
            Ok(())
        })
    }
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
