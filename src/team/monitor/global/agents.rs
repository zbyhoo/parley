//! Agent metadata for one explicitly opened TUI row. Never deserialize Job,
//! Activity or an untyped info object here, even for an old team file.

use super::super::{Sample, Usage, label, open_snapshot, process, trace};
use super::metrics::Metrics;
use super::{Board, Catalog, Row, private_dir, project_key, runtime, stamp, state, valid_id};
use crate::team::{diagnostics, journal, validate_name};
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::Path;

#[derive(Default)]
pub(in crate::team::monitor) struct Roster {
    pub source: Source,
    pub partial: bool,
    pub agents: Vec<Agent>,
}

#[derive(Default, Clone, Copy)]
pub(in crate::team::monitor) enum Source {
    #[default]
    Missing,
    Live,
    Team,
    Journal,
}

#[derive(Default, Clone, PartialEq, Eq)]
pub(in crate::team::monitor) enum Origin {
    #[default]
    Journal,
    Board((u64, u32), u64),
    Saved(String, super::Stamp),
    Coordinator,
}

#[derive(Default)]
pub(in crate::team::monitor) struct Agent {
    pub origin: Origin,
    pub metrics: Metrics,
    pub name: String,
    pub cli: String,
    pub model: String,
    pub effort: String,
    pub role: String,
    pub state: &'static str,
    pub action: &'static str,
    pub depth: usize,
    pub parent: Option<String>,

    /// Why the last turn failed. Always one of the fixed descriptions.
    pub cause: Option<&'static str>,
    /// Zero below the threshold.
    pub silent_ms: u64,
}

impl Agent {
    pub fn repeats(&self) -> usize {
        let m = &self.metrics;
        let end = if m.running {
            super::super::now_ms()
        } else {
            m.repeated_at.first().copied().unwrap_or_default()
        };
        trace::repeats(&m.repeated_at, end)
    }
}

// CLI model IDs may be namespaced.
fn model_id(id: &str) -> bool {
    id.len() <= 100
        && !id.contains(":/")
        && id.split('/').count() <= 2
        && id.split('/').all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphanumeric())
                && !part.contains("..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.:+@[]".contains(&c))
        })
}

fn role_label(role: &str) -> bool {
    !role.trim().is_empty()
        && !role.contains("..")
        && role
            .chars()
            .all(|c| c.is_alphanumeric() || " -_.,()&+–—:#'".contains(c))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Profile {
    name: String,
    parent: Option<String>,
    #[serde(alias = "cli")]
    backend: String,
    role: Option<String>,
    model: Option<String>,
    reported_model: Option<String>,
    effort: Option<String>,
    reported_effort: Option<String>,
    effort_supported: Option<bool>,
    choice_required: bool,
    status: Option<String>,
    code: Option<String>,
    silent_ms: Option<u64>,
    question: Option<bool>,
    persistent: Option<bool>,
    work_ms: Option<u64>,
    duration_ms: Option<u64>,
    exit_code: Option<i32>,
    #[serde(skip)]
    metrics: Metrics,
    #[serde(skip)]
    action: Option<&'static str>,
}

impl Profile {
    fn agent(self, live: bool) -> Option<Agent> {
        validate_name(&self.name).ok()?;
        let asks = self.question == Some(true) && self.status.as_deref() == Some("done");
        let status = self.status.as_deref().unwrap_or_default();

        let silent_ms = self
            .silent_ms
            .filter(|_| live && status == "running")
            .unwrap_or_default();
        let cause = self
            .code
            .as_deref()
            .filter(|_| matches!(status, "failed" | "timeout"))
            .and_then(diagnostics::cause);
        let (state, fallback) = match self.status.as_deref() {
            Some("running") if !live => ("w toku (niepotwierdzone)", "brak szczegółów"),
            Some("interrupted") => ("przerwany", "przerwana tura"),
            Some("restarted") => ("wznowiony", "ponowny start"),
            Some("running") => ("w toku", "brak szczegółów"),
            _ if self.choice_required => ("wymaga wyboru modelu", "ustaw model i effort"),
            Some("idle") => ("gotowy", "czeka na zadanie"),
            Some("queued") => ("w kolejce", "czeka na start"),
            // Only from journals and snapshots of versions with consent forms.
            Some("needs_confirmation") => ("wymaga zgody", "czeka na decyzję"),
            Some("waiting") => ("czeka", "oczekiwanie na podagentów"),
            Some("paused") => ("wstrzymany", "oczekiwanie na wznowienie"),
            _ if asks => ("ma pytanie", "czeka na odpowiedź"),
            Some("done") => ("ukończono", "wynik gotowy"),
            Some("failed") => ("niepowodzenie", "przerwana tura"),
            Some("stopped") => ("zatrzymany", "przerwana tura"),
            Some("timeout") => ("limit czasu", "przerwana tura"),
            _ => ("nieznany", "brak danych"),
        };
        let model = match self.reported_model.or(self.model) {
            Some(m) if m.eq_ignore_ascii_case("default") || m.eq_ignore_ascii_case("domyślny") => {
                "nieustalony".into()
            }
            Some(m) if model_id(&m) => m,
            Some(_) => "—".into(),
            None => "nieustalony".into(),
        };
        let level = |s: &&str| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("default")
                && !s.eq_ignore_ascii_case("domyślny")
                && s.len() <= 32
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        };
        let effort = if self.effort_supported == Some(false) {
            "brak".to_owned()
        } else {
            super::super::effort_label(
                &self.backend,
                &model,
                self.reported_effort.as_deref().filter(level),
                self.effort.as_deref().filter(level),
                self.effort_supported,
            )
            .to_owned()
        };
        Some(Agent {
            name: self.name,
            metrics: self.metrics,
            origin: Origin::Journal,
            cli: if self.backend.len() <= 32 && validate_name(&self.backend).is_ok() {
                self.backend
            } else {
                "—".into()
            },
            model,
            effort,
            role: self
                .role
                .filter(|s| role_label(s))
                .map(|s| label(&s, 80))
                .unwrap_or_else(|| "—".into()),
            state,
            action: cause.or(self.action.filter(|_| !asks)).unwrap_or(fallback),

            depth: 0,
            parent: self.parent,
            cause,
            silent_ms,
        })
    }
}

