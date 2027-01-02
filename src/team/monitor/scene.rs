use super::live::{AgentReport, FRESH, Link, Links, Phase};
use super::ui::cards::{Card, Chart, Gauge, Meter, Period, Scene, State, Versions, span};
use super::{Entry, Snapshot, label, trace, ui};
use crate::team::quota::{self, Provider, Status, Window};
use std::path::Path;
use std::time::{Duration, Instant};

fn clean(text: &str) -> String {
    shorten(text, 120)
}

fn shorten(text: &str, limit: usize) -> String {
    let mut line = label(&trace::clean(text), limit);
    if let Some((end, _)) = line.char_indices().nth(limit) {
        line.truncate(end);
        line.pop();
        line.push('…');
    }
    line
}

fn file(path: &str) -> &str {
    let path = Path::new(path);
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return "plik";
    };
    if (matches!(name, "mod.rs" | "main.rs" | "lib.rs" | "__init__.py")
        || name.starts_with("index."))
        && let Some(base) = path.parent().and_then(Path::parent)
        && let Ok(short) = path.strip_prefix(base)
    {
        return short.to_str().unwrap_or(name);
    }
    name
}

fn tool(name: &str, mcp: bool) -> (&'static str, &str) {
    let (server, name) = name
        .strip_prefix("mcp__")
        .and_then(|s| s.split_once("__"))
        .unwrap_or(("", name));
    if server == "parley_team" {
        return match name {
            "spawn" | "send" | "round" | "set_team" => ("zleca", "pracę"),
            "wait" | "wait_agent" => ("czeka", "na agentów"),
            _ => ("używa", name),
        };
    }
    if (mcp || !server.is_empty()) && name != "narzędzie" {
        return ("używa", name);
    }
    match name {
        "Task" | "Agent" => ("zleca", "pracę"),
        "Bash" | "run_command" | "run_terminal_command" => ("uruchamia", "polecenie"),
        "read_file" | "view_file" => ("czyta", "plik"),
        "edit_file" => ("zmienia", "plik"),
        "write_file" => ("pisze", "plik"),
        "grep_search" | "list_dir" => ("szuka", "w plikach"),
        "narzędzie" => ("używa", "narzędzia"),
        _ => ("używa", name),
    }
}

pub(super) fn activity(text: &str) -> (&'static str, String) {
    if text == "szuka narzędzia" {
        return ("szuka", "narzędzia".into());
    }
    if text == "używa narzędzia" {
        return ("używa", "narzędzia".into());
    }
    let (word, arg) = text.split_once(' ').unwrap_or((text, ""));
    let (verb, what) = match word {
        "czyta" => ("czyta", file(arg)),
        "zapisuje" => ("pisze", file(arg)),
        "edytuje" => ("zmienia", file(arg)),
        "edycja" => ("zmienia", file(arg.trim_start_matches("· "))),
        "szuka" => ("szuka", "w plikach"),
        "przeszukuje" | "przegląda" => match arg.trim() {
            "" | "." | "./" | "projekt" => ("szuka", "w projekcie"),
            path => return ("szuka", clean(&format!("w {}", file(path)))),
        },
        "terminal" => {
            let program = arg
                .trim_start_matches("· ")
                .split_whitespace()
                .next()
                .unwrap_or("");
            match program.rsplit('/').next().unwrap_or("") {
                "pytest" | "jest" | "vitest" => ("testuje", program),
                "rg" | "grep" => ("szuka", "w plikach"),
                "head" | "tail" => ("czyta", "pliki"),
                "" => ("uruchamia", "polecenie"),
                _ => ("uruchamia", program),
            }
        }
        "MCP" => tool(arg.trim_start_matches("· "), true),
        "wywołuje" => tool(arg, false),
        "zakończył" => ("myśli", "nad zadaniem"),
        _ => match text {
            "wyszukuje w sieci" | "korzysta z sieci" => ("szuka", "w sieci"),
            "wynik narzędzia" | "błąd narzędzia" => ("używa", "narzędzia"),
            "pisze odpowiedź" => ("pisze", "odpowiedź"),
            "przygotowuje narzędzie" => ("szykuje", "następny krok"),
            "analizuje" | "czeka na model" | "kończy krok" => ("myśli", "nad zadaniem"),
            "start procesu" | "uruchamia sesję" | "wznawia po odmowie" => {
                ("startuje", "nową turę")
            }
            "ponawia połączenie" | "błąd połączenia" => ("ponawia", "połączenie"),
            _ if text.starts_with("wynik od ") => ("myśli", "nad zadaniem"),
            _ if text.starts_with("wysłano do ") => ("pisze", arg),
            _ => ("pracuje", "nad zadaniem"),
        },
    };
    (verb, clean(what))
}

fn is_limit(j: &Entry) -> bool {
    matches!(
        j.field("code"),
        "usage_limit" | "provider_limit" | "budget_limit" | "rate_limit"
    )
}

const IN_CHAT: &str = "Odpowiedz w czacie zarządcy";

fn describe(j: &Entry, live: &Live, card: &mut Card, closed: bool, now: u64) {
    use State::*;
    let report = live.link.agent(j);
    let (state, verb, what) = match j.field("status") {
        "running" | "waiting" | "queued" if closed => (Rest, "stoi", "brak połączenia".into()),
        _ if closed && (j.asks() || j.info["choice_required"] == true) => {
            (Rest, "stoi", "brak połączenia".into())
        }
        _ if j.asks() => {
            card.note = match report.and_then(|a| a.asked_ms) {
                Some(ms) => format!(
                    "czeka na Ciebie {}",
                    span(Some(now.saturating_sub(ms / 1000)))
                ),
                None => "czeka na Ciebie".into(),
            };
            let question = report
                .and_then(|a| a.question.as_deref())
                .or(j.info["approval"]["question"].as_str())
                .map(|text| shorten(text, 600))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| IN_CHAT.into());
            (Ask, "pyta", question)
        }
        _ if j.info["choice_required"] == true && !j.running() => {
            (Ask, "pyta", "wymaga wyboru modelu".into())
        }
        "running" => {
            card.note = j.alert(now, closed);
            card.alarm = !card.note.is_empty();
            let doing = report.and_then(|a| a.doing.as_deref());
            let doing = doing.filter(|_| live.link.age < FRESH);
            let (verb, what) = activity(doing.unwrap_or(j.activity.current()));
            (Work, verb, what)
        }
        "waiting" => (Wait, "czeka", "na agentów".into()),
        "queued" => (Wait, "czeka", "w kolejce".into()),
        "failed" | "timeout" if is_limit(j) => {
            (Fault, "stoi", format!("limit {}", j.field("backend")))
        }
        "timeout" => (Fault, "błąd", "limit czasu".into()),
        "failed" => {
            let what = match (j.field("code"), j.info["exit_code"].as_i64()) {
                ("exit_nonzero", Some(n)) => format!("CLI (kod {n})"),
                _ => {
                    let text = j.cause().unwrap_or_else(|| j.activity.current());
                    if text.contains("szuka „") || text.contains("szuka plików") {
                        "wyszukiwanie".into()
                    } else {
                        clean(text)
                    }
                }
            };
            (Fault, "błąd", what)
        }
        "done" => (
            Done,
            "gotowe",
            card.rested
                .map(|s| format!("{} temu", span(Some(s))))
                .unwrap_or_default(),
        ),
        "paused" => (Rest, "stoi", "wstrzymany".into()),
        "stopped" => (Rest, "stoi", "zatrzymany".into()),
        _ => (Rest, "czeka", "na zadanie".into()),
    };
    card.state = state;
    card.verb = verb.into();
    card.what = what;
}

fn waiting(j: &Entry, agents: &[Entry], cards: &[Card], parent: usize) -> Option<Vec<usize>> {
    let events = &j.activity.events;
    let pos = events
        .iter()
        .rposition(|(_, text)| text.starts_with("czeka na "))?;
    let text = &events[pos].1;
    if text.chars().count() >= 220 {
        return None;
    }
    let mut children = Vec::new();
    for name in text.strip_prefix("czeka na ")?.split(", ") {
        let child = agents
            .iter()
            .enumerate()
            .position(|(i, a)| cards[i].parent == Some(parent) && a.field("name") == name)?;
        children.push(child);
    }
    for (_, text) in events.iter().skip(pos + 1) {
        if let Some(name) = text.strip_prefix("wynik od ") {
            children.retain(|&i| agents[i].field("name") != name);
        }
    }
    Some(children)
}

