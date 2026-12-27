//! Second Enter only. No project discovery, CLI histories, linked memory,
//! policy reads or write-capable database openers.
use super::super::{Usage, live, open_snapshot, runtime, trace::clean};
use super::{Agent, Origin, Row, database, path_key, private_dir, state};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(in crate::team::monitor) struct Content {
    pub task: String,
    pub answer: String,
    pub error: String,
    pub notes: Vec<(u64, String)>,
    pub limits: Vec<&'static str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Info {
    name: String,
    backend: String,
    status: String,
    error: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Notes {
    task: String,
    file: Option<String>,
    events: Vec<(u64, String)>,
}
#[derive(Deserialize)]
struct Current {
    text: String,
    from: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct JobFields {
    profile: Option<Info>,
    info: Info,
    generation: Option<u64>,
    current: Option<Current>,
    activity: Notes,
    result: String,
    session_id: Option<String>,
}

impl Row {
    fn fields(&self, agent: &Agent) -> Option<JobFields> {
        let entries = match &agent.origin {
            Origin::Board(source, _)
                if self.boards.contains(source) || self.preview.as_ref() == Some(source) =>
            {
                self.read_board::<JobFields>(&runtime(&self.key), *source)?
            }
            Origin::Saved(native, signature) => {
                if !self.saved.is_empty() && self.saved.as_slice() != [(native.clone(), *signature)]
                {
                    return None;
                }
                // The live host can be between MCP connections. The roster
                // validated this exact archive header even outside history.
                let selected = Row {
                    saved: vec![(native.clone(), *signature)],
                    ..Default::default()
                };
                selected.team_agents(&state().ok()??)?
            }
            _ => return None,
        };
        let mut matches = entries.into_iter().filter(|j| {
            let generation_matches = match agent.origin {
                Origin::Board(_, generation) => j.generation.unwrap_or_default() == generation,
                _ => true,
            };
            let p = j.profile.as_ref().unwrap_or(&j.info);
            p.name == agent.name
                && (p.backend.is_empty() || p.backend == agent.cli)
                && (j.info.name.is_empty() || j.info.name == p.name)
                && generation_matches
        });
        let job = matches.next()?;
        matches.next().is_none().then_some(job)
    }

    pub(in crate::team::monitor) fn content(&self, agent: &Agent) -> Content {
        let mut out = Content::default();
        match agent.origin {
            Origin::Service => {
                out.limits
                    .push("Usługa · do 100 zmian stanu, treść w szczegółach wykonawcy");
                if service(self, agent, &mut out).is_none() {
                    out.limits.push("Brak zweryfikowanych zdarzeń usługi");
                }
            }
            Origin::Coordinator if self.queue => {
                if service(self, agent, &mut out).is_none() {
                    out.limits.push("Brak zweryfikowanych danych zlecenia");
                }
            }
            Origin::Coordinator if self.private => {
                out.limits
                    .push("Sesja prywatna · bez hooków i pamięci projektu");
            }
            Origin::Coordinator => {
                if let Some(dir) = project(self) {
                    if let Some(hook) = last_hook(&dir, &self.id) {
                        out.notes.push((
                            hook.at,
                            format!(
                                "Hook · {} {} {} {}",
                                clean(&hook.status),
                                clean(&hook.model.unwrap_or_default()),
                                clean(&hook.tool.unwrap_or_default()),
                                clean(&hook.file.unwrap_or_default())
                            ),
                        ));
                    }
                    if self.saved.len() <= 1 {
                        memory(
                            self,
                            &dir,
                            "coordinator",
                            self.saved.first().map(|(native, _)| native.as_str()),
                            &mut out,
                        );
                    }
                }
                out.limits
                    .push("Koordynator · tylko dostępne hooki i pamięć tej sesji");
            }
            Origin::Journal | Origin::Queue => {
                out.notes.extend(agent.metrics.journal.iter().cloned());
                if !out.notes.is_empty() {
                    out.limits
                        .push("Dziennik · maks. 48 zdarzeń, bez argumentów i wyników");
                }
                if self.queue
                    && (self.host == "service" || agent.name == "coordinator")
                    && service(self, agent, &mut out).is_none()
                {
                    out.limits.push("Brak zweryfikowanych danych zlecenia");
                }
            }
            Origin::Board(..) | Origin::Saved(..) => {
                if let Some(j) = self.fields(agent) {
                    out.notes.extend(agent.metrics.journal.iter().cloned());
                    out.task = j
                        .current
                        .filter(|t| t.from.as_deref().is_none_or(|f| f == "coordinator"))
                        .map(|t| t.text)
                        .unwrap_or(j.activity.task);
                    out.error = j.info.error.unwrap_or_default();
                    let mut answer = j.result;
                    let mut exact = false;
                    if let Origin::Board(source, generation) = agent.origin
                        && generation != 0
                        && let Ok(detail) =
                            live::fetch(&self.key, &self.id, source, &agent.name, generation)
                    {
                        if !detail.task.is_empty() {
                            out.task = detail.task;
                        }
                        answer = detail.result;
                        exact = !detail.ops.is_empty();
                        if detail.clipped {
                            out.limits.push("Ucięto · ostatnie 48 operacji");
                        }
                        for op in detail.ops {
                            let end = op
                                .end
                                .map(|ms| format!("+{} ms", ms.saturating_sub(op.ms)))
                                .unwrap_or_default();
                            let result = if op.result.is_empty() {
                                "brak wyniku"
                            } else {
                                &op.result
                            };
                            out.notes.push((
                                op.ms,
                                format!("{}\n  → {end} {}", clean(&op.what), clean(result)),
                            ));
                        }
                    }
                    if !exact {
                        out.limits
                            .push("Migawka · do 24 skrótów, bez pełnych argumentów i wyników");
                        if let Some(path) = j.activity.file {
                            out.notes.push((0, format!("Plik · {}", clean(&path))));
                        }
                    }
                    for (sec, note) in j.activity.events.into_iter().rev().take(24).rev() {
                        if matches!(
                            note.as_str(),
                            "ponawia połączenie"
                                | "błąd połączenia"
                                | "błąd narzędzia"
                                | "pyta koordynatora"
                                | "w kolejce"
                        ) || (!exact && super::agents::known(&note))
                        {
                            out.notes.push((sec.saturating_mul(1000), clean(&note)));
                        }
                    }
                    match j.info.status.as_str() {
                        "failed" | "timeout" | "stopped" => {
                            if !answer.is_empty() {
                                out.error = answer
                            }
                        }
                        "done" | "waiting" => out.answer = answer,
                        _ => (),
                    }
                    if !self.private
                        && !self.queue
                        && let Some(native) = j.session_id.as_deref().filter(|s| super::valid_id(s))
                        && let Some(dir) = project(self)
                    {
                        memory(self, &dir, &agent.name, Some(native), &mut out);
                    }
                    if self.queue
                        && (self.host == "service" || agent.name == "coordinator")
                        && service(self, agent, &mut out).is_none()
                    {
                        out.limits.push("Brak zweryfikowanych danych zlecenia");
                    }
                } else {
                    out.limits.push("Źródło zmienione lub niejednoznaczne");
                }
            }
        }
        out.notes.sort_by_key(|(t, _)| *t);
        for s in [&mut out.task, &mut out.answer, &mut out.error] {
            *s = clean(s)
        }

        out
    }
}

fn project(row: &Row) -> Option<PathBuf> {
    let projects = state().ok()??.join("projects");
    if !private_dir(&projects).ok()? {
        return None;
    }
    let dir = projects.join(&row.key);
    private_dir(&dir).ok()?.then_some(dir)
}

#[derive(Deserialize)]
struct Hook {
    at: u64,
    status: String,
    model: Option<String>,
    tool: Option<String>,
    file: Option<String>,
}
fn last_hook(dir: &Path, id: &str) -> Option<Hook> {
    let file = open_snapshot(&dir.join(format!("live-{id}.json"))).ok()?;
    serde_json::from_reader(file).ok()
}

#[derive(Deserialize)]
struct Turn {
    team: String,
    agent: String,
    session: Option<String>,
    ts_ms: u64,
    question: String,
    answer: Option<String>,
    duration_ms: Option<u64>,
    model: Option<String>,
    file: Option<String>,
}

fn memory(row: &Row, dir: &Path, name: &str, native: Option<&str>, out: &mut Content) {
    #[derive(Deserialize)]
    struct Policy {
        enabled: bool,
    }
    let policy = dir.join("memory.json");
    match std::fs::symlink_metadata(&policy) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        _ if open_snapshot(&policy)
            .ok()
            .and_then(|f| serde_json::from_reader::<_, Policy>(f).ok())
            .is_some_and(|p| p.enabled) => {}
        _ => return,
    }
    let Ok(turns) = database::snapshot(dir, "memory.sqlite", |db| {
        let mut turns = Vec::new();
        if name == "coordinator" {
            turns.extend(db.rows(
                "SELECT data FROM pending WHERE team=? ORDER BY rowid DESC LIMIT 1",
                &[&row.id],
            )?);
        }
        let sql = "SELECT data FROM turns WHERE team=? AND agent=?
            AND json_valid(data) AND json_extract(data,'$.kind') IS NULL
            ORDER BY id DESC LIMIT 12";
        turns.extend(db.rows(sql, &[&row.id, name])?);
        Ok(turns)
    }) else {
        return;
    };
    for s in turns {
        let Ok(t) = serde_json::from_str::<Turn>(&s) else {
            continue;
        };
        if t.team != row.id
            || t.agent != name
            || native.is_some_and(|id| t.session.as_deref() != Some(id))
        {
            continue;
        }
        let answer = t.answer.unwrap_or_default();
        if name == "coordinator" && out.task.is_empty() {
            out.task = t.question;
            out.answer = answer;
            let duration = t
                .duration_ms
                .map(|n| format!("{n} ms"))
                .unwrap_or_else(|| "—".into());
            out.notes.push((
                t.ts_ms,
                format!(
                    "Pamięć · {} · tura {duration}",
                    clean(&t.model.unwrap_or_default())
                ),
            ));
        } else if out.task != t.question || out.answer != answer {
            out.notes.push((
                t.ts_ms,
                format!(
                    "Pamięć · {} {} → {}",
                    clean(&t.file.unwrap_or_default()),
                    clean(&t.question),
                    clean(&answer)
                ),
            ));
        }
    }
}

type Profile = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<Usage>,
    Option<Usage>,
);