// Events may contain paths, arguments or the complete error. Discard the
// original string at the deserialization boundary, including unknown events.
struct Action(Option<&'static str>);

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::from)
    }
}

impl From<String> for Action {
    fn from(raw: String) -> Self {
        let s = raw.strip_prefix("zakończył · ").unwrap_or(&raw);
        let verb = s.split_whitespace().next().unwrap_or_default();
        Self(Some(match s {
            "analizuje" => "analiza",
            "pisze odpowiedź" => "pisanie odpowiedzi",
            "czeka na model" => "oczekiwanie na model",
            "start procesu" | "uruchamia sesję" => "uruchamianie",
            "wyszukuje w sieci" => "wyszukiwanie w sieci",
            "ponawia połączenie" => "ponawianie połączenia",
            "wywołuje read_file" | "wywołuje view_file" => "odczyt pliku",
            "wywołuje edit_file" => "edycja pliku",
            "wywołuje write_file" => "zapis pliku",
            "błąd połączenia" | "błąd narzędzia" => "próba nieudana",
            "przygotowuje narzędzie" => "przygotowanie narzędzia",
            "kończy krok" => "koniec kroku",
            "szuka narzędzia" | "używa narzędzia" => "użycie narzędzia",
            _ if verb == "czyta" => "odczyt pliku",
            _ if verb == "edytuje" || s.starts_with("edycja · ") => "edycja pliku",
            _ if verb == "zapisuje" => "zapis pliku",
            _ if matches!(verb, "szuka" | "przeszukuje" | "przegląda") => {
                "przeszukiwanie projektu"
            }
            _ if s.starts_with("MCP · ") => "narzędzie MCP",
            _ if s == "terminal" || s.starts_with("terminal · ") || s.starts_with("wywołuje ") => {
                "użycie narzędzia"
            }
            _ if s.starts_with("zakończył ") => "koniec pracy narzędzia",
            _ if s.starts_with("wysłano do ") => "wysłanie wiadomości",
            _ => return Self(None),
        }))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ActivityMeta {
    model: Option<String>,
    effort: Option<String>,
    events: Vec<(u64, Action)>,
    start: Option<u64>,
    end: Option<u64>,
    last: Option<u64>,
    tools: Option<u64>,
    usage: Option<Usage>,
    samples: Vec<Sample>,
}

#[derive(Deserialize)]
struct Entry {
    usage: Option<Usage>,
    prior_usage: Option<Usage>,
    generation: Option<u64>,
    repeated_at: Option<Vec<u64>>,
    #[serde(default)]
    prior_deltas: Vec<(u64, Option<u64>)>,
    #[serde(skip)]
    board: Option<(u64, u32)>,
    #[serde(default)]
    info: Profile,
    profile: Option<Profile>,
    #[serde(default)]
    activity: ActivityMeta,
    // Present only in saved teams. The tasks themselves are never read here.
    paused: Option<bool>,
    inbox: Option<Vec<IgnoredAny>>,
    current: Option<IgnoredAny>,
}

impl Entry {
    /// The saved status can outlive the work it described.
    fn nothing_paused(&self) -> bool {
        self.paused == Some(false)
            || (self.current.is_none() && self.inbox.as_ref().is_some_and(Vec::is_empty))
    }

    fn agent(mut self, live: bool, log: &mut History) -> Option<Agent> {
        if !live && self.info.status.as_deref() == Some("paused") && self.nothing_paused() {
            self.info.status = Some("idle".into());
        }
        let a = self.activity;
        let running = live && self.info.status.as_deref() == Some("running");
        let mut metrics = Metrics {
            start: a.start,
            last: a.last.or(a.end).or_else(|| a.events.last().map(|e| e.0)),
            running,
            duration_ms: self
                .info
                .duration_ms
                .or_else(|| a.end?.checked_sub(a.start?)?.checked_mul(1000)),
            work_ms: self.info.work_ms,
            tools: a.tools,
            exit: self.info.exit_code,
            turn: a.usage,
            total: self
                .usage
                .or_else(|| Usage::combine(self.prior_usage, a.usage)),
            samples: a.samples,
            prior_deltas: self.prior_deltas,
            repeated_at: self.repeated_at.unwrap_or_default(),
            ..Default::default()
        };
        let mut p = if live {
            self.info
        } else if let Some(mut profile) = self.profile {
            if !self.info.name.is_empty() && self.info.name != profile.name {
                return None;
            }
            profile.status = self.info.status;
            profile.code = self.info.code;
            profile.question = self.info.question;
            profile.reported_model = self.info.reported_model;
            profile.reported_effort = self.info.reported_effort;
            profile
        } else {
            self.info
        };
        p.reported_model = a.model.or(p.reported_model);
        p.reported_effort = a.effort.or(p.reported_effort);
        let mut events = a.events.into_iter().rev();
        p.action = match p.status.as_deref() {
            Some("running") => events.next().and_then(|(_, a)| a.0),
            Some("failed" | "done" | "stopped" | "timeout") => {
                // Activity::finish appends a result marker or a raw error.
                events
                    .skip(usize::from(p.status.as_deref() == Some("failed")))
                    .find_map(|(_, a)| a.0)
                    .filter(|s| *s != "uruchamianie")
            }
            _ => None,
        };
        if !live {
            let last = log
                .profiles
                .remove(&p.name)
                .filter(|l| l.backend.is_empty() || l.backend == p.backend);
            // The resume file resets nonpersistent jobs to an idle profile.
            // A shutdown also checkpoints running jobs after logging interruption.
            if p.persistent == Some(false) {
                let last = last.unwrap_or_default();
                let total = metrics.total;
                let work = metrics.work_ms;
                metrics = last.metrics;
                metrics.total = total.or(metrics.total);
                metrics.work_ms = work.or(metrics.work_ms);
                p.status = last.status;
                p.question = last.question;
                p.action = last.action;
                p.reported_model = last.reported_model;
                p.reported_effort = last.reported_effort;
            } else if let Some(last) = last {
                metrics.journal = last.metrics.journal;
                metrics.reports = last.metrics.reports;
                metrics.work_ms = metrics.work_ms.or(last.metrics.work_ms);
                if p.status.as_deref() == Some("running")
                    && last.status.as_deref() == Some("interrupted")
                {
                    p.status = last.status;
                    metrics.duration_ms = last.metrics.duration_ms;
                }
            }
        }
        p.metrics = metrics;
        let mut agent = p.agent(live)?;
        if let Some(board) = self.board {
            agent.origin = Origin::Board(board, self.generation.unwrap_or_default());
        }
        Some(agent)
    }
}

impl Roster {
    fn snapshot(entries: Vec<Entry>, live: bool, mut log: History) -> Self {
        let count = entries.len();
        let agents: Vec<_> = entries
            .into_iter()
            .filter_map(|e| e.agent(live, &mut log))
            .collect();
        Self {
            source: if live { Source::Live } else { Source::Team },
            partial: log.partial || agents.len() != count,
            agents,
        }
    }

    fn tree(&mut self) {
        let agents = &self.agents;
        let parents: Vec<_> = agents
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let name = a.parent.as_ref()?;
                (0..i)
                    .rev()
                    .chain(i + 1..agents.len())
                    .find(|&j| agents[j].name == *name)
            })
            .collect();
        // Keep orphaned rows visible and break cycles in damaged snapshots.
        let mut rows: Vec<_> = self.agents.drain(..).map(Some).collect();
        let mut stack: Vec<_> = parents
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, p)| p.is_none())
            .map(|(i, _)| (i, 0))
            .collect();
        for start in 0..rows.len() {
            if stack.is_empty() && rows[start].is_some() {
                stack.push((start, 0));
            }
            while let Some((i, depth)) = stack.pop() {
                let Some(mut agent) = rows[i].take() else {
                    continue;
                };
                agent.depth = depth;
                self.agents.push(agent);
                for (j, p) in parents.iter().enumerate().rev() {
                    if *p == Some(i) {
                        stack.push((j, depth + 1));
                    }
                }
            }
        }
    }

    fn summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let mut found: Vec<(&str, usize)> = vec![];
        for a in &self.agents {
            let repeats = a.metrics.running && a.repeats() > 0;
            let alerts = [
                a.cause,
                repeats.then_some("możliwa pętla"),
                (a.silent_ms > 0).then_some("cisza"),
            ];
            for what in alerts.into_iter().flatten() {
                match found.iter_mut().find(|(s, _)| *s == what) {
                    Some((_, n)) => *n += 1,
                    None => found.push((what, 1)),
                }
            }
        }
        if !found.is_empty() {
            let found: Vec<_> = found.iter().map(|(s, n)| format!("{s} {n}")).collect();
            lines.push(format!("Uwaga · {}", found.join(" · ")));
        }
        lines
    }
}