/// The children named in a sure report, or those told by the events of the snapshot.
fn awaited(
    j: &Entry,
    link: &Link,
    agents: &[Entry],
    cards: &[Card],
    parent: usize,
) -> Option<Vec<usize>> {
    let Some(report) = link.agent(j).filter(|_| link.sure) else {
        return waiting(j, agents, cards, parent);
    };
    let child = |name: &String| {
        (0..agents.len())
            .find(|&i| cards[i].parent == Some(parent) && agents[i].field("name") == name)
            // Not a new agent with the old name.
            .filter(|&i| link.agent(&agents[i]).is_some())
    };
    report.waiting.iter().map(child).collect()
}

fn connect(agents: &[Entry], link: &Link, cards: &mut [Card], offset: usize) {
    for (i, j) in agents.iter().enumerate() {
        if cards[i].state == State::Ask
            && j.asks()
            && let Some(parent) = cards[i].parent.map(|p| p - offset)
        {
            let card = &mut cards[i];
            match link.agent(j).filter(|_| link.sure).map(|a| &a.relay) {
                Some(Some(name)) => {
                    card.state = State::Wait;
                    card.verb = "czeka".into();
                    card.what = format!("na {name}");
                    card.note = format!("pytanie przekaże {name}");
                }
                // Only the session knows whether the parent passes it on.
                None if matches!(
                    agents[parent].field("status"),
                    "running" | "waiting" | "queued" | "paused"
                ) =>
                {
                    card.note.clear();
                    if card.what == IN_CHAT {
                        card.what = "czeka na odpowiedź".into();
                    }
                }
                _ => {}
            }
        }
        if cards[i].state != State::Wait || j.field("status") != "waiting" {
            continue;
        }
        let Some(children) = awaited(j, link, agents, cards, offset + i) else {
            continue;
        };
        if children.is_empty() {
            continue;
        }
        let names: Vec<_> = children.iter().map(|&k| agents[k].field("name")).collect();
        cards[i].what = format!("na {}", names.join(", "));
        for k in children {
            cards[k].awaited = true;
            if cards[k].note.is_empty() {
                cards[k].note = format!("{} czeka", j.field("name"));
            }
        }
    }
}

fn effort(value: &str) -> (&str, Option<u8>) {
    if value == "brak" {
        return ("", None);
    }
    if value.is_empty()
        || value.eq_ignore_ascii_case("domyślny")
        || value.eq_ignore_ascii_case("default")
    {
        return ("nieustalony", Some(0));
    }
    let steps = match value {
        "low" | "minimal" => 1,
        "medium" => 2,
        "high" => 3,
        "xhigh" => 4,
        "max" => 5,
        _ => 0,
    };
    (value, Some(steps))
}

fn model(raw: &str, effort: &str) -> String {
    let name = raw.rsplit('/').next().unwrap_or_default();
    let name = name.split('[').next().unwrap_or_default();
    let name = name.strip_prefix("claude-").unwrap_or(name);
    let name = name
        .rsplit_once('-')
        .filter(|(_, s)| s.len() == 8 && s.bytes().all(|c| c.is_ascii_digit()))
        .map_or(name, |(stem, _)| stem);
    let name = name
        .rsplit_once('-')
        .filter(|(_, s)| *s == effort)
        .map_or(name, |(stem, _)| stem);
    if name.is_empty()
        || name.eq_ignore_ascii_case("domyślny")
        || name.eq_ignore_ascii_case("default")
    {
        return "nieustalony".into();
    }
    let mut result = String::new();
    let mut previous_number = false;
    for part in name.split('-') {
        let number = (1..=2).contains(&part.len()) && part.bytes().all(|c| c.is_ascii_digit());
        if !result.is_empty() {
            result.push(if number && previous_number { '.' } else { '-' });
        }
        result.push_str(part);
        previous_number = number;
    }
    result
}

fn clock(j: &Entry, now: u64) -> Option<u64> {
    let a = &j.activity;
    let work = j.info["work_ms"].as_u64();
    if j.running() {
        return Some((work.unwrap_or_default() / 1000).saturating_add(now.saturating_sub(a.start)));
    }
    let ms = work.or_else(|| j.info["duration_ms"].as_u64());
    match ms {
        Some(0) if a.end.is_none() => None,
        Some(ms) => Some(ms / 1000),
        None => a.end.map(|end| end.saturating_sub(a.start)),
    }
}

/// The live data of one session and the time axis shared by all charts.
struct Live<'a> {
    link: Link<'a>,
    period: Period,
    span_ms: u64,
    now_ms: u64,
}

impl Live<'_> {
    fn chart(&self, j: &Entry) -> Chart {
        let report = self.link.agent(j);
        if !j.running() {
            // The trail ends where the agent stopped, also in the last moment.
            return match report.filter(|_| self.shown()) {
                Some(a) => self.trail(a, None, false),
                None => Chart::Blank,
            };
        }
        let builtin = matches!(
            j.field("backend"),
            "claude" | "codex" | "agy" | "pi" | "grok"
        );
        if !builtin || report.is_some_and(|a| !a.measured) {
            return Chart::Missing("bez pomiaru aktywności".into());
        }
        let text = match (self.link.phase, report) {
            (Phase::Live, Some(a)) => return self.trail(a, Some(self.age_ms()), true),
            // From now on nobody knows, so the picture stands still.
            (Phase::Still, Some(a)) => return self.trail(a, Some(FRESH.as_millis() as u64), false),
            // A new agent or turn: the next report comes in a moment.
            (Phase::Live | Phase::Empty, _) => return Chart::Blank,
            (Phase::Still | Phase::Lost, _) => "brak połączenia z sesją",
            (Phase::Loading, _) => "wczytuję wykres",
            (Phase::Silent, _) => "brak danych na żywo",
            (Phase::OtherProgram, _) => "wykres po restarcie sesji",
        };
        Chart::Missing(text.into())
    }

    fn shown(&self) -> bool {
        self.link.report.is_some_and(|r| r.period == self.period)
    }

    fn age_ms(&self) -> u64 {
        self.link.age.as_millis() as u64
    }

    /// `more`: for how many ms after the report a working agent keeps its last level.
    fn trail(&self, a: &AgentReport, more: Option<u64>, live: bool) -> Chart {
        let came = self.now_ms.saturating_sub(self.age_ms());
        let at_ms = more.map_or(self.now_ms, |more| came + more);
        let mut trail = a.trail.clone();
        if more.is_some() && !trail.levels.is_empty() && trail.step_ms > 0 {
            let end = trail.first + trail.levels.len() as u64;
            let missing = (at_ms / trail.step_ms + 1).saturating_sub(end);
            let bins = trail.levels.len() + missing.min(8) as usize;
            trail.levels.resize(bins, [a.now[2]; 2]);
        }
        let fresh = more.is_some() || self.link.age < Duration::from_secs(1);
        Chart::Trail {
            trail,
            now: if fresh { a.now } else { [0; 3] },
            at_ms,
            span_ms: self.span_ms,
            live,
        }
    }
}

/// The whole work starts with the oldest agent and grows by 5 minutes.
fn span_ms(period: Period, boards: &[Snapshot], links: &Links, now_ms: u64, now: Instant) -> u64 {
    const FIVE: u64 = 300_000;
    match period {
        Period::Minute => 60_000,
        Period::Five => FIVE,
        Period::Thirty => 6 * FIVE,
        Period::All => {
            let born = boards
                .iter()
                .flat_map(|b| {
                    let link = links.find(b, now);
                    let born = |j| link.agent(j).map(|a| a.born_ms).filter(|ms| *ms > 0);
                    b.agents.iter().filter_map(born).min()
                })
                .min();
            let age = now_ms.saturating_sub(born.unwrap_or(now_ms));
            age.div_ceil(FIVE).max(1) * FIVE
        }
    }
}

