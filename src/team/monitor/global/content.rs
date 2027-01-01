//! Second Enter only. No project discovery, CLI histories, linked memory,
//! policy reads or write-capable database openers.
use super::super::{live, open_snapshot, runtime, trace::clean};
use super::{Agent, Origin, Row, database, private_dir, state};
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
            Origin::Board(source, _) if self.boards.contains(source) => {
                self.read_board::<JobFields>(&runtime(&self.key).ok()?, *source)?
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
            Origin::Journal => {
                out.notes.extend(agent.metrics.journal.iter().cloned());
                if !out.notes.is_empty() {
                    out.limits
                        .push("Dziennik · maks. 48 zdarzeń, bez argumentów i wyników");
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
                        && let Some(native) = j.session_id.as_deref().filter(|s| super::valid_id(s))
                        && let Some(dir) = project(self)
                    {
                        memory(self, &dir, &agent.name, Some(native), &mut out);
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