impl Row {
    pub(super) fn read_board<T: serde::de::DeserializeOwned>(
        &self,
        dir: &Path,
        (start, pid): (u64, u32),
    ) -> Option<Vec<T>> {
        // Only Index::live, scoped by live_keys(), supplies this reference.
        let path = dir.join(format!("{pid}.json"));
        if !private_dir(dir).ok()? || !process::candidate(&path) {
            return None;
        }
        let file = open_snapshot(&path).ok()?;
        let board: Board<T> = serde_json::from_reader(BufReader::new(file)).ok()?;
        if board.session() != self.id
            || (board.start, board.pid) != (start, pid)
            || !process::matches(&path, pid, start)
        {
            return None;
        }
        board.agents
    }

    pub(super) fn team_agents<T: serde::de::DeserializeOwned>(
        &self,
        root: &Path,
    ) -> Option<Vec<T>> {
        // The index validated version, cwd key, filename and Parley ID
        // (including legacy aliases). Require that exact file, unmodified.
        let [(native, signature)] = self.saved.as_slice() else {
            return None;
        };
        let dir = root.join("teams");
        if !valid_id(native) || !private_dir(&dir).ok()? {
            return None;
        }
        let file = open_snapshot(&dir.join(format!("{native}.json"))).ok()?;
        if stamp(&file.metadata().ok()?) != *signature {
            return None;
        }
        #[derive(Deserialize)]
        struct Team<T> {
            jobs: Vec<T>,
        }
        let team: Team<T> = serde_json::from_reader(BufReader::new(&file)).ok()?;
        (stamp(&file.metadata().ok()?) == *signature).then_some(team.jobs)
    }