fn card(j: &Entry, live: &Live, prefix: &str, closed_at: Option<u64>, now: u64) -> Card {
    let (effort, steps) = effort(j.effort());
    let rested = match j.field("status") {
        "done" | "stopped" => j.activity.end,
        "idle" => Some(j.activity.last),
        _ => None,
    }
    .map(|t| now.saturating_sub(t));
    let chart = if closed_at.is_some() {
        Chart::Blank
    } else {
        live.chart(j)
    };
    let indent = j.info["indent"].as_str().unwrap_or_default();
    let mut card = Card {
        name: format!("{prefix}{}", j.field("name")),
        model: model(j.model(), effort),
        effort: effort.into(),
        steps,
        state: State::Rest,
        verb: String::new(),
        what: String::new(),
        note: String::new(),
        alarm: false,
        extra: String::new(),
        clock: clock(j, closed_at.unwrap_or(now)),
        parent: None,
        depth: indent.chars().map(ui::width).sum::<usize>() / 2,
        awaited: false,
        chart,
        rested,
    };
    describe(j, live, &mut card, closed_at.is_some(), now);
    card
}

fn serves(p: &Provider, j: &Entry, pools: &[Provider]) -> bool {
    p.backend == j.field("backend")
        && (p.backend != "agy" || p.serves((j.model() != "nieustalony").then(|| j.model()), pools))
}

fn visible<'a>(pools: &'a [Provider], boards: &[Snapshot]) -> Vec<&'a Provider> {
    let mut selected = Vec::new();
    let mut fallback = None;
    for p in pools {
        match p.backend.as_str() {
            "agy" => {
                if boards
                    .iter()
                    .flat_map(|b| &b.agents)
                    .any(|j| serves(p, j, pools))
                {
                    selected.push(p);
                } else if fallback.is_none() && !p.on_request() {
                    fallback = Some(p);
                }
            }
            "claude" | "codex" => selected.push(p),
            "grok" => {
                let has_role = boards.iter().any(|b| {
                    b.root == crate::team::grok::LABEL
                        || b.root == crate::team::grok::BACKEND
                        || b.agents
                            .iter()
                            .any(|j| j.field("backend") == crate::team::grok::BACKEND)
                });
                let has_counters = p.windows.iter().any(|w| w.remaining_percent.is_some());
                let relevant_stale =
                    p.status == Status::Stale && (p.read_at_ms.is_some() || !p.windows.is_empty());
                if has_role || has_counters || relevant_stale {
                    selected.push(p);
                }
            }
            _ if !p.windows.is_empty() => selected.push(p),
            _ => {}
        }
    }
    if !selected.iter().any(|p| p.backend == "agy") {
        selected.extend(fallback);
    }
    selected.sort_by_key(|p| match p.backend.as_str() {
        "claude" => 0,
        "codex" => 1,
        "agy" => 2,
        "grok" => 3,
        _ => 4,
    });
    selected
}

fn interval(minutes: u64) -> String {
    let hours = minutes / 60;
    match hours {
        0 => format!("{minutes}m"),
        1..24 => format!("{hours}h {}m", minutes % 60),
        _ => format!("{}d {}h", hours / 24, hours % 24),
    }
}

fn left(w: &Window, now: u64) -> Option<f64> {
    ui::limits::left(w, now).map(|n| n / 100.0)
}

fn meter(p: &Provider, pools: &[Provider], now: u64) -> Meter {
    if p.backend == crate::team::grok::BACKEND {
        let eligible = p.grok_eligible(now);
        let neutral = !eligible;
        let w = p.windows.first();
        let label = w.and_then(ui::limits::period).unwrap_or("plan");
        let rem = w.and_then(|w| left(w, now));
        let end = w.and_then(|w| w.resets_at_ms.filter(|&t| t > now));
        let time_left = if neutral {
            None
        } else {
            w.and_then(|w| w.time_left(now))
        };
        let low = if neutral || time_left.is_some() {
            None
        } else {
            w.map(|w| p.low_window(w, now))
        };
        let spent = eligible && rem.is_some_and(|n| n <= 0.0);
        let note = match (spent, p.status, end) {
            (true, _, Some(t)) => format!("wraca za {}", interval((t - now).div_ceil(60_000))),
            (true, _, None) => "limit wyczerpany".into(),
            (_, Status::Unknown, _) => "brak pomiaru".into(),
            _ if neutral => p
                .read_at_ms
                .map(|t| format!("pomiar sprzed {}", interval(now.saturating_sub(t) / 60_000)))
                .unwrap_or_else(|| "brak pomiaru".into()),
            _ => String::new(),
        };
        return Meter {
            name: ui::limits::name(p, pools),
            gauges: vec![Gauge {
                label: label.into(),
                left: rem,
                time_left,
                renews_in: end.map(|t| (t - now).div_ceil(60_000)),
                neutral,
                low,
            }],
            note,
            spent,
            stale: neutral && p.read_at_ms.is_some(),
        };
    }
    let [short, long] = [false, true].map(|long| ui::limits::tight(p, long, now));
    let mut gauges = Vec::new();
    let mut spent = false;
    let mut reset = None;
    for w in short.into_iter().chain(long) {
        let label = ui::limits::period(w).unwrap_or("lim");
        let left = left(w, now);
        let end = w.resets_at_ms.filter(|&t| t > now);
        if left.is_some_and(|n| n <= 0.0) {
            reset = if spent { reset.max(end) } else { end };
            spent = true;
        }
        gauges.push(Gauge {
            label: label.into(),
            left,
            time_left: w.time_left(now),
            renews_in: end.map(|t| (t - now).div_ceil(60_000)),
            neutral: false,
            low: None,
        });
    }
    if gauges.is_empty() {
        gauges.push(Gauge {
            label: "5h".into(),
            left: None,
            time_left: None,
            renews_in: None,
            neutral: false,
            low: None,
        });
    }
    let note = match (spent, p.status, reset) {
        (true, _, Some(t)) => format!("wraca za {}", interval((t - now).div_ceil(60_000))),
        (true, _, None) => "limit wyczerpany".into(),
        (_, Status::Unknown, _) => "brak pomiaru".into(),
        (_, Status::Stale, _) => p
            .read_at_ms
            .map(|t| format!("pomiar sprzed {}", interval(now.saturating_sub(t) / 60_000)))
            .unwrap_or_else(|| "brak pomiaru".into()),
        _ => String::new(),
    };
    Meter {
        name: ui::limits::name(p, pools),
        gauges,
        note,
        spent,
        stale: !spent && p.status == Status::Stale && p.read_at_ms.is_some(),
    }
}

fn versions(boards: &[Snapshot], monitor: &str) -> Versions {
    let mut sessions = Vec::new();
    for board in boards {
        let ver = board.parley_version.clone();
        if !sessions.contains(&ver) {
            sessions.push(ver);
        }
    }
    Versions {
        monitor: monitor.into(),
        sessions,
    }
}