// A finished job stores a list of answers, a refused one {"error": reason}.
// Any other value must not fail the query and hide the job's agents and task.
macro_rules! answers {
    () => {
        "CASE WHEN json_valid(result) THEN
            CASE json_type(result) WHEN 'array' THEN result END END"
    };
}
macro_rules! refusal {
    () => {
        "CASE WHEN json_valid(result) THEN
            CASE json_type(result,'$.error') WHEN 'text' THEN json_extract(result,'$.error') END END"
    };
}

// The session level needs only public identity and counters. In particular do not
// select the request key, task, prompt, answer or even a complete spec.
const PROFILES: &str = concat!(
    "SELECT json_array(json_extract(spec,'$[0]'),
    json_array(json_extract(a.value,'$.name'),json_extract(a.value,'$.backend'),
    coalesce(json_extract(r.value,'$.model'),json_extract(a.value,'$.model')),
    coalesce(json_extract(r.value,'$.effort'),json_extract(r.value,'$.effort_label'),json_extract(a.value,'$.effort')),
    json_extract(r.value,'$.usage'),json_extract(r.value,'$.turn_usage')))
    FROM jobs j, json_each(j.spec,'$[1].agents') a
    LEFT JOIN json_each(",
    answers!(),
    ") r ON json_extract(r.value,'$.agent')=json_extract(a.value,'$.name')
    WHERE j.team=?1 AND j.id=?1 AND request IS NOT NULL"
);