    fn journal_agents(&self, root: &Path) -> Option<History> {
        let logs = root.join("logs");
        let project = logs.join(&self.key);
        if !private_dir(&logs).ok()? || !private_dir(&project).ok()? {
            return None;
        }
        let file = journal::open(&project.join(format!("{}.jsonl", self.id)), false).ok()?;
        Some(from_log(BufReader::new(file), &self.id))
    }
}

fn coordinator_activity(row: &Row, agents: &[Agent]) -> (&'static str, &'static str, bool) {
    if !row.live {
        return (row.state(), "hooki / zapis", false);
    }
    let active_work = agents
        .iter()
        .any(|a| a.metrics.running || matches!(a.state, "w toku" | "w kolejce" | "czeka"));
    let waiting_decision = agents.iter().any(|a| {
        matches!(
            a.state,
            "ma pytanie" | "wymaga zgody" | "wymaga wyboru modelu"
        )
    });
    match (active_work, waiting_decision) {
        (true, true) => ("w toku", "praca zespołu · czeka decyzja", true),
        (true, false) => ("w toku", "praca zespołu w toku", true),
        (false, true) => ("czeka", "oczekuje na decyzję", true),
        (false, false) => (row.state(), "hooki / zapis", false),
    }
}

impl Catalog {
    /// Empty for a session that is or may be private.
    pub(in crate::team::monitor) fn summary(&mut self, row: &Row, history: bool) -> Vec<String> {
        // Without a listed source nothing says whether the session is private.
        if row.private || row.unverified || (row.boards.is_empty() && row.saved.is_empty()) {
            return vec![];
        }
        self.workers(row, history).summary()
    }

    pub(in crate::team::monitor) fn roster(&mut self, row: &Row, history: bool) -> Roster {
        let mut r = self.workers(row, history);

        r.tree();
        if !project_key(&row.key) || !valid_id(&row.id) {
            return r;
        }
        if matches!(row.host, "codex" | "claude" | "grok" | "pi")
            || !row.saved.is_empty()
            || row.source == "interaktywna"
        {
            let (state, action, running) = coordinator_activity(row, &r.agents);
            let metrics = Metrics {
                running,
                ..Default::default()
            };
            r.agents.push(Agent {
                name: "Koordynator".into(),
                cli: row.host.into(),
                model: "—".into(),
                role: "sesja".into(),
                state,
                action,
                origin: Origin::Coordinator,
                metrics,
                ..Default::default()
            });
        }
        r
    }

    fn workers(&mut self, row: &Row, history: bool) -> Roster {
        if !project_key(&row.key) || !valid_id(&row.id) {
            return Roster::default();
        }
        let mut entries = Vec::new();
        let mut verified = 0;
        let dir = runtime(&row.key);
        for &source in &row.boards {
            if let Ok(dir) = &dir
                && let Some(mut board) = row.read_board::<Entry>(dir, source)
            {
                for e in &mut board {
                    e.board = Some(source);
                }
                entries.extend(board);
                verified += 1;
            }
        }
        let mut partial = verified != row.boards.len();
        if verified > 0 {
            let mut roster = Roster::snapshot(entries, true, History::default());
            roster.partial |= partial;
            return roster;
        }
        let Ok(Some(root)) = state() else {
            return Roster {
                partial,
                ..Roster::default()
            };
        };
        // A live host between MCP connections may have a saved team.
        // Look up resume headers only, without scanning other projects' logs.
        let mut index = super::Index::default();
        let selected = if !history && row.live {
            partial |=
                index.saved(&root.join("teams"), &mut self.teams).is_err() || index.incomplete;
            index
                .rows
                .get(&(row.key.clone(), row.id.clone()))
                .unwrap_or(row)
        } else {
            row
        };
        let mut roster = if let Some(entries) = selected.team_agents::<Entry>(&root) {
            let log = row.journal_agents(&root).unwrap_or_default();
            let mut r = Roster::snapshot(entries, false, log);
            for agent in &mut r.agents {
                agent.origin = Origin::Saved(selected.saved[0].0.clone(), selected.saved[0].1);
            }
            r
        } else {
            partial |= !selected.saved.is_empty();
            row.journal_agents(&root).unwrap_or_default().roster()
        };
        roster.partial |= partial;
        roster
    }
}