pub(super) fn build(
    boards: &[Snapshot],
    closed_at_ms: Option<u64>,
    limits: &[Provider],
    (links, period): (&Links, Period),
    (now_ms, now): (u64, Instant),
) -> Scene {
    let span_ms = span_ms(period, boards, links, now_ms, now);
    let closed_at = closed_at_ms.map(|t| t / 1000);
    let pools = quota::split(limits);
    let selected = visible(&pools, boards);
    let mut scene = Scene {
        meters: selected.iter().map(|p| meter(p, &pools, now_ms)).collect(),
        versions: Some(versions(boards, env!("CARGO_PKG_VERSION"))),
        ..Scene::default()
    };
    let active: Vec<_> = boards.iter().filter(|b| !b.agents.is_empty()).collect();
    if active.is_empty() && !boards.is_empty() {
        scene.message = "Czekam na pierwszego agenta…".into();
    }
    for board in &active {
        let prefix = if active.len() == 1 {
            String::new()
        } else if active
            .iter()
            .any(|b| b.id == board.id && b.pid != board.pid)
        {
            format!("#{} ", board.pid)
        } else {
            format!("#{:.4} ", board.id)
        };
        let offset = scene.cards.len();
        let live = Live {
            link: links.find(board, now),
            period,
            span_ms,
            now_ms,
        };
        for j in &board.agents {
            let mut c = card(j, &live, &prefix, closed_at, now_ms / 1000);
            if c.depth > 0 {
                c.parent = (offset..scene.cards.len())
                    .rev()
                    .find(|&i| scene.cards[i].depth == c.depth - 1);
            }
            if c.state == State::Fault
                && is_limit(j)
                && let Some((_, meter)) = selected
                    .iter()
                    .zip(&scene.meters)
                    .find(|(p, m)| m.spent && serves(p, j, &pools))
            {
                c.note.clone_from(&meter.note);
            }
            scene.cards.push(c);
        }
        connect(
            &board.agents,
            &live.link,
            &mut scene.cards[offset..],
            offset,
        );
    }
    scene
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::monitor::Activity;
    use crate::team::monitor::live::Report;
    use crate::team::monitor::ui::cards::Trail;
    use anyhow::Context;
    use serde_json::json;

    const NOW: u64 = 1_000_000_000;

    /// The scene without a word from the sessions.
    fn build(
        boards: &[Snapshot],
        closed_at_ms: Option<u64>,
        limits: &[Provider],
        now_ms: u64,
    ) -> Scene {
        let links = (&Links::default(), Period::Minute);
        super::build(
            boards,
            closed_at_ms,
            limits,
            links,
            (now_ms, Instant::now()),
        )
    }

    fn entry(name: &str, status: &str, indent: &str) -> Entry {
        let mut activity = Activity::idle();
        activity.start = NOW / 1000 - 20;
        activity.last = activity.start;
        activity.events.clear();
        Entry {
            generation: 0,
            info: json!({"status":status,"backend":"codex","name":name,"indent":indent,"work_ms":0}),
            usage: None,
            activity,
        }
    }

    fn board(pid: u32, agents: Vec<Entry>) -> Snapshot {
        Snapshot {
            pid,
            agents,
            id: "abcdef".into(),
            parley_version: None,
            root: "test".into(),
            start: 0,
            launch: None,
            usage: None,
            private: None,
            shared: false,
        }
    }

    #[test]
    fn actions() {
        for (text, verb, what) in [
            ("czyta a/b/mod.rs", "czyta", "b/mod.rs"),
            ("zapisuje /a/lib.rs", "pisze", "a/lib.rs"),
            ("edytuje src/file.rs", "zmienia", "file.rs"),
            ("edycja · a/b/index.ts", "zmienia", "b/index.ts"),
            ("czyta", "czyta", "plik"),
            ("szuka plików CANARY src", "szuka", "w plikach"),
            ("szuka „CANARY” src", "szuka", "w plikach"),
            ("przeszukuje a/src/", "szuka", "w src"),
            ("przeszukuje projekt", "szuka", "w projekcie"),
            ("przegląda a/b", "szuka", "w b"),
            ("przeszukuje", "szuka", "w projekcie"),
            ("przeszukuje .", "szuka", "w projekcie"),
            ("przegląda ", "szuka", "w projekcie"),
            ("przegląda ./", "szuka", "w projekcie"),
            ("wyszukuje w sieci", "szuka", "w sieci"),
            ("terminal · pytest", "testuje", "pytest"),
            ("terminal · rg CANARY", "szuka", "w plikach"),
            ("terminal · sed", "uruchamia", "sed"),
            ("terminal · cat", "uruchamia", "cat"),
            ("terminal · head", "czyta", "pliki"),
            ("terminal · tail", "czyta", "pliki"),
            ("zakończył · terminal · cargo", "myśli", "nad zadaniem"),
            ("zakończył · MCP · wait", "myśli", "nad zadaniem"),
            ("zakończył · edycja · src/a", "myśli", "nad zadaniem"),
            ("terminal", "uruchamia", "polecenie"),
            ("MCP · mcp__parley_team__spawn", "zleca", "pracę"),
            ("wywołuje team_wait", "używa", "team_wait"),
            ("wywołuje Agent", "zleca", "pracę"),
            ("wywołuje Bash", "uruchamia", "polecenie"),
            ("MCP · list", "używa", "list"),
            ("wywołuje read_file", "czyta", "plik"),
            ("wywołuje edit_file", "zmienia", "plik"),
            ("wywołuje write_file", "pisze", "plik"),
            ("wywołuje grep_search", "szuka", "w plikach"),
            ("wynik narzędzia", "używa", "narzędzia"),
            ("wywołuje narzędzie", "używa", "narzędzia"),
            ("pisze odpowiedź", "pisze", "odpowiedź"),
            ("przygotowuje narzędzie", "szykuje", "następny krok"),
            ("analizuje", "myśli", "nad zadaniem"),
            ("wynik od a", "myśli", "nad zadaniem"),
            ("zakończył read_file", "myśli", "nad zadaniem"),
            ("start procesu", "startuje", "nową turę"),
            ("błąd połączenia", "ponawia", "połączenie"),
            ("wysłano do a", "pisze", "do a"),
            ("CANARY", "pracuje", "nad zadaniem"),
        ] {
            assert_eq!(activity(text), (verb, what.into()), "{text}");
        }
        let what = activity(&format!("czyta a\nb{}", "ą".repeat(200))).1;
        assert!(!what.contains('\n'));
        assert!(what.chars().count() <= 120);
    }

    #[test]
    fn only_parley_mcp_calls_identify_team_work() {
        for name in ["spawn", "send", "round", "set_team", "wait", "wait_agent"] {
            for prefix in ["MCP · ", "wywołuje "] {
                for server in ["", "mcp__other__", "mcp__parley_team_extra__"] {
                    let text = format!("{prefix}{server}{name}");
                    assert_eq!(activity(&text), ("używa", name.into()), "{text}");
                }
                let expected = if name.starts_with("wait") {
                    ("czeka", "na agentów".into())
                } else {
                    ("zleca", "pracę".into())
                };
                assert_eq!(
                    activity(&format!("{prefix}mcp__parley_team__{name}")),
                    expected
                );
            }
        }
    }

    #[test]
    fn disconnect_stops_work_time_but_not_age() {
        let mut busy = entry("a", "running", "");
        busy.info["work_ms"] = json!(7000);
        let mut done = entry("b", "done", "");
        done.activity.end = Some(NOW / 1000 - 10);
        let boards = [board(1, vec![busy, done])];
        for (delay, age) in [(0, "10s"), (60, "1m"), (3600, "1h00"), (360000, "4d")] {
            let scene = build(&boards, Some(NOW), &[], NOW + delay * 1000);
            assert_eq!(scene.cards[0].clock, Some(27));
            assert_eq!(scene.cards[0].what, "brak połączenia");
            assert_eq!(scene.cards[0].chart, Chart::Blank);
            assert_eq!(scene.cards[1].rested, Some(10 + delay));
            assert_eq!(scene.cards[1].what, format!("{age} temu"));
        }
        assert_eq!(
            build(&boards, None, &[], NOW + 10000).cards[0].clock,
            Some(37)
        );
    }

    #[test]
    fn child_question_waits_for_the_parents_summary() {
        for state in ["waiting", "queued", "running", "done", "failed"] {
            let mut parent = entry("chief", state, "");
            parent.activity.note("czeka na kid, slow");
            parent.activity.note("wynik od kid");
            let mut child = entry("kid", "done", "│ ");
            child.info["question"] = json!(true);
            let team = board(2, vec![parent, child, entry("slow", "running", "  ")]);
            let boards = [board(1, vec![entry("other", "idle", "")]), team];
            let closed = build(&boards, Some(NOW), &[], NOW);
            let kid = &closed.cards[2];
            assert_eq!((kid.state, &*kid.what), (State::Rest, "brak połączenia"));
            assert!(kid.note.is_empty());
            let kid = &build(&boards, None, &[], NOW).cards[2];
            assert_eq!(kid.state, State::Ask);
            let (what, note) = if matches!(state, "done" | "failed") {
                (IN_CHAT, "czeka na Ciebie")
            } else {
                ("czeka na odpowiedź", "")
            };
            assert_eq!((&*kid.what, &*kid.note), (what, note), "{state}");

            // The session knows who has the question.
            for relay in [None, Some("chief".to_owned())] {
                let mut a = says("kid", 0);
                a.question = Some("Kanarek?".into());
                a.relay.clone_from(&relay);
                let (links, now) = heard(&boards[1..], Period::Minute, vec![a]);
                let later = |ms| {
                    let time = (NOW, now + Duration::from_millis(ms));
                    let live = (&links, Period::Minute);
                    super::build(&boards[1..], None, &[], live, time).cards[1].clone()
                };
                let kid = later(0);
                if relay.is_none() {
                    assert_eq!((kid.state, &*kid.what), (State::Ask, "Kanarek?"));
                    assert_eq!(kid.note, "czeka na Ciebie");
                } else {
                    assert_eq!((kid.state, &*kid.what), (State::Wait, "na chief"));
                    assert_eq!(kid.note, "pytanie przekaże chief");
                    assert!(!kid.awaited);
                }
                // Another agent still works, so an old report proves nothing.
                let old = later(5000);
                assert_eq!((old.state, &*old.what), (State::Ask, "Kanarek?"));
                let expected = matches!(state, "done" | "failed");
                assert_eq!(old.note == "czeka na Ciebie", expected, "{state}");
            }
        }
    }

    #[test]
    fn missing_indent_starts_a_new_root() {
        let mut root = entry("root", "idle", "");
        root.info.as_object_mut().unwrap().remove("indent");
        let team = board(
            1,
            vec![entry("first", "idle", ""), root, entry("kid", "idle", "  ")],
        );
        let scene = build(&[team], None, &[], NOW);
        assert_eq!(scene.cards[1].depth, 0);
        assert_eq!(scene.cards[1].parent, None);
        assert_eq!(scene.cards[2].parent, Some(1));
    }

    #[test]
    fn cards_hide_raw_errors_and_warn_only_during_work() {
        let mut failed = entry("ada", "failed", "");
        failed.activity.note("CANARY /tmp/plik");
        failed.info["code"] = json!("exit_nonzero");
        let mut with_code = entry("ewa", "failed", "");
        with_code.activity.note("CANARY /tmp/plik");
        with_code.info["code"] = json!("exit_nonzero");
        with_code.info["exit_code"] = json!(137);
        let mut running = entry("jan", "running", "");
        running.info["silent_ms"] = json!(420_000);
        running.info["repeated_at"] = json!(vec![NOW; 4]);
        let boards = [board(1, vec![failed, with_code, running])];
        let scene = build(&boards, None, &[], NOW);
        assert_eq!(scene.cards[0].what, "CLI zakończyło się błędem");
        assert_eq!(scene.cards[1].what, "CLI (kod 137)");
        assert!(!format!("{scene:?}").contains("CANARY"));
        assert_eq!(scene.cards[2].note, "⚠ możliwa pętla ×4 · cisza 7 min");
        let closed = build(&boards, Some(NOW), &[], NOW);
        assert!(!closed.cards[2].alarm && closed.cards[2].note.is_empty());
        // The exit code stays visible inside both tall and stacked cards.
        for (w, h) in [(80, 24), (60, 20)] {
            let pic = ui::cards::draw(&scene, &ui::cards::Look::default(), w, h);
            let rendered: String = (0..pic.canvas.height())
                .map(|y| {
                    pic.canvas
                        .row(y)
                        .iter()
                        .filter(|c| c.ch != '\0')
                        .map(|c| c.ch)
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(rendered.contains("CLI (kod 137)"), "{w}×{h}:\n{rendered}");
        }
    }

    #[test]
    fn states_and_privacy() {
        use State::*;
        #[rustfmt::skip]
        let cases = [
            ("running", "closed", Rest, "stoi", "brak połączenia"),
            ("waiting", "closed", Rest, "stoi", "brak połączenia"),
            ("queued", "closed", Rest, "stoi", "brak połączenia"),
            ("done", "closed question", Rest, "stoi", "brak połączenia"),
            ("paused", "closed choice", Rest, "stoi", "brak połączenia"),
            ("needs_confirmation", "", Ask, "pyta", "Odpowiedz w czacie zarządcy"),
            ("done", "approval", Ask, "pyta", "Zgoda?"),
            ("paused", "choice", Ask, "pyta", "wymaga wyboru modelu"),
            ("running", "choice", Work, "szuka", "w plikach"),
            ("waiting", "", Wait, "czeka", "na agentów"),
            ("queued", "", Wait, "czeka", "w kolejce"),
            ("timeout", "rate_limit", Fault, "stoi", "limit codex"),
            ("failed", "provider_limit", Fault, "stoi", "limit codex"),
            ("timeout", "", Fault, "błąd", "limit czasu"),
            ("failed", "empty_result", Fault, "błąd", "brak odpowiedzi"),
            ("failed", "", Fault, "błąd", "wyszukiwanie"),
            ("done", "", Done, "gotowe", "1h03 temu"),
            ("paused", "", Rest, "stoi", "wstrzymany"),
            ("stopped", "", Rest, "stoi", "zatrzymany"),
            ("idle", "", Rest, "czeka", "na zadanie"),
        ];
        for (status, flag, state, verb, what) in cases {
            let mut j = entry("a", status, "");
            j.activity.note("szuka „CANARY” src");
            j.info["silent_ms"] = json!(120000);
            j.info["choice_required"] = json!(flag.ends_with("choice"));
            j.info["code"] = json!(flag);
            if status == "done" {
                j.activity.end = Some(NOW / 1000 - 3780);
            }
            if flag == "closed question" {
                j.info["question"] = json!(true);
            }
            if flag == "approval" {
                j.info["question"] = json!(true);
                j.info["approval"] = json!({"question":"\x1b[31mZgoda?\x1b[0m"});
            }
            let scene = build(
                &[board(1, vec![j])],
                flag.starts_with("closed").then_some(NOW),
                &[],
                NOW,
            );
            let debug = format!("{scene:?}");
            assert!(!debug.contains("CANARY") && !debug.contains("domyśln"));
            let c = &scene.cards[0];
            assert_eq!(
                (c.state, c.verb.as_str(), c.what.as_str()),
                (state, verb, what),
                "{status} {flag}"
            );
            assert_eq!(c.alarm, state == Work);
            if state == Work {
                assert!(c.note.contains("cisza"));
                assert_eq!(c.chart, Chart::Missing("wczytuję wykres".into()));
            } else if state == Ask && flag != "choice" {
                assert_eq!(c.note, "czeka na Ciebie");
            }
        }
    }

    #[test]
    fn wait_list_is_complete_and_local_to_the_board() {
        let team = |pid, text: &str| {
            let mut j = entry("root", "waiting", "");
            j.activity.note("czeka na a");
            j.activity.note(text);
            j.activity.note("wynik od a");
            board(
                pid,
                vec![
                    j,
                    entry("a", "done", "│ "),
                    entry("b", "running", "  "),
                    entry("c", "idle", "    "),
                ],
            )
        };
        let boards = [team(12, "czeka na a, b"), team(34, "czeka na b, c")];
        let cs = build(&boards, None, &[], NOW).cards;
        assert_eq!(cs[0].name, "#12 root");
        assert_eq!(cs[4].name, "#34 root");
        assert_eq!(cs[0].what, "na b");
        assert!(!cs[1].awaited);
        assert!(cs[2].awaited);
        assert_eq!(cs[2].note, "root czeka");
        assert_eq!(cs[2].parent, Some(0));
        assert_eq!(cs[6].parent, Some(4));
        assert_eq!(cs[7].parent, Some(6));
        assert_eq!(cs[4].what, "na agentów");
        assert!(!cs[6].awaited);
        let mut b = team(1, "czeka na b");
        let name = "b".repeat(211);
        b.agents[2].info["name"] = json!(name);
        b.agents[0].activity.note(&format!("czeka na {name}"));
        assert!(!build(&[b], None, &[], NOW).cards[2].awaited);
    }

    #[test]
    fn models_effort_and_work_time() {
        for (name, level, short, steps) in [
            ("claude-opus-5-6", "high", "opus-5.6", 3),
            ("p/claude-haiku-5-5-20260101[1m]", "medium", "haiku-5.5", 2),
            ("gemini-4-neon-high", "high", "gemini-4-neon", 3),
            ("gpt-6.3-astra", "minimal", "gpt-6.3-astra", 1),
            ("gpt-6-10", "xhigh", "gpt-6.10", 4),
            ("m", "max", "m", 5),
            ("a", "other", "a", 0),
        ] {
            assert_eq!(model(name, level), short);
            assert_eq!(effort(level), (level, Some(steps)));
        }
        let j = || entry("a", "idle", "");
        let c = build(&[board(1, vec![j()])], None, &[], NOW)
            .cards
            .remove(0);
        assert_eq!(c.clock, None);
        assert_eq!(c.rested, Some(20));
        assert_eq!(c.model, "nieustalony");
        assert_eq!(c.effort, "nieustalony");
        assert_eq!(c.steps, Some(0));
        let mut j = j();
        j.info["effort_supported"] = json!(false);
        j.info["work_ms"] = json!(48000);
        j.info["status"] = json!("running");
        j.info["backend"] = json!("adapter");
        let c = build(&[board(1, vec![j])], None, &[], NOW).cards.remove(0);
        assert_eq!(c.clock, Some(68));
        assert_eq!(c.steps, None);
        assert!(c.effort.is_empty());
        assert_eq!(c.chart, Chart::Missing("bez pomiaru aktywności".into()));
        assert!(build(&[], None, &[], NOW).message.is_empty());
        assert_eq!(
            build(&[board(1, vec![])], None, &[], NOW).message,
            "Czekam na pierwszego agenta…"
        );
    }

    fn window(scope: &str, label: &str, left: f64, reset: u64) -> Window {
        Window {
            scope: scope.into(),
            label: label.into(),
            remaining_percent: Some(left),
            resets_at_ms: Some(reset),
        }
    }

    fn provider(backend: &str, windows: Vec<Window>) -> Provider {
        Provider {
            backend: backend.into(),
            status: Status::Ok,
            windows,
            read_at_ms: Some(NOW),
            source: String::new(),
            observed: Default::default(),
            history: Default::default(),
            expired_short: Default::default(),
            behind_latch: Default::default(),
        }
    }

    #[test]
    fn gauges_use_unrounded_measurements_and_skip_expired_values() {
        let reset = NOW + 112 * 60_000;
        let mut limits = [
            provider("other", vec![window("", "60 min", 25., reset)]),
            provider("pi", vec![]),
            provider("codex", vec![window("", "10 h", 0., NOW)]),
            provider(
                "claude",
                vec![
                    window("", "7 dni", 55., reset),
                    window("", "5 h", 0.4, reset),
                    window("", "7 dni", 20., reset),
                ],
            ),
            provider("agy", vec![]),
        ];
        limits[4].status = Status::Unknown;
        limits[2].status = Status::Stale;
        limits[2].read_at_ms = Some(NOW - 76 * 3600000);
        let meters = build(&[], None, &limits, NOW).meters;
        assert_eq!(
            meters.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            ["claude", "codex", "agy", "other"]
        );
        let m = &meters[0];
        assert!(!m.spent);
        assert_eq!(m.gauges[0].label, "5h");
        assert_eq!(m.gauges[0].left, Some(0.004));
        assert_eq!(m.gauges[1].left, Some(0.2));
        assert!(m.note.is_empty());
        assert_eq!(
            [&m.gauges[0], &m.gauges[1]].map(|g| g.renews_in),
            [Some(112); 2]
        );
        assert!((m.gauges[0].time_left.unwrap() - 112. / 300.).abs() < 1e-9);
        assert!((m.gauges[1].time_left.unwrap() - 112. / 10080.).abs() < 1e-9);
        // It renewed at this very moment.
        assert_eq!(meters[1].gauges[0].time_left, None);
        assert_eq!(meters[1].gauges[0].renews_in, None);
        assert!(!meters[1].spent);
        assert_eq!(meters[1].gauges[0].left, None);
        assert_eq!(meters[1].note, "pomiar sprzed 3d 4h");
        assert_eq!(meters[2].gauges[0].left, None);
        assert_eq!(meters[2].note, "brak pomiaru");
        assert_eq!(meters[3].gauges[0].label, "60m");
        // The reset is further than the length allows: keep the time only.
        assert_eq!(meters[3].gauges[0].time_left, None);
        assert_eq!(meters[3].gauges[0].renews_in, Some(112));
    }

    #[test]
    fn tightest_short_window_is_shown_and_equal_ones_never_swap() {
        let reset = NOW + 3_600_000;
        let labels = |windows: Vec<Window>| {
            let meters = build(&[], None, &[provider("claude", windows)], NOW).meters;
            let gauges = meters[0].gauges.iter();
            gauges
                .map(|g| (g.label.clone(), g.left))
                .collect::<Vec<_>>()
        };
        let all = vec![
            window("", "5 h", 80., reset),
            window("", "60 min", 30., reset),
            // It is over, so its zero says nothing.
            window("", "10 h", 0., NOW),
            window("", "7 dni", 50., reset),
        ];
        let want = [("60m".to_owned(), Some(0.3)), ("7d".to_owned(), Some(0.5))];
        assert_eq!(labels(all), want);
        // An exhausted limit comes back with the last of its windows.
        let spent = vec![
            window("", "10 h", 0., reset),
            window("", "5 h", 0., NOW + 4 * 3_600_000),
        ];
        let m = &build(&[], None, &[provider("claude", spent)], NOW).meters[0];
        assert_eq!(m.note, "wraca za 4h 0m");
        assert_eq!(m.gauges[0].renews_in, Some(240));
        let even = vec![
            window("", "5 h", 40., reset),
            window("", "60 min", 40., reset),
        ];
        let turned = even.iter().rev().cloned().collect();
        assert_eq!(labels(even), labels(turned));
    }

    #[test]
    fn time_mark_repaints_only_when_it_changes_cells() {
        const HOUR: u64 = 3_600_000;
        let window = |label, reset| window("", label, 60., NOW + reset);
        let limits = [provider(
            "claude",
            vec![window("5 h", 5 * HOUR), window("7 dni", 168 * HOUR)],
        )];
        let canvas = |ms: u64| {
            let scene = build(&[], None, &limits, NOW + ms);
            ui::cards::draw(&scene, &ui::cards::Look::default(), 80, 24).canvas
        };
        // One hour of readings twice a second.
        let mut old = canvas(0);
        let mut painted = 0;
        for i in 1..=7200 {
            let next = canvas(i * 500);
            painted += usize::from(next != old);
            old = next;
        }
        // Once a minute for the time and at most 13 times for the mark: 63 cells in 5 hours.
        assert!((60..=73).contains(&painted), "{painted}");
    }

    #[test]
    fn agy_limit_notes_follow_the_agents_pool() {
        let limits = [provider(
            "agy",
            vec![
                window("Gemini", "5 h · extra", 80., NOW + 60000),
                window("Claude and GPT models", "5 h", 0., NOW + 52 * 60000),
            ],
        )];
        let fallback = build(&[], None, &limits, NOW).meters;
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].name, "agy Gemini");
        let agent = |name: &str| {
            let mut j = entry(name, "failed", "");
            j.info["backend"] = json!("agy");
            j.info["model"] = json!(name);
            j.info["code"] = json!("usage_limit");
            j
        };
        let b = board(
            1,
            vec![agent("gemini-4-neon-high"), agent("claude-opus-5-6")],
        );
        let scene = build(&[b], None, &limits, NOW);
        assert_eq!(scene.meters.len(), 2);
        assert_eq!(scene.meters[0].name, "agy Claude/GPT");
        assert!(scene.meters[0].spent);
        assert_eq!(scene.meters[1].gauges[0].label, "5h");
        assert_eq!(scene.cards[0].effort, "high");
        assert_eq!(scene.cards[0].model, "gemini-4-neon");
        assert!(scene.cards[0].note.is_empty());
        assert_eq!(scene.cards[1].note, "wraca za 52m");
    }

    type Said = std::sync::Arc<std::sync::Mutex<Option<Report>>>;

    fn says(name: &str, turn: u64) -> AgentReport {
        AgentReport {
            name: name.into(),
            generation: 0,
            turn,
            measured: true,
            born_ms: NOW - 400_000,
            trail: Trail {
                first: NOW / 500 - 4,
                step_ms: 500,
                levels: vec![[100; 2]; 4],
            },
            now: [100; 3],
            waiting: vec![],
            doing: None,
            question: None,
            asked_ms: None,
            relay: None,
        }
    }

    /// Links to a session that answers once with these agents.
    fn heard(boards: &[Snapshot], period: Period, agents: Vec<AgentReport>) -> (Links, Instant) {
        let said: Said = Default::default();
        *said.lock().unwrap() = Some(Report {
            period,
            agents: Some(agents),
        });
        let mut links = Links::new(move |_, _| said.lock().unwrap().take().context("silent"));
        let begun = Instant::now();
        links.sync(boards, period, begun);
        while links.pending() {
            assert!(begun.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
            links.sync(boards, period, Instant::now());
        }
        (links, Instant::now())
    }

    #[test]
    fn live_data_fill_only_the_matching_turn() {
        let mut busy = entry("busy", "running", "");
        busy.info["turn"] = json!(2);
        busy.activity.note("czeka na model");
        let mut asks = entry("asks", "done", "");
        asks.info["question"] = json!(true);
        asks.info["turn"] = json!(3);
        let boards = [board(1, vec![busy, asks])];
        let agents = |turn| {
            let mut busy = says("busy", turn);
            busy.doing = Some("terminal · cargo".into());
            let mut asks = says("asks", turn + 1);
            asks.question = Some("Kanarek?".into());
            asks.asked_ms = Some(NOW - 45_000);
            vec![busy, asks]
        };
        let scene = |turn, later| {
            let (links, now) = heard(&boards, Period::Minute, agents(turn));
            let time = (NOW + later, now + Duration::from_millis(later));
            super::build(&boards, None, &[], (&links, Period::Minute), time)
        };
        let s = scene(2, 0);
        assert_eq!(s.cards[0].what, "cargo");
        assert_eq!(s.cards[1].what, "Kanarek?");
        assert_eq!(s.cards[1].note, "czeka na Ciebie 45s");
        assert!(matches!(s.cards[0].chart, Chart::Trail { live: true, .. }));
        assert!(matches!(s.cards[1].chart, Chart::Trail { live: false, .. }));
        // An operation is shown only as long as the report is fresh.
        assert_eq!(scene(2, 2500).cards[0].verb, "myśli");
        for turn in [1, 3] {
            let s = scene(turn, 0);
            assert_eq!(s.cards[0].verb, "myśli");
            assert_eq!(s.cards[0].chart, Chart::Blank);
            assert_eq!(s.cards[1].chart, Chart::Blank);
            assert!(!format!("{s:?}").contains("Kanarek"));
        }
    }

    #[test]
    fn silence_stops_the_chart_and_then_hides_it() {
        let boards = [board(
            1,
            vec![entry("busy", "running", ""), entry("rest", "done", "")],
        )];
        for period in [Period::Minute, Period::All] {
            let agents = vec![says("busy", 0), says("rest", 0)];
            let (links, now) = heard(&boards, period, agents);
            let charts = |later: u64| {
                let time = (NOW + later, now + Duration::from_millis(later));
                let cards = super::build(&boards, None, &[], (&links, period), time).cards;
                (cards[0].chart.clone(), cards[1].chart.clone())
            };
            let Chart::Trail {
                trail,
                live,
                at_ms,
                now: edge,
                span_ms,
            } = charts(1500).0
            else {
                panic!()
            };
            assert!(live && at_ms == NOW + 1500 && edge == [100; 3]);
            // The last level goes on up to the right edge.
            assert!((trail.first + trail.levels.len() as u64) * 500 > at_ms);
            assert_eq!(
                span_ms,
                if period == Period::All {
                    600_000
                } else {
                    60_000
                }
            );
            let still = charts(2500).0;
            assert!(matches!(still, Chart::Trail { live: false, .. }));
            let Chart::Trail { at_ms: a, .. } = still else {
                panic!()
            };
            let Chart::Trail { at_ms: b, .. } = charts(9500).0 else {
                panic!()
            };
            // Within the time between the answer and the first look at it.
            assert!(
                a.abs_diff(b) <= 1 && a.abs_diff(NOW + 2000) < 300,
                "{a} {b}"
            );
            let (busy, rest) = charts(10_500);
            assert_eq!(busy, Chart::Missing("brak połączenia z sesją".into()));
            let Chart::Trail {
                at_ms, now, live, ..
            } = rest
            else {
                panic!()
            };
            assert!(!live && at_ms == NOW + 10_500 && now == [0; 3]);
        }
    }

    #[test]
    fn an_adapter_without_a_measure_says_so() {
        let mut j = entry("busy", "running", "");
        j.info["backend"] = json!("adapter");
        let boards = [board(1, vec![j])];
        let mut a = says("busy", 0);
        a.measured = false;
        let (links, now) = heard(&boards, Period::Five, vec![a]);
        let s = super::build(&boards, None, &[], (&links, Period::Five), (NOW, now));
        let text = "bez pomiaru aktywności".into();
        assert_eq!(s.cards[0].chart, Chart::Missing(text));
    }

    #[test]
    fn only_children_still_awaited_glow() {
        let mut root = entry("root", "waiting", "");
        root.activity.note("czeka na a, b");
        let boards = [board(
            1,
            vec![root, entry("a", "done", "│ "), entry("b", "running", "  ")],
        )];
        assert!(build(&boards, None, &[], NOW).cards[1].awaited);
        let mut a = says("root", 0);
        a.waiting = vec!["b".into()];
        let (links, now) = heard(&boards, Period::Minute, vec![a, says("b", 0)]);
        let scene = |boards: &[Snapshot], ms| {
            let time = (NOW, now + Duration::from_millis(ms));
            super::build(boards, None, &[], (&links, Period::Minute), time)
        };
        let s = scene(&boards, 0);
        assert!(!s.cards[1].awaited && s.cards[2].awaited);
        assert_eq!(s.cards[0].what, "na b");
        // A new agent with the old name.
        let mut boards = boards;
        boards[0].agents[2].generation = 1;
        let s = scene(&boards, 0);
        assert!(!s.cards[2].awaited && s.cards[2].note.is_empty());
        assert_eq!(s.cards[0].what, "na agentów");
        // The snapshot is newer than a report that came long ago.
        boards[0].agents[2].generation = 0;
        boards[0].agents[0].activity.note("wynik od b");
        let s = scene(&boards, 5000);
        assert!(s.cards[1].awaited && !s.cards[2].awaited);
        assert_eq!(s.cards[0].what, "na a");
    }
}

#[cfg(test)]
mod grok_screen {
    use super::*;
    use crate::team::monitor::Activity;
    use serde_json::json;

    const NOW: u64 = 1_893_456_000_000;
    const WEEK_MS: u64 = 7 * 24 * 3_600_000;

    fn mk_entry(name: &str, backend: &str, status: &str) -> Entry {
        let mut activity = Activity::idle();
        activity.start = NOW / 1000 - 30;
        activity.last = activity.start;
        activity.events.clear();
        Entry {
            generation: 0,
            info: json!({
                "status": status,
                "backend": backend,
                "name": name,
                "indent": "",
                "work_ms": 0
            }),
            usage: None,
            activity,
        }
    }

    fn mk_board(root: &str, agents: Vec<Entry>) -> Snapshot {
        Snapshot {
            pid: 42,
            agents,
            id: "abcdef012345".into(),
            parley_version: None,
            root: root.into(),
            start: NOW / 1000 - 60,
            launch: None,
            usage: None,
            private: Some(false),
            shared: false,
        }
    }

    fn mk_provider(
        backend: &str,
        status: Status,
        read_at_ms: Option<u64>,
        windows: Vec<Window>,
    ) -> Provider {
        Provider {
            backend: backend.into(),
            status,
            windows,
            read_at_ms,
            source: "test".into(),
            observed: Default::default(),
            history: Default::default(),
            expired_short: Default::default(),
            behind_latch: Default::default(),
        }
    }

    fn mk_win(scope: &str, label: &str, left: Option<f64>, reset: Option<u64>) -> Window {
        Window {
            scope: scope.into(),
            label: label.into(),
            remaining_percent: left,
            resets_at_ms: reset,
        }
    }

    #[test]
    fn grok_worker_is_measured_fixed_effort_distinct_and_never_default() {
        let mut fixed = mk_entry("grok-fixed", "grok", "running");
        fixed.info["model"] = json!("grok-4.7");
        fixed.info["effort_supported"] = json!(false);
        fixed.activity.note("szuka narzędzia");

        let mut unselected = mk_entry("grok-pick", "grok", "paused");
        unselected.info["choice_required"] = json!(true);
        unselected.info["model"] = json!("default");
        unselected.info["effort"] = json!("domyślny");

        let boards = [mk_board(crate::team::grok::LABEL, vec![fixed, unselected])];
        let scene = build(
            &boards,
            None,
            &[],
            (&Links::default(), Period::Minute),
            (NOW, Instant::now()),
        );
        // Backend grok is measured (shows Loading, not "bez pomiaru aktywności").
        assert_eq!(
            scene.cards[0].chart,
            Chart::Missing("wczytuję wykres".into())
        );
        assert_eq!(scene.cards[0].model, "grok-4.7");
        assert_eq!(scene.cards[0].steps, None);
        assert!(scene.cards[0].effort.is_empty());
        assert_eq!(
            (scene.cards[0].verb.as_str(), scene.cards[0].what.as_str()),
            ("szuka", "narzędzia")
        );

        // Unselected worker is distinct from fixed model and never displays "domyślny"/"default".
        assert_eq!(scene.cards[1].model, "nieustalony");
        assert_eq!(scene.cards[1].effort, "nieustalony");
        assert_eq!(scene.cards[1].steps, Some(0));
        assert_eq!(scene.cards[1].state, State::Ask);
        assert_eq!(scene.cards[1].what, "wymaga wyboru modelu");
        let debug = format!("{scene:?}");
        assert!(!debug.contains("domyśln") && !debug.contains("default"));
    }

    #[test]
    fn grok_visibility_order_and_meter_variants() {
        let base_limits = |grok: Provider| {
            vec![
                mk_provider(
                    "agy",
                    Status::Ok,
                    Some(NOW),
                    vec![mk_win(
                        "Gemini Models",
                        "5 h",
                        Some(80.0),
                        Some(NOW + 3_600_000),
                    )],
                ),
                grok,
                mk_provider(
                    "codex",
                    Status::Ok,
                    Some(NOW),
                    vec![mk_win("primary", "5 h", Some(60.0), Some(NOW + 3_600_000))],
                ),
                mk_provider(
                    "claude",
                    Status::Ok,
                    Some(NOW),
                    vec![mk_win(
                        "five_hour",
                        "5 h",
                        Some(70.0),
                        Some(NOW + 3_600_000),
                    )],
                ),
            ]
        };

        // Unrelated installation: unknown empty Grok without role allocates no meter.
        let unrelated = base_limits(mk_provider("grok", Status::Unknown, None, vec![]));
        let names: Vec<_> = build(
            &[],
            None,
            &unrelated,
            (&Links::default(), Period::Minute),
            (NOW, Instant::now()),
        )
        .meters
        .into_iter()
        .map(|m| m.name)
        .collect();
        assert_eq!(names, ["claude", "codex", "agy"]);

        // Live Grok role with unknown measurement shows single "plan" gauge (no synthetic 5h).
        let grok_board = [mk_board(crate::team::grok::LABEL, vec![])];
        let s = build(
            &grok_board,
            None,
            &unrelated,
            (&Links::default(), Period::Minute),
            (NOW, Instant::now()),
        );
        assert_eq!(
            s.meters.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            ["claude", "codex", "agy", "grok"]
        );
        let gm = &s.meters[3];
        assert_eq!(gm.gauges.len(), 1);
        assert_eq!(gm.gauges[0].label, "plan");
        assert!(gm.gauges[0].neutral);
        assert_eq!(gm.note, "brak pomiaru");
        assert!(!gm.spent);

        // Fresh null-period reading preserves fractional remainder, omits time_left, offers reset note.
        let null_grok = mk_provider(
            "grok",
            Status::Ok,
            Some(NOW),
            vec![mk_win("plan", "plan", Some(57.75), Some(NOW + WEEK_MS))],
        );
        let s = build(
            &[],
            None,
            &base_limits(null_grok),
            (&Links::default(), Period::Minute),
            (NOW, Instant::now()),
        );
        let gm = &s.meters[3];
        assert_eq!(gm.gauges[0].label, "plan");
        assert_eq!(gm.gauges[0].left, Some(0.5775));
        assert_eq!(gm.gauges[0].time_left, None);
        assert!(!gm.gauges[0].neutral);
        assert_eq!(gm.gauges[0].low, Some(false));
        assert!(!gm.spent);
        assert_eq!(gm.gauges[0].renews_in, Some(7 * 1440));

        // Monthly reading uses "mies.", omits time_left.
        let monthly = mk_provider(
            "grok",
            Status::Ok,
            Some(NOW),
            vec![mk_win(
                "plan",
                "miesiąc",
                Some(45.0),
                Some(NOW + 20 * 86_400_000),
            )],
        );
        let s = build(
            &[],
            None,
            &base_limits(monthly),
            (&Links::default(), Period::Minute),
            (NOW, Instant::now()),
        );
        assert_eq!(s.meters[3].gauges[0].label, "mies.");
        assert_eq!(s.meters[3].gauges[0].time_left, None);
        assert_eq!(s.meters[3].gauges[0].low, Some(false));

        // Weekly reading uses "7d" and real time_left.
        let weekly = mk_provider(
            "grok",
            Status::Ok,
            Some(NOW),
            vec![mk_win("plan", "7 dni", Some(40.0), Some(NOW + WEEK_MS / 2))],
        );
        let s = build(
            &[],
            None,
            &base_limits(weekly),
            (&Links::default(), Period::Minute),
            (NOW, Instant::now()),
        );
        assert_eq!(s.meters[3].gauges[0].label, "7d");
        assert!(s.meters[3].gauges[0].time_left.is_some());
        assert!(!s.meters[3].gauges[0].neutral);

        // Stale zero reading is neutral, never spent, keeps age note.
        let stale_zero = mk_provider(
            "grok",
            Status::Stale,
            Some(NOW - 15 * 60_000),
            vec![mk_win("plan", "plan", Some(0.0), Some(NOW + 3_600_000))],
        );
        let s = build(
            &[],
            None,
            &base_limits(stale_zero),
            (&Links::default(), Period::Minute),
            (NOW, Instant::now()),
        );
        let gm = &s.meters[3];
        assert!(gm.gauges[0].neutral);
        assert!(!gm.spent);
        assert_eq!(gm.gauges[0].time_left, None);
        assert_eq!(gm.note, "pomiar sprzed 15m");

        // Renewed (expired) reading clears amount, neutral, not spent.
        let renewed = mk_provider(
            "grok",
            Status::Stale,
            Some(NOW - 60_000),
            vec![mk_win("plan", "plan", Some(0.0), Some(NOW))],
        );
        let s = build(
            &[],
            None,
            &base_limits(renewed),
            (&Links::default(), Period::Minute),
            (NOW, Instant::now()),
        );
        assert_eq!(s.meters[3].gauges[0].left, None);
        assert!(s.meters[3].gauges[0].neutral);
        assert!(!s.meters[3].spent);

        // Fresh zero reading sets spent=true and attaches recovery note.
        let fresh_zero = mk_provider(
            "grok",
            Status::Ok,
            Some(NOW),
            vec![mk_win("plan", "plan", Some(0.0), Some(NOW + 90 * 60_000))],
        );
        let s = build(
            &[],
            None,
            &base_limits(fresh_zero),
            (&Links::default(), Period::Minute),
            (NOW, Instant::now()),
        );
        assert!(s.meters[3].spent);
        assert!(!s.meters[3].gauges[0].neutral);
        assert_eq!(s.meters[3].note, "wraca za 1h 30m");
    }
}
