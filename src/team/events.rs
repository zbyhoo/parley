//! Team-local event log. Only the MCP server mutates the queue.
use super::{Job, Team, diagnostics, project};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Event {
    pub id: u64,
    pub ts_ms: u64,
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    pub turn: u64,
    pub kind: String,
    pub code: String,
    pub summary: String,
    pub hint: String,
    pub may_have_changed_files: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Pending {
    pub event: Event,
    /// Only present if the display name had to be shortened at creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_agent: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub woken: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notified: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Events {
    // Lives with this team across wait acknowledgements and chat switches.
    #[serde(skip)]
    pub attention: super::wake::Progress,
    #[serde(skip_serializing_if = "is_one")]
    pub next_id: u64,
    #[serde(skip_serializing_if = "is_one")]
    pub next_turn: u64,
    #[serde(skip_serializing_if = "VecDeque::is_empty")]
    pub pending: VecDeque<Pending>,
    /// Window identity -> (renewal, exhaustion already reported). Survives ack.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub quota_alerts: BTreeMap<String, (Option<u64>, bool)>,
    /// Window identity -> renewal for tight short-window warning. Survives ack.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quota_tight_alerts: BTreeMap<String, Option<u64>>,
    /// Pool identity -> renewal for behind-pace warning. Survives ack and restart.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quota_behind_alerts: BTreeMap<String, Option<u64>>,
}

fn is_one(n: &u64) -> bool {
    *n == 1
}

impl Default for Events {
    fn default() -> Self {
        Self {
            attention: Default::default(),
            next_id: 1,
            next_turn: 1,
            pending: VecDeque::new(),
            quota_alerts: BTreeMap::new(),
            quota_tight_alerts: BTreeMap::new(),
            quota_behind_alerts: BTreeMap::new(),
        }
    }
}

impl Events {
    /// The last waiting event of an agent. Others, e.g. limits, are not work.
    pub fn worked_ms(&self) -> Option<u64> {
        let agents = self.pending.iter().filter(|p| p.event.agent.is_some());
        agents.map(|p| p.event.ts_ms).max()
    }

    pub fn is_default(&self) -> bool {
        self.next_id == 1
            && self.next_turn == 1
            && self.pending.is_empty()
            && self.quota_behind_alerts.is_empty()
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct TurnSummary {
    pub turn: u64,
    pub status: String,
    pub code: String,
    pub duration_ms: u64,
    pub tools: u32,
    pub total: Option<u64>,
    pub output: Option<u64>,
}

impl Pending {
    pub fn matches_agent(&self, job: &Job) -> bool {
        self.source_agent.as_ref().or(self.event.agent.as_ref()) == Some(&job.profile.name)
    }

    pub fn matches_turn(&self, job: &Job, turn: u64) -> bool {
        self.event.turn == turn && self.matches_agent(job)
    }

    pub fn matches(&self, job: &Job) -> bool {
        self.matches_turn(job, job.turn)
    }
}

impl Events {
    pub fn push(&mut self, job: Option<&Job>, kind: &str, code: &str) {
        self.push_with_notification(job, kind, code, false);
    }

    pub fn push_with_notification(
        &mut self,
        job: Option<&Job>,
        kind: &str,
        code: &str,
        notified: bool,
    ) -> Option<&mut Event> {
        self.attention.worked |= job.is_some();
        let id = self.next_id;
        self.next_id = id.checked_add(1)?;
        let name = job.map(|j| j.profile.name.as_str());
        // Validated names are ASCII. Never resolve a truncated name as an agent.
        let source_agent = name.filter(|n| n.len() > 64).map(str::to_owned);
        let agent = name.map(|n| {
            if n.len() > 64 {
                format!("{}…", &n[..61])
            } else {
                n.into()
            }
        });
        let mut summary = match kind {
            "result" => "Wynik gotowy",
            "question" => "Potrzebna decyzja użytkownika",
            "silence" => "Brak postępu w strumieniu CLI",
            "loop" => "Narzędzie powtarza tę samą operację",
            "save_error" => "Nie zapisano stanu zespołu. Sprawdź miejsce i uprawnienia.",
            _ => diagnostics::cause(code).unwrap_or("Błąd agenta"),
        }
        .to_owned();
        // A restored job can bypass the stream parser. Never display a
        // truncated or redacted prefix as if it were the operation name.
        if kind == "permission_denied"
            && let Some(action) = job.and_then(|j| j.info["denied_action"].as_str())
            && (1..=64).contains(&action.len())
            && !action.starts_with('-')
            // At most one slash, between an MCP server and its tool.
            && action.split('/').count() <= 2
            && action.split('/').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            })
            && diagnostics::clean(action, 64) == action
        {
            summary.push_str(&format!(" ({action})"));
        }
        let mut hint = match (name, kind) {
            (Some(n), _) if n.len() > 64 => format!("list() / wait(ack=[{id}])"),
            (Some(n), "result" | "error" | "question" | "limit") => {
                format!("wait(name={n}, ack=[{id}])")
            }
            (Some(n), "loop" | "silence" | "permission_denied") => {
                format!("inspect(name={n}, section=operations)")
            }
            (Some(n), "interrupted") => format!("list(name={n})"),
            (_, "unavailable") => "models()".into(),
            _ => format!("wait(ack=[{id}])"),
        };
        if kind == "limit" && matches!(code, "rate_limit" | "usage_limit" | "provider_limit") {
            hint.push_str(". Check progress and file changes first. Have a new agent finish the rest under the quota rules.");
        }
        // A queued job still carries the number of its previous launch.
        let unstarted = code == "model_required"
            || (kind == "interrupted" && job.is_some_and(|j| j.info["status"] == "queued"));
        let event = Event {
            id,
            ts_ms: project::now(),
            agent,
            backend: None,
            turn: if unstarted {
                0
            } else {
                job.map_or(0, |j| j.turn)
            },
            kind: kind.into(),
            code: code.into(),
            summary,
            hint,
            may_have_changed_files: job.is_some_and(|j| {
                !unstarted
                    && code != "launch_failed"
                    && kind != "unavailable"
                    && (j.info["permissions"] != "read-only"
                        || !super::config::BUILTINS.contains(&j.profile.backend.as_str()))
            }),
        };
        debug_assert!(json!(event).to_string().len() <= 576);
        self.pending.push_back(Pending {
            event,
            source_agent,
            woken: false,
            notified,
        });
        self.pending.back_mut().map(|p| &mut p.event)
    }

    fn page(&self) -> Value {
        let events: Vec<_> = self
            .pending
            .iter()
            .filter(|p| p.event.kind != "result")
            .chain(self.pending.iter().filter(|p| p.event.kind == "result"))
            .take(10)
            .map(|p| &p.event)
            .collect();
        let mut page = json!({"events":events,"remaining":self.pending.len()-events.len()});
        if !events.is_empty() {
            let ids: Vec<_> = events.iter().map(|e| e.id).collect();
            page["hint"] = json!(format!("wait(ack={})", json!(ids)));
        }
        page
    }

    fn due(&self, now: u64, notify: bool, busy: bool) -> Vec<u64> {
        if notify {
            return self
                .pending
                .iter()
                .filter(|p| !p.notified && now.saturating_sub(p.event.ts_ms) >= 60_000)
                .map(|p| p.event.id)
                .collect();
        }
        let pending = self.pending.iter().filter(|p| !p.woken);
        // Every result wakes, not only the last one of the team. Join events
        // that come close together, measured from the first one.
        let alarm = pending.clone().find(|p| p.event.kind != "result");
        let first = alarm.or_else(|| pending.clone().next().filter(|_| busy));
        if first.is_some_and(|p| now.saturating_sub(p.event.ts_ms) < 2000) {
            return vec![];
        }
        pending.map(|p| p.event.id).collect()
    }
}

impl Team {
    pub fn event_block(&self) -> Value {
        self.events.page()
    }

    pub fn has_alarm(&self) -> bool {
        self.events.pending.iter().any(|p| p.event.kind != "result")
    }

    pub fn ack_events(&mut self, ids: &[u64]) -> Result<()> {
        ensure!((1..=10).contains(&ids.len()), "ack requires 1–10 event IDs");
        for (i, &id) in ids.iter().enumerate() {
            ensure!(
                id > 0 && id < self.events.next_id && !ids[..i].contains(&id),
                "invalid or duplicate event ID"
            );
        }
        // Keep only the removed rows for rollback. A failed checkpoint may
        // append save_error, which must survive this rollback.
        let mut removed = Vec::new();
        for id in ids {
            let pending = &mut self.events.pending;
            if let Ok(index) = pending.binary_search_by_key(id, |p| p.event.id) {
                removed.push((index, pending.remove(index).unwrap()));
            }
        }
        let useful = removed
            .iter()
            .any(|(_, p)| matches!(p.event.kind.as_str(), "result" | "question"));
        if !removed.is_empty() && !self.checkpoint() {
            for (index, p) in removed.into_iter().rev() {
                self.events.pending.insert(index, p);
            }
            bail!("cannot save acknowledgement, retry wait with the same ack")
        }
        if useful {
            super::wake::progress();
        }
        Ok(())
    }

    pub fn reserve_wake(&mut self, ids: &[u64], notify: bool) -> Result<bool> {
        if self.store.is_none() || ids.is_empty() {
            return Ok(false);
        }
        let mut changed = vec![];
        for id in ids {
            if let Ok(i) = self.events.pending.binary_search_by_key(id, |p| p.event.id) {
                let p = &mut self.events.pending[i];
                let flag = if notify {
                    &mut p.notified
                } else {
                    &mut p.woken
                };
                if !*flag {
                    *flag = true;
                    changed.push(i);
                }
            }
        }
        if changed.is_empty() {
            return Ok(false);
        }
        if !self.checkpoint() {
            for i in changed {
                let p = &mut self.events.pending[i];
                if notify {
                    p.notified = false;
                } else {
                    p.woken = false;
                }
            }
            bail!("cannot save wake reservation")
        }
        Ok(true)
    }

    /// Undo reserve_wake for events whose signal was never delivered.
    pub fn release_wake(&mut self, ids: &[u64]) {
        let mut changed = false;
        for p in &mut self.events.pending {
            if p.woken && ids.contains(&p.event.id) {
                p.woken = false;
                changed = true;
            }
        }
        if changed {
            self.checkpoint();
        }
    }

    pub fn due_events(&self, now_ms: u64, notify: bool) -> Vec<u64> {
        self.events.due(now_ms, notify, self.has_active_work())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::Task;

    #[test]
    fn provider_limits_require_checking_progress_before_handoff() {
        let job = Job::new(Task {
            name: "a".repeat(64),
            ..Default::default()
        });
        let mut events = Events::default();
        for code in [
            "rate_limit",
            "usage_limit",
            "provider_limit",
            "budget_limit",
        ] {
            events.push(Some(&job), "limit", code);
            let event = events.pending.pop_back().unwrap().event;
            assert!(event.hint.starts_with("wait(name="));
            assert_eq!(
                event.hint.contains("Check progress and file changes first"),
                code != "budget_limit"
            );
            assert_eq!(event.hint.contains("new agent"), code != "budget_limit");
            assert!(json!(event).to_string().len() <= 576);
        }
    }

    #[test]
    fn denial_summary_only_includes_a_safe_operation_name() {
        let mut job = Job::new(Task {
            name: "a".repeat(64),
            ..Default::default()
        });
        job.turn = u64::MAX - 1;
        let mut events = Events {
            next_id: u64::MAX - 20,
            ..Default::default()
        };
        let mut summary = |action: Value| {
            job.info["denied_action"] = action;
            events.push(Some(&job), "permission_denied", "permission_denied");
            let event = events.pending.pop_back().unwrap().event;
            assert!(event.summary.len() <= 240);
            assert!(json!(event).to_string().len() <= 576);
            event.summary
        };
        assert_eq!(summary(json!("read_file")), "odmowa uprawnień (read_file)");
        assert_eq!(summary(json!("Ray/ping")), "odmowa uprawnień (Ray/ping)");
        assert!(summary(json!("x".repeat(64))).contains(&"x".repeat(64)));
        for unsafe_action in [
            Value::Null,
            json!(""),
            json!("read_file /private/location"),
            json!("/file"),
            json!("dir/sub/file"),
            json!("--verbose"),
            json!("read_file(arg)"),
            json!("sk-testExample123"),
            json!("x".repeat(65)),
        ] {
            assert_eq!(summary(unsafe_action), "odmowa uprawnień");
        }
    }

    #[test]
    fn alarms_precede_results_and_fit_even_with_long_names_and_large_numbers() {
        let mut events = Events {
            next_id: u64::MAX - 22,
            ..Default::default()
        };
        let mut job = Job::new(Task {
            name: "x".repeat(200),
            ..Default::default()
        });
        job.turn = u64::MAX - 1;
        for _ in 0..11 {
            events.push(Some(&job), "result", "completed");
        }
        for _ in 0..10 {
            events.push(Some(&job), "permission_denied", "permission_denied");
        }
        let page = events.page();
        assert_eq!(page["remaining"], 11);
        assert!(page.to_string().len() <= 6144);
        for e in page["events"].as_array().unwrap() {
            assert_eq!(e["kind"], "permission_denied");
            assert!(e.to_string().len() <= 576);
        }
        assert_eq!(
            events.pending[0].source_agent.as_ref(),
            Some(&job.profile.name)
        );
        assert!(events.due(0, false, false).is_empty());
        for p in &mut events.pending {
            p.event.ts_ms = 1000;
        }
        assert!(events.due(2999, false, true).is_empty());
        assert_eq!(events.due(3000, false, true).len(), 21);
        for p in &mut events.pending {
            p.woken = true;
        }
        assert!(events.due(61000, false, false).is_empty());
        assert_eq!(events.due(61000, true, true).len(), 21);
    }
}