#[derive(Default)]
struct History {
    profiles: BTreeMap<String, Profile>,
    partial: bool,
}

impl History {
    fn roster(self) -> Roster {
        Roster {
            source: if self.profiles.is_empty() {
                Source::Missing
            } else {
                Source::Journal
            },
            partial: self.partial,
            agents: self
                .profiles
                .into_values()
                .filter_map(|p| p.agent(false))
                .collect(),
        }
    }
}

#[derive(Deserialize)]
struct Record {
    team_id: Option<String>,
    event: String,
    agent: Option<String>,
    backend: Option<String>,
    model: Option<String>,
    reported_model: Option<String>,
    effort: Option<String>,
    reported_effort: Option<String>,
    effort_supported: Option<bool>,
    status: Option<String>,
    role: Option<String>,
    changes: Option<Changes>,
    ts_ms: Option<u64>,
    duration_ms: Option<u64>,
    usage: Option<Usage>,
    tools: Option<u64>,
    exit_code: Option<i32>,
}
#[derive(Deserialize)]
struct Changes {
    role: Option<Change>,
}
#[derive(Deserialize)]
struct Change {
    to: Option<String>,
}

fn from_log(reader: impl BufRead, id: &str) -> History {
    let mut profiles = BTreeMap::<String, Profile>::new();
    let mut partial = false;
    for line in reader.split(b'\n') {
        let Ok(line) = line else {
            partial = true;
            break;
        };
        if line.is_empty() {
            continue;
        }
        let Ok(mut ev) = serde_json::from_slice::<Record>(&line) else {
            partial = true;
            continue;
        };
        let Some(name) = ev.agent else { continue };
        if ev.team_id.as_deref().is_some_and(|team| team != id) || validate_name(&name).is_err() {
            continue;
        }
        let action = match ev.event.as_str() {
            "agent_removed" => {
                profiles.remove(&name);
                continue;
            }
            "agent_restored" => None,
            "agent_created" => {
                profiles.remove(&name);
                None
            }
            "approval_denied" => {
                ev.status = Some("stopped".into());
                Some("odmowa zgody")
            }
            "approval_granted" => {
                ev.status = Some("queued".into());
                Some("uzyskano zgodę")
            }
            "action_rejected" => Some("odrzucono działanie"),
            "turn_started" => Some("start tury"),
            "turn_finished" => Some("koniec tury"),
            "launch_failed" => Some("nieudany start"),
            "message_sent" => Some("wysłanie wiadomości"),
            "agent_question"
            | "approval_requested"
            | "task_queued"
            | "agent_stopped"
            | "waiting_for_children"
            | "agent_updated"
            | "model_reported"
            | "session_attached" => None,
            // Logged just before the status changes, so it still says paused.
            "task_resumed" => {
                ev.status = Some("queued".into());
                None
            }
            _ => continue,
        };
        let p = profiles.entry(name.clone()).or_default();
        let m = &mut p.metrics;
        let ts = ev.ts_ms.unwrap_or_default();
        if ts > 0 {
            m.last = Some(ts / 1000);
        }
        let mut note = ev.event.clone();
        if ev.event == "turn_finished" {
            if let Some(ms) = ev.duration_ms {
                note.push_str(&format!(" · {ms} ms"));
            }
            if let Some(tools) = ev.tools {
                note.push_str(&format!(" · {tools} narz."));
            }
            if let Some(code) = ev.exit_code {
                note.push_str(&format!(" · exit {code}"));
            }
            m.turn = ev.usage;
            m.tools = ev.tools;
            m.exit = ev.exit_code;
            m.duration_ms = ev.duration_ms;
            m.total = Usage::combine(m.total, ev.usage);
            if let Some(ms) = ev.duration_ms {
                m.work_ms = Some(m.work_ms.unwrap_or_default().saturating_add(ms));
            }
            if let Some(u) = ev.usage {
                note.push_str(&format!(" · {} tok.", u.total));
                if ts > 0 {
                    m.reports.push_back((ts / 1000, u.total));
                    while m
                        .reports
                        .front()
                        .is_some_and(|(t, _)| (ts / 1000).saturating_sub(*t) >= 60)
                    {
                        m.reports.pop_front();
                    }
                }
            }
        }
        if let Some(status) = &ev.status
            && matches!(
                status.as_str(),
                "done" | "failed" | "timeout" | "stopped" | "interrupted" | "running"
            )
        {
            note.push_str(&format!(" · {status}"));
        }
        if m.journal.len() == 48 {
            m.journal.pop_front();
        }
        m.journal.push_back((ts, note));
        p.name = name;
        if ev.event == "agent_updated" {
            if let Some(role) = ev.changes.and_then(|c| c.role) {
                p.role = role.to;
            }
            p.model = None;
            p.effort = None;
            p.effort_supported = None;
        }
        if matches!(ev.event.as_str(), "agent_updated" | "turn_started") {
            p.reported_model = None;
            p.reported_effort = None;
        }
        if let Some(backend) = ev.backend {
            p.backend = backend;
        }
        p.model = ev.model.or(p.model.take());
        p.effort = ev.effort.or(p.effort.take());
        p.reported_effort = ev.reported_effort.or(p.reported_effort.take());
        p.effort_supported = ev.effort_supported.or(p.effort_supported);
        p.reported_model = ev.reported_model.or(p.reported_model.take());
        p.role = ev.role.or(p.role.take());
        p.status = ev.status.or(p.status.take());
        match ev.event.as_str() {
            "agent_question" => p.question = Some(true),
            "turn_started" => p.question = None,
            _ => (),
        }
        if !matches!(
            ev.event.as_str(),
            "model_reported" | "session_attached" | "agent_updated"
        ) {
            p.action = action;
        }
    }
    History { profiles, partial }
}