pub(super) fn queue_profiles(row: &Row) -> Option<Vec<Profile>> {
    profiles(&state().ok()??.join("service"), row)
}

fn profiles(dir: &Path, row: &Row) -> Option<Vec<Profile>> {
    let profiles =
        database::snapshot(dir, "state.sqlite", |db| db.rows(PROFILES, &[&row.id])).ok()?;
    Some(
        profiles
            .into_iter()
            .filter_map(|s| {
                let (path, profile): (PathBuf, Profile) = serde_json::from_str(&s).ok()?;
                (path.is_absolute() && path_key(&path) == row.key).then_some(profile)
            })
            .collect(),
    )
}

const EVENTS: &str = "SELECT json_array(
    CASE WHEN j.request IS NOT NULL THEN json_extract(j.spec,'$[0]') ELSE l.cwd END,
    e.id,e.ms,e.status)
    FROM events e JOIN jobs j ON e.id=j.id AND e.team=j.team
    LEFT JOIN launches l ON l.token=j.launch AND l.team=j.team
    WHERE j.team=? ORDER BY e.seq DESC LIMIT 100";
const COORDINATOR: &str = concat!(
    "SELECT json_array(json_extract(spec,'$[0]'),
    json_extract(spec,'$[1].coordinator.prompt'),
    (SELECT json_extract(value,'$.answer') FROM json_each(",
    answers!(),
    ") WHERE json_extract(value,'$.agent')=?2),",
    refusal!(),
    ") FROM jobs WHERE team=?1 AND id=?1 AND request IS NOT NULL"
);
const AGENT: &str = concat!(
    "SELECT json_array(json_extract(spec,'$[0]'),
    json_extract(a.value,'$.task'),
    (SELECT json_extract(value,'$.answer') FROM json_each(",
    answers!(),
    ") WHERE json_extract(value,'$.agent')=?2),",
    refusal!(),
    ") FROM jobs j, json_each(j.spec,'$[1].agents') a
    WHERE j.team=?1 AND j.id=?1 AND request IS NOT NULL AND json_extract(a.value,'$.name')=?2"
);

fn service(row: &Row, agent: &Agent, out: &mut Content) -> Option<()> {
    service_job(&state().ok()??.join("service"), row, agent, out)
}

fn service_job(dir: &Path, row: &Row, agent: &Agent, out: &mut Content) -> Option<()> {
    if agent.origin == Origin::Service {
        let events =
            database::snapshot(dir, "state.sqlite", |db| db.rows(EVENTS, &[&row.id])).ok()?;
        for s in events.into_iter().rev() {
            let (path, id, ms, status): (PathBuf, String, u64, String) =
                serde_json::from_str(&s).ok()?;
            if path.is_absolute()
                && path_key(&path) == row.key
                && row.jobs.iter().any(|j| j.id == id)
            {
                out.notes
                    .push((ms, format!("{id} · {}", database::status(Some(status)))));
            }
        }
        return Some(());
    }
    let (sql, name) = match agent.origin {
        Origin::Coordinator => (COORDINATOR, "codex"),
        Origin::Board(source, _) if row.preview == Some(source) => (COORDINATOR, "codex"),
        _ if row.host == "service" => (AGENT, agent.name.as_str()),
        _ => return None,
    };
    let rows = database::snapshot(dir, "state.sqlite", |db| db.rows(sql, &[&row.id, name])).ok()?;
    let [fields] = rows.as_slice() else {
        return None;
    };
    let (path, task, answer, error): (PathBuf, String, Option<String>, Option<String>) =
        serde_json::from_str(fields).ok()?;
    if !path.is_absolute() || path_key(&path) != row.key {
        return None;
    }
    out.task = task;
    if let Some(answer) = answer {
        out.answer = answer;
    }
    if let Some(error) = error {
        out.error = error;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::{db::Db, journal};
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn every_result_shape_keeps_the_agents_task_and_refusal_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join("state.sqlite");
        drop(journal::open(&path, true).unwrap());
        let db = Db::open(&path, 1000).unwrap();
        for sql in [
            "CREATE TABLE jobs(id TEXT,team TEXT,request TEXT,spec TEXT,result TEXT)",
            "PRAGMA user_version=1",
        ] {
            db.run(sql, &[]).unwrap();
        }
        let agents = json!(["/chosen",{"mcp":"submit","agents":[
            {"name":"a","backend":"codex","model":"old","task":"check"}]}])
        .to_string();
        let edit = json!(["/chosen",{"mcp":"submit",
            "coordinator":{"write":true,"prompt":"edit"}},[1,2]])
        .to_string();
        let refused = json!({"error":"a: missing effort"}).to_string();
        let done = json!([{"agent":"a","answer":"ready","model":"new",
            "usage":{"input":100,"cached":70,"output":20,"total":120},
            "turn_usage":{"input":15,"cached":5,"output":2,"total":17}}])
        .to_string();
        // An empty string stands for a job without any result yet.
        let cases = [
            ("refused", refused.as_str(), "old", "", "a: missing effort"),
            ("done", done.as_str(), "new", "ready", ""),
            ("pending", "", "old", "", ""),
            ("unknown", "null", "old", "", ""),
            ("damaged", "{", "old", "", ""),
        ];
        let insert = "INSERT INTO jobs VALUES(?1,?1,'key',?2,nullif(?3,''))";
        for (id, result, ..) in cases {
            db.run(insert, &[id, &agents, result]).unwrap();
            db.run(insert, &[&format!("{id}-edit"), &edit, result])
                .unwrap();
        }
        drop(db);
        let row = |id: String, host| Row {
            key: path_key(Path::new("/chosen")),
            id,
            host,
            queue: true,
            ..Default::default()
        };
        let agent = |origin| Agent {
            origin,
            name: "a".into(),
            ..Default::default()
        };
        for (id, _, model, answer, error) in cases {
            let r = row(id.into(), "service");
            let found = profiles(dir, &r).unwrap();
            assert_eq!(found.len(), 1, "{id}");
            assert_eq!(found[0].4.map(|u| u.total), (id == "done").then_some(120));
            assert_eq!(found[0].5.map(|u| u.total), (id == "done").then_some(17));
            assert_eq!(
                (found[0].0.as_str(), found[0].2.as_deref()),
                ("a", Some(model))
            );
            let mut out = Content::default();
            service_job(dir, &r, &agent(Origin::Queue), &mut out).unwrap();
            assert_eq!(out.task, "check", "{id}");
            assert_eq!((out.answer.as_str(), out.error.as_str()), (answer, error));

            let r = row(format!("{id}-edit"), "codex");
            let mut out = Content::default();
            service_job(dir, &r, &agent(Origin::Coordinator), &mut out).unwrap();
            assert_eq!((out.task.as_str(), out.error.as_str()), ("edit", error));
        }
    }
}