pub(super) fn known(note: &str) -> bool {
    let s = note.strip_prefix("zakończył · ").unwrap_or(note);
    Action::from(note.to_owned()).0.is_some()
        && note != "analizuje"
        && s.split_whitespace().next() != Some("szuka")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn missing_choice_takes_precedence_over_paused_work() {
        for (missing, state, action) in [
            (true, "wymaga wyboru modelu", "ustaw model i effort"),
            (false, "wstrzymany", "oczekiwanie na wznowienie"),
        ] {
            let item: Entry = serde_json::from_value(json!({
                "info":{"name":"Alice","backend":"codex","status":"paused","choice_required":missing}
            }))
            .unwrap();
            let agent = item.agent(true, &mut History::default()).unwrap();
            assert_eq!((agent.state, agent.action), (state, action));
        }
    }

    #[test]
    fn tree_keeps_children_under_their_parent_in_saved_teams() {
        let mut r = Roster::default();
        for (name, parent) in [("child", Some("root")), ("other", None), ("root", None)] {
            r.agents.push(Agent {
                name: name.into(),
                parent: parent.map(str::to_owned),
                ..Default::default()
            });
        }
        r.tree();
        assert_eq!(
            r.agents
                .iter()
                .map(|a| (a.name.as_str(), a.depth))
                .collect::<Vec<_>>(),
            [("other", 0), ("root", 0), ("child", 1)]
        );
    }

    #[test]
    fn saved_agent_is_paused_only_while_work_is_held() {
        let turn = json!({"text":"CANARY","from":"coordinator"});
        for (fields, expected) in [
            (json!({"paused":true,"inbox":[turn]}), "wstrzymany"),
            (
                json!({"paused":true,"inbox":[],"current":turn}),
                "wstrzymany",
            ),
            // Without the fields there is no reason to doubt the status.
            (json!({}), "wstrzymany"),
            (json!({"paused":false,"inbox":[]}), "gotowy"),
            (json!({"paused":true,"inbox":[],"current":null}), "gotowy"),
        ] {
            let mut item = fields.clone();
            item["profile"] = json!({"name":"Alice","backend":"pi"});
            item["info"] = json!({"status":"paused"});
            let item: Entry = serde_json::from_value(item).unwrap();
            let agent = item.agent(false, &mut History::default()).unwrap();
            assert_eq!(agent.state, expected, "{fields}");
        }
    }

    #[test]
    fn failures_and_warnings_use_fixed_descriptions_only() {
        let times: Vec<_> = (0..4).map(|_| super::super::super::now_ms()).collect();
        let entries = || -> Vec<Entry> {
            serde_json::from_value(json!([
                {"info":{"name":"A","backend":"pi","status":"failed","code":"usage_limit","error":"CANARY"},
                    "activity":{"events":[[1,"czyta CANARY"],[2,"CANARY"]]}},
                {"info":{"name":"B","backend":"pi","status":"failed","code":"CANARY"}},
                {"info":{"name":"C","backend":"pi","status":"running","silent_ms":420000,"code":"timeout"},
                    "repeated_at":times},
                {"info":{"name":"D","backend":"pi","status":"done","code":"completed","silent_ms":420000}},
            ]))
            .unwrap()
        };
        let live = Roster::snapshot(entries(), true, History::default());
        assert_eq!(live.agents[0].action, "wyczerpany limit użycia");
        assert_eq!(live.agents[1].action, "przerwana tura");
        assert_eq!(
            live.summary(),
            ["Uwaga · wyczerpany limit użycia 1 · możliwa pętla 1 · cisza 1"]
        );
        // A saved team says nothing about running work.
        let saved = Roster::snapshot(entries(), false, History::default());
        assert_eq!(saved.summary(), ["Uwaga · wyczerpany limit użycia 1"]);
    }

    #[test]
    fn journal_does_not_keep_resumed_work_paused() {
        let mut log = String::new();
        for (event, expected) in [
            ("agent_restored", "wstrzymany"),
            ("task_resumed", "w kolejce"),
        ] {
            let record = json!({"event":event,"agent":"A","status":"paused"});
            log.push_str(&format!("{record}\n"));
            let roster = from_log(log.as_bytes(), "selected").roster();
            assert_eq!(roster.agents[0].state, expected);
        }
    }

    #[test]
    fn only_known_actions_and_labels_reach_the_screen() {
        for (status, raw, expected) in [
            ("running", "terminal · CANARY", "użycie narzędzia"),
            ("running", "terminal", "użycie narzędzia"),
            ("running", "zakończył · terminal", "użycie narzędzia"),
            (
                "running",
                "szuka „CANARY” /CANARY",
                "przeszukiwanie projektu",
            ),
            (
                "running",
                "szuka plików CANARY /CANARY",
                "przeszukiwanie projektu",
            ),
            ("running", "przeszukuje /CANARY", "przeszukiwanie projektu"),
            ("running", "przeszukuje projekt", "przeszukiwanie projektu"),
            ("running", "MCP · CANARY", "narzędzie MCP"),
            ("running", "CANARY", "brak szczegółów"),
            ("running", "przegląda", "przeszukiwanie projektu"),
            ("running", "czyta", "odczyt pliku"),
            ("running", "wywołuje write_file", "zapis pliku"),
            ("done", "czyta CANARY", "odczyt pliku"),
            ("failed", "czyta CANARY", "analiza"),
            ("needs_confirmation", "CANARY", "czeka na decyzję"),
            ("CANARY", "CANARY", "brak danych"),
        ] {
            let item: Entry = serde_json::from_value(json!({
                "info":{"name":"Alice", "status":status, "role":"Rola\u{202e}CANARY",
                    "model":"meta/test","backend":"cli\u{1b}[2JCANARY",
                    "approval":{"question":"CANARY"},"error":"CANARY"},
                "activity":{"task":"CANARY","model":"/CANARY/file","file":"CANARY",
                    "events":[[1,"analizuje"],[2,raw]]}
            }))
            .unwrap();
            let agent = item.agent(true, &mut History::default()).unwrap();
            assert_eq!(agent.action, expected);
            assert_eq!(agent.model, "—");
            assert_eq!(agent.cli, "—");
            assert_eq!(agent.role, "—");
            assert!(!agent.state.contains("CANARY"));
        }
        for value in [
            "../CANARY",
            "C:/CANARY",
            "A\nB",
            "\u{1b}]52;CANARY",
            "/CANARY",
            "x\u{200b}y",
        ] {
            assert!(!model_id(value) && !role_label(value));
        }
        assert!(known("przeszukuje src/") && known("przeszukuje projekt") && known("terminal"));
        assert!(!known("szuka „CANARY” /CANARY") && !known("szuka plików CANARY /CANARY"));
    }

    #[test]
    fn journal_keeps_cumulative_counters_separate_from_last_turn_and_window() {
        let log = [(1000, 10), (70000, 30), (80000, 50)]
            .map(|(ts, n)| {
                json!({
                    "team_id":"history","agent":"A","event":"turn_finished","status":"done",
                    "duration_ms":100,"ts_ms":ts,"tools":3,"exit_code":0,
                    "usage":{"input":n,"output":2,"cached":3,"total":n+2}
                })
                .to_string()
            })
            .join("\n");
        let roster = from_log(log.as_bytes(), "history").roster();
        let metrics = &roster.agents[0].metrics;
        assert_eq!(metrics.total.unwrap().total, 96);
        assert_eq!(metrics.turn.unwrap().total, 52);
        assert_eq!(metrics.work_ms, Some(300));
        assert_eq!(metrics.delta(9999), Some(84));
        assert_eq!(metrics.delta(9999), Some(84));
    }

    #[test]
    fn log_replays_profile_changes_removals_and_reuse() {
        let log = [
            json!({"event":"agent_created","agent":"A","role":"Initial"}),
            json!({"event":"agent_updated","agent":"A","changes":{"role":{"to":"New"}}}),
            json!({"event":"agent_created","agent":"B","role":"CANARY"}),
            json!({"event":"agent_removed","agent":"B"}),
            json!({"event":"agent_created","agent":"C","role":"CANARY"}),
            json!({"event":"agent_created","agent":"C","role":"Reviewer"}),
            json!({"event":"turn_started","agent":"A","status":"running"}),
            json!({"event":"model_reported","agent":"A","reported_model":"opus"}),
        ]
        .map(|mut ev| {
            ev["team_id"] = json!("selected");
            ev.to_string()
        })
        .join("\n");
        let roster = from_log(log.as_bytes(), "selected").roster();
        assert_eq!(roster.agents.len(), 2);
        assert_eq!(roster.agents[0].role, "New");
        assert_eq!(roster.agents[0].model, "opus");
        assert_eq!(roster.agents[0].action, "start tury");
        assert_eq!(roster.agents[1].role, "Reviewer");
    }

    #[test]
    fn saved_team_is_bound_to_the_indexed_file_and_project() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("teams");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join("native.json");
        let write = |cwd: &str| {
            fs::write(
                &path,
                json!({"version":1,"id":"native","cwd":cwd,"parley_id":"selected",
                "jobs":[{"profile":{"name":"Alice","backend":"pi"}}]})
                .to_string(),
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        write("/chosen");
        let mut index = super::super::Index::default();
        index.saved(&dir, &mut Default::default()).unwrap();
        let row = index.rows.into_values().next().unwrap();
        assert_eq!(
            row.team_agents::<Entry>(tmp.path()).unwrap()[0]
                .profile
                .as_ref()
                .unwrap()
                .name,
            "Alice"
        );
        write("/other");
        assert!(row.team_agents::<Entry>(tmp.path()).is_none());
        let target = dir.join("other");
        fs::rename(&path, &target).unwrap();
        symlink(target, &path).unwrap();
        assert!(row.team_agents::<Entry>(tmp.path()).is_none());
    }
    #[test]
    fn journal_does_not_leave_rejected_or_interrupted_turns_running() {
        let log = [
            json!({"event":"approval_denied","agent":"A","status":"needs_confirmation"}),
            json!({"event":"turn_finished","agent":"B","status":"done"}),
            json!({"event":"action_rejected","agent":"B","status":"failed"}),
            json!({"event":"turn_finished","agent":"C","status":"interrupted"}),
            json!({"event":"turn_finished","agent":"D","status":"done"}),
            json!({"event":"agent_question","agent":"D","status":"done"}),
        ]
        .map(|mut ev| {
            ev["team_id"] = json!("selected");
            ev.to_string()
        })
        .join("\n");
        let roster = from_log(log.as_bytes(), "selected").roster();
        let states: Vec<_> = roster.agents.iter().map(|a| a.state).collect();
        assert_eq!(
            states,
            ["zatrzymany", "niepowodzenie", "przerwany", "ma pytanie"]
        );
    }
    #[test]
    fn rechecks_live_session_and_process_when_opening_details() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        let pid = std::process::id();
        let start = super::super::super::now();
        let path = dir.join(format!("{pid}.json"));
        let write = |id: &str, pid: u32, start: u64| {
            fs::write(
                &path,
                json!({"root":"codex","pid":pid,"id":id,"start":start,
                "agents":[{"info":{"name":"A","backend":"codex"}}]})
                .to_string(),
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        write("selected", pid, start);
        let mut index = super::super::Index::default();
        index.live("1234567890abcdef", dir).unwrap();
        let row = index.rows.into_values().next().unwrap();
        let source = row.boards[0];
        assert_eq!(row.read_board::<Entry>(dir, source).unwrap().len(), 1);
        for (id, p, t) in [
            ("other", pid, start),
            ("selected", pid + 1, start),
            ("selected", pid, 1),
        ] {
            write(id, p, t);
            assert!(row.read_board::<Entry>(dir, source).is_none());
        }
        write("selected", pid, start);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(row.read_board::<Entry>(dir, source).is_none());
    }

    #[test]
    fn grok_screen_manager_stays_busy_for_active_work_and_decisions() {
        let live_row = Row {
            key: "1234567890abcdef".into(),
            id: "abcdef012345".into(),
            host: "grok",
            source: "interaktywna",
            live: true,
            ..Row::default()
        };

        // Settled model prompt with active worker stays visually busy, same as Claude/Codex.
        let running = Agent {
            name: "worker".into(),
            state: "w toku",
            metrics: Metrics {
                running: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            coordinator_activity(&live_row, std::slice::from_ref(&running)),
            ("w toku", "praca zespołu w toku", true)
        );

        // Waiting decision keeps manager busy.
        let asking = Agent {
            name: "worker".into(),
            state: "ma pytanie",
            ..Default::default()
        };
        assert_eq!(
            coordinator_activity(&live_row, std::slice::from_ref(&asking)),
            ("czeka", "oczekuje na decyzję", true)
        );

        // Settled team with no active work or waiting decisions returns to idle hook state.
        let done = Agent {
            name: "worker".into(),
            state: "ukończono",
            ..Default::default()
        };
        assert_eq!(
            coordinator_activity(&live_row, std::slice::from_ref(&done)),
            ("aktywna", "hooki / zapis", false)
        );

        // Fixed Grok effort renders as "brak", never "domyślny"/"default".
        let item: Entry = serde_json::from_value(json!({
            "info": {
                "name": "GrokWorker",
                "backend": "grok",
                "model": "grok-4.7",
                "effort_supported": false,
                "status": "running"
            },
            "activity": {
                "events": [[1, "szuka narzędzia"]]
            }
        }))
        .unwrap();
        let agent = item.agent(true, &mut History::default()).unwrap();
        assert_eq!(agent.cli, "grok");
        assert_eq!(agent.model, "grok-4.7");
        assert_eq!(agent.effort, "brak");
        assert_eq!(agent.action, "użycie narzędzia");
    }
}
