//! Terminal defaults and ANSI attributes only. The monitor never writes to the
//! agent's input. --once and redirected output use the same tree as the TUI.
mod charts;
mod dashboard;
mod details;
mod heading;
pub(super) mod keys;
pub(super) mod limits;
mod line;
pub(super) mod overview;
use super::groups::{self, Kind, Mark, Spot};
use super::{Entry, Scope, Snapshot, Usage, label, now, read};
use crate::team::quota::{self, Provider};
use anyhow::Result;
use keys::Key;
use line::{ACCENT, ERROR, Line, OK, WARN, len, panel};
use std::collections::HashSet;
use std::io::{self, IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const NORMAL: u8 = 0;
pub(super) const BOLD: u8 = 1;
pub(super) const DIM: u8 = 2;
pub(super) const SELECT: u8 = 7;
pub(super) type Lines = Vec<(u8, String)>;

unsafe extern "C" {
    fn wcwidth(ch: libc::wchar_t) -> libc::c_int;
}

pub(super) fn width(c: char) -> usize {
    if c.is_ascii() {
        1
    } else {
        match unsafe { wcwidth(c as libc::wchar_t) } {
            0 => 0,
            2 => 2,
            _ => 1,
        }
    }
}

pub(super) fn fit(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let mut left = n;
    let mut text = String::new();
    for c in s.chars() {
        let w = width(c);
        if w > left {
            while left == 0
                && let Some(last) = text.pop()
            {
                left += width(last);
            }
            if left > 0 {
                text.push('…');
                left -= 1;
            }
            break;
        }
        text.push(c);
        left -= w;
    }
    text + " ".repeat(left).as_str()
}

fn clock(sec: u64) -> String {
    match sec {
        0..3600 => format!("{:02}:{:02}", sec / 60, sec % 60),
        3600..86400 => format!("{:02}h{:02}", sec / 3600, sec / 60 % 60),
        _ => format!("{}d{:02}h", sec / 86400, sec / 3600 % 24),
    }
}

pub(super) fn tokens(usage: Option<Usage>) -> String {
    let Some(usage) = usage else {
        return "—".into();
    };
    let n = usage.total;
    match n {
        ..=99_999 => n.to_string(),
        100_000..=999_999 => format!("{}k", n / 1000),
        1_000_000..=999_999_999 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.1}G", n as f64 / 1e9),
    }
}

fn columns(
    w: usize,
    prefix: &str,
    name: &str,
    cli: &str,
    model: &str,
    effort: &str,
    role: &str,
) -> String {
    let extra = w.saturating_sub(112);
    let indent = prefix.chars().count().saturating_sub(6);
    let name = fit(
        name,
        (12 + (extra / 6).min(8)).saturating_sub(indent).max(6),
    );
    let role = fit(role, 20 + (extra / 3).min(20));
    let model = fit(model, 21 + (extra / 5).min(18));
    format!(
        "{prefix}{name}  {}  {model}  {}  {role}  ",
        fit(cli, 6 + (extra / 8).min(8)),
        fit(effort, 11)
    )
}

fn header(w: usize) -> String {
    format!(
        "{} TOKENY  CZAS   CZYNNOŚĆ",
        columns(w, "      ", "AGENT", "CLI", "MODEL", "EFFORT", "ROLA")
    )
}

impl Entry {
    fn token_line(&self, usage: Usage) -> String {
        let turn = self
            .activity
            .usage
            .map_or_else(|| "—".to_owned(), |v| v.total.to_string());
        format!(
            " Tokeny {} · wejście {} (cache {}) · wyjście {} · tura {turn}",
            usage.total, usage.input, usage.cached, usage.output
        )
    }

    pub(super) fn field(&self, key: &str) -> &str {
        self.info[key].as_str().unwrap_or("—")
    }
    pub(super) fn running(&self) -> bool {
        self.field("status") == "running"
    }
    fn turn_time(&self, t: u64) -> String {
        let a = &self.activity;
        if self.running() {
            return clock(t.saturating_sub(a.start));
        }
        if let Some(ms) = self.info["duration_ms"].as_u64() {
            return clock(ms / 1000);
        }
        a.end
            .map(|end| clock(end.saturating_sub(a.start)))
            .unwrap_or_else(|| "—".into())
    }

    pub(super) fn work_time(&self, t: u64) -> String {
        let Some(ms) = self.info["work_ms"].as_u64() else {
            // An older server may provide only the most recent turn.
            let turn = self.turn_time(t);
            return if turn == "—" {
                turn
            } else {
                format!("~{turn}")
            };
        };
        if self.running() {
            clock((ms / 1000).saturating_add(t.saturating_sub(self.activity.start)))
        } else if ms == 0 && self.activity.end.is_none() {
            "—".into()
        } else {
            clock(ms / 1000)
        }
    }
    pub(super) fn model(&self) -> &str {
        self.activity
            .model
            .as_deref()
            .or(self.info["model"].as_str())
            .unwrap_or("nieustalony")
    }
    pub(super) fn effort(&self) -> &str {
        super::effort_label(
            self.field("backend"),
            self.model(),
            self.activity.effort.as_deref(),
            self.info["effort"].as_str(),
            self.info["effort_supported"].as_bool(),
        )
    }
    fn phase(&self) -> Option<&'static str> {
        match self.info["round"].as_str()? {
            "independent" => Some("Praca niezależna"),
            "consult" => Some("Konsultacje"),
            "ready" => Some("Czeka na wspólny brief"),
            _ => None,
        }
    }
    fn role(&self) -> &str {
        self.info["role"].as_str().unwrap_or(self.field("name"))
    }
    /// Also covers consent forms of servers started before an upgrade.
    pub(super) fn asks(&self) -> bool {
        match self.field("status") {
            "needs_confirmation" => true,
            "done" => self.info["question"] == true,
            _ => false,
        }
    }
    pub(super) fn kind(&self, closed: bool) -> Option<Kind> {
        let choice = self.info["choice_required"] == true;
        groups::kind(self.field("status"), self.asks(), choice, !closed)
    }
    fn state(&self, closed: bool) -> (u8, &'static str, &str) {
        match self.field("status") {
            "running" | "waiting" | "queued" if closed => (DIM, "–", "brak połączenia"),
            "running" => {
                let action = match self.activity.current() {
                    "wywołuje read_file" => "czyta plik",
                    "wywołuje edit_file" => "edytuje plik",
                    "wywołuje write_file" => "zapisuje plik",
                    "zakończył read_file" => "odczyt zakończony",
                    "zakończył edit_file" => "edycja zakończona",
                    "zakończył write_file" => "zapis zakończony",
                    other => other,
                };
                (BOLD, "●", action)
            }
            "needs_confirmation" => (BOLD, "?", "czeka na Ciebie"),
            "waiting" => (BOLD, "◌", self.activity.current()),
            "queued" => (NORMAL, "◷", "w kolejce"),
            // Paused work cannot resume before the choice either.
            _ if self.info["choice_required"] == true => (WARN, "○", "wymaga wyboru modelu"),
            "paused" => (BOLD, "Ⅱ", "wstrzymano po wznowieniu"),
            "idle" => (NORMAL, "○", "czeka na zadanie"),
            "done" if self.asks() => (BOLD, "?", "ma pytanie"),
            "done" => (NORMAL, "✓", "gotowe"),
            "stopped" => (DIM, "■", "zatrzymany"),
            "timeout" => (BOLD, "!", "limit czasu"),
            _ => (BOLD, "!", "błąd"),
        }
    }
    fn snapshot_row(&self, last: bool, t: u64) -> String {
        let last = self.info["last"].as_bool().unwrap_or(last);
        let indent = self.info["indent"].as_str().unwrap_or_default();
        let branch = if last { "└─" } else { "├─" };
        let (_, mark, what) = self.state(false);
        let mut tail = if self.field("status") == "failed" {
            format!("{what} · {}", self.activity.current())
        } else {
            what.into()
        };
        let alert = self.alert(t, false);
        if !alert.is_empty() {
            tail.push_str(&format!(" · {alert}"));
        }
        let elapsed = self.work_time(t);
        let prefix = format!(" {indent}{branch} {mark} ");
        let used = tokens(self.usage);
        format!(
            "{}{used:>7}  {elapsed}  {tail}",
            columns(
                168,
                &prefix,
                self.field("name"),
                self.field("backend"),
                self.model(),
                self.effort(),
                self.role()
            )
        )
    }
}

fn root(s: &Snapshot, closed: bool) -> String {
    let active = s.agents.iter().filter(|j| j.running()).count();
    let queued = s
        .agents
        .iter()
        .filter(|j| j.field("status") == "queued")
        .count();
    let idle = s
        .agents
        .iter()
        .filter(|j| j.field("status") == "idle")
        .count();
    let questions = s.agents.iter().filter(|j| j.asks()).count();
    let errors = s
        .agents
        .iter()
        .filter(|j| matches!(j.field("status"), "failed" | "timeout"))
        .count();
    let status = if closed {
        "zakończono sesję".to_string()
    } else if s.agents.is_empty() {
        "czeka na zadania".into()
    } else {
        let mut state = format!("w toku {active}/{}", s.agents.len());
        if questions > 0 {
            state.push_str(&format!(" · ? pytania {questions}"));
        }
        if queued > 0 {
            state.push_str(&format!(" · kolejka {queued}"));
        }
        if idle > 0 {
            state.push_str(&format!(" · gotowi do pracy {idle}"));
        }
        if errors > 0 {
            state.push_str(&format!(" · błędy {errors}"));
        }
        state
    };
    let live = if closed || !s.shared {
        String::new()
    } else {
        super::pages::live(&s.id)
    };
    format!(
        " {}  #{}{}   {} tok.  ·  {status}",
        s.root,
        s.id,
        live,
        tokens(s.usage)
    )
}

#[derive(Default)]
struct View {
    selected: usize,
    offset: usize,
    page: usize,
    boards: Vec<Snapshot>,
    closed: bool,
    project: String,
    expanded: bool,
    models: bool,
    by_turn: bool,
    message: Option<String>,
    closed_at: u64,
    limits: Vec<Provider>,
    /// Session ID and name. Kept while a group is empty or the server restarts.
    folded: HashSet<(String, String)>,
}

/// Selectable rows with the index of their board.
fn spots(boards: &[Snapshot], folded: &HashSet<(String, String)>) -> Vec<(usize, Spot)> {
    let mut rows = vec![];
    for (b, s) in boards.iter().enumerate() {
        let open = |name: &str| !folded.contains(&(s.id.clone(), name.to_owned()));
        let list = groups::spots(&s.groups, s.agents.len(), open);
        rows.extend(list.into_iter().map(|spot| (b, spot)));
    }
    rows
}

/// A session keeps its ID after a restart of the server. The number tells apart
/// several servers of one session.
type Board = (String, usize);

fn marks(boards: &[Snapshot], spots: &[(usize, Spot)]) -> Vec<Mark<Board, String>> {
    let mark = |&(b, spot): &(usize, Spot)| {
        let s = &boards[b];
        let number = boards[..b].iter().filter(|o| o.id == s.id).count();
        let (group, agent) = match spot {
            Spot::Group(g, _) => (Some(s.groups[g].name.as_str()), None),
            Spot::Agent(i) => (groups::of(&s.groups, i), Some(s.agents[i].field("name"))),
        };
        Mark {
            scope: (s.id.clone(), number),
            group: group.map(str::to_owned),
            agent: agent.map(str::to_owned),
        }
    };
    spots.iter().map(mark).collect()
}

impl View {
    fn spots(&self) -> Vec<(usize, Spot)> {
        spots(&self.boards, &self.folded)
    }

    fn enter(&mut self) {
        match self.spots().get(self.selected) {
            _ if self.expanded => self.expanded = false,
            Some(&(b, Spot::Group(g, open))) => {
                let s = &self.boards[b];
                let key = (s.id.clone(), s.groups[g].name.clone());
                if open {
                    self.folded.insert(key);
                } else {
                    self.folded.remove(&key);
                }
            }
            Some(_) => self.expanded = true,
            None => {}
        }
    }

    fn go(&mut self, key: u8) {
        let last = self.spots().len().saturating_sub(1);
        let key = if key == 9 { b'j' } else { key };
        self.selected = step(key, self.selected, self.page, last);
        self.settle();
    }

    /// Start from the top of other boards. Folded groups stay folded.
    fn reset(&mut self) {
        self.boards.clear();
        self.closed = false;
        self.selected = 0;
        self.offset = 0;
        self.expanded = false;
    }

    /// Only an agent has details to open. A heading shows the tree again.
    fn settle(&mut self) {
        let spot = self.spots().get(self.selected).map(|s| s.1);
        self.expanded &= matches!(spot, Some(Spot::Agent(_)));
    }

    fn sync(&mut self, boards: Vec<Snapshot>) {
        if !self.closed && boards.is_empty() {
            self.closed_at = now();
        }
        self.closed = boards.is_empty() && !self.boards.is_empty();
        if self.closed {
            return;
        }
        let old_spots = self.spots();
        let old = marks(&self.boards, &old_spots);
        let all_spots = spots(&boards, &HashSet::new());
        let all = marks(&boards, &all_spots);
        // An open agent stays open, even after moving to a folded group.
        if self.expanded
            && let Some(was) = old.get(self.selected).filter(|m| m.agent.is_some())
            && let Some(i) = all.iter().position(|m| m.same(was))
            && let Some(group) = &all[i].group
        {
            let id = boards[all_spots[i].0].id.clone();
            self.folded.remove(&(id, group.clone()));
        }
        let new_spots = spots(&boards, &self.folded);
        let next = groups::follow(&old, self.selected, &marks(&boards, &new_spots), &all);
        // Rows added or removed above must not move the selected one on screen.
        let line = |boards: &[Snapshot], spots: &[(usize, Spot)], i: usize| match spots.get(i) {
            Some((b, _)) if boards.len() > 1 => i + b + 1,
            _ => i,
        };
        // At the top they stay visible, if the selection fits too.
        if self.offset > 0 {
            self.offset = (self.offset + line(&boards, &new_spots, next)).saturating_sub(line(
                &self.boards,
                &old_spots,
                self.selected,
            ));
        }
        self.selected = next;
        self.boards = boards;
        self.settle();
    }

    fn chrome(&self, w: usize, tab: usize) -> Vec<Line> {
        let mut top = Line::new(SELECT, " PARLEY ");
        let agents = self.boards.iter().flat_map(|b| &b.agents);
        let count = agents.clone().count();
        let mut stats = Line::default();
        if self.closed {
            stats.put(WARN, "sesja zakończona");
        } else if let Some(j) = agents.clone().find(|j| j.asks()) {
            let name = fit(j.field("name"), (w / 3).min(20));
            stats.put(WARN, format!("? {} · pytanie", name.trim_end()));
        } else if count > 0 {
            let busy = agents.clone().filter(|j| j.running()).count();
            let failed = agents
                .clone()
                .filter(|j| matches!(j.field("status"), "failed" | "timeout"))
                .count();
            let done = agents.filter(|j| j.field("status") == "done").count();
            if busy > 0 {
                stats.put(ACCENT, format!("● {busy}/{count}"));
            } else if done > 0 {
                stats.put(OK, format!("✓ {done}/{count}"));
            } else if failed == 0 {
                stats.put(DIM, format!("○ {count}"));
            }
            if failed > 0 {
                stats.put(ERROR, format!("  ! {failed}"));
            }
            if let Some(u) = self
                .boards
                .iter()
                .fold(None, |a, b| Usage::combine(a, b.usage))
            {
                let total = format!("   {} tok.", tokens(Some(u)));
                if stats.cells + len(&total) + 22 <= w {
                    stats.put(BOLD, total);
                }
            }
        }
        top.put(
            BOLD,
            format!(
                "  {}",
                fit(&self.project, w.saturating_sub(stats.cells + 12))
            ),
        );
        top.append(stats);
        let mut tabs = Line::new(NORMAL, " ");
        let names = if w >= 64 {
            ["Zespół", "Projekt", "Zdarzenia", "Zużycie", "Historia"]
        } else if w >= 48 {
            ["Zespół", "Projekt", "Log", "Tokeny", "Pamięć"]
        } else {
            ["Zesp", "Prj", "Log", "Tok", "Hist"]
        };
        for (i, name) in names.iter().enumerate() {
            let style = if tab == i { ACCENT } else { DIM };
            tabs.put(style, format!("{} ", i + 1));
            tabs.put(if tab == i { SELECT } else { NORMAL }, *name);
            if i < 4 {
                tabs.put(NORMAL, if w >= 64 { "    " } else { "  " });
            }
        }
        vec![top, tabs]
    }

    fn draw(&mut self, w: usize, h: usize, t: u64, pages: &mut super::pages::Pages) -> Vec<Line> {
        if w < 38 || h < 10 {
            return vec![Line::new(BOLD, " Parley · min. 38 × 10 · q wyjście")];
        }
        let mut rows = self.chrome(w, pages.tab as usize);
        if pages.tab != 0 {
            let mut other = pages.draw(w - 4, h - 3, &self.boards);
            let (_, tip) = other.pop().unwrap();
            let (_, title) = other.remove(0);
            let body = other
                .into_iter()
                .map(|(attr, s)| Line::new(attr, s))
                .collect();
            rows.extend(panel(w, h - 3, title.trim(), (NORMAL, ""), body));
            rows.push(Line::new(DIM, tip));
            return rows;
        }
        let tall = h >= limits::TALL && !self.limits.is_empty();
        if tall {
            let mut row = Line::new(NORMAL, " ");
            row.append(limits::compact(&self.limits, t * 1000, w - 2));
            rows.push(row);
        }
        rows.extend(self.dashboard(w, h - 3 - usize::from(tall), t));
        let mut foot = Line::new(NORMAL, " ");
        let spots = self.spots();
        let spot = spots.get(self.selected).map(|s| s.1);
        let keys = [
            ("↑↓", "agent"),
            (
                "↵",
                match spot {
                    _ if self.expanded => "drzewo",
                    Some(Spot::Group(_, true)) => "zwiń",
                    Some(Spot::Group(_, false)) => "rozwiń",
                    _ if w < 48 => "opis",
                    _ => "szczegóły",
                },
            ),
            ("m", if self.models { "praca" } else { "modele" }),
            ("q", if w < 48 { "wyjdź" } else { "wyjście" }),
        ];
        let narrow_group = w < 48 && matches!(spot, Some(Spot::Group(..)));
        for (key, name) in keys {
            if (self.expanded || narrow_group) && key == "m" {
                continue;
            }
            foot.put(ACCENT, key);
            foot.put(DIM, format!(" {name}  "));
        }
        let count = spots.len();
        let pos = format!("{}/{}", self.selected + 1, count);
        if !tall {
            let room = w.saturating_sub(foot.cells + pos.len() + 3);
            foot.append(limits::compact(&self.limits, t * 1000, room));
        }
        if count > 0 && w > foot.cells + pos.len() {
            foot.right(w - 1, NORMAL, &pos);
        }
        rows.push(foot);
        rows
    }
}

struct Terminal(libc::termios);
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

impl Terminal {
    fn start() -> Result<Self> {
        // This is a standalone CLI process. Polling keeps signal cleanup out of
        // the handler, including when a terminal sends SIGTERM or SIGHUP.
        unsafe {
            let mut orig = std::mem::zeroed();
            if libc::tcgetattr(0, &mut orig) < 0 {
                return Err(io::Error::last_os_error().into());
            }
            let mut mode = orig;
            mode.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
            mode.c_cc[libc::VMIN] = 1;
            mode.c_cc[libc::VTIME] = 0;
            for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                libc::signal(sig, stop as *const () as libc::sighandler_t);
            }
            if libc::tcsetattr(0, libc::TCSANOW, &mode) < 0 {
                return Err(io::Error::last_os_error().into());
            }
            let term = Self(orig);
            write!(io::stdout(), "\x1b[?1049h\x1b[?25l\x1b[?7l")?;
            Ok(term)
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
        }
        let _ = write!(io::stdout(), "\x1b[0m\x1b[?7h\x1b[?25h\x1b[?1049l");
        let _ = io::stdout().flush();
    }
}

fn chooser(boards: &[Snapshot], selected: usize, w: usize, h: usize) -> Vec<Line> {
    if w < 38 || h < 10 {
        return vec![Line::new(BOLD, "Parley · min. 38 × 10")];
    }
    let mut rows = vec![Line::new(SELECT, " PARLEY ")];
    let room = (h - 4) / 2;
    let offset = (selected + 1).saturating_sub(room);
    let mut body = vec![];
    for (i, s) in boards.iter().enumerate().skip(offset).take(room) {
        let mut row = Line::new(ACCENT, if i == selected { "▸ " } else { "  " });
        row.put(
            if i == selected { SELECT } else { BOLD },
            format!(" {} ", s.id),
        );
        row.put(NORMAL, format!("  {}", s.root.trim_end_matches(" · MCP")));
        row.right(w - 4, DIM, &tokens(s.usage));
        body.push(row);
        let agents = s
            .agents
            .iter()
            .map(|j| j.field("name"))
            .collect::<Vec<_>>()
            .join(", ");
        body.push(Line::new(
            DIM,
            format!(
                "   {}",
                if agents.is_empty() {
                    "czeka na zadania"
                } else {
                    &agents
                }
            ),
        ));
    }
    rows.extend(panel(
        w,
        h - 2,
        "Wybierz sesję",
        (ACCENT, &format!("{}/{}", selected + 1, boards.len())),
        body,
    ));
    rows.push(Line::new(DIM, " ↑↓ wybór   ↵ otwórz   q wyjście"));
    rows
}

fn dimensions() -> (usize, usize) {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    unsafe {
        libc::ioctl(1, libc::TIOCGWINSZ, &mut ws);
    }
    let (w, h) = (ws.ws_col as usize, ws.ws_row as usize);
    (w, h)
}

#[derive(Default)]
struct Screen {
    prev: Vec<Line>,
    size: (usize, usize),
}

impl Screen {
    fn paint(&mut self, mut rows: Vec<Line>, (w, h): (usize, usize), color: bool) -> Result<()> {
        let mut out = io::stdout().lock();
        if (w, h) != self.size {
            self.prev.clear();
            self.size = (w, h);
            write!(out, "\x1b[2J")?;
        }
        for (i, row) in rows.iter_mut().enumerate() {
            row.resize(w);
            if self.prev.get(i) != Some(row) {
                write!(out, "\x1b[{};1H{}", i + 1, row.render(color))?;
            }
        }
        self.prev = rows;
        out.flush()?;
        drop(out);
        Ok(())
    }
}

fn input(buf: &mut [u8]) -> io::Result<Option<usize>> {
    let mut fd = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    if unsafe { libc::poll(&mut fd, 1, 150) } > 0 {
        return io::stdin().read(buf).map(Some);
    }
    Ok(None)
}

/// Private sessions and the content of agents are only for the owner, never for
/// a worker, a coordinator or a pipe.
fn owner_terminal() -> bool {
    if ["PARLEY_WORKER", "PARLEY_COORDINATOR"]
        .iter()
        .any(|key| std::env::var_os(key).is_some())
        || !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
    {
        return false;
    }
    unsafe {
        let mut input: libc::stat = std::mem::zeroed();
        let mut output: libc::stat = std::mem::zeroed();
        libc::fstat(0, &mut input) == 0
            && libc::fstat(1, &mut output) == 0
            && input.st_uid == libc::geteuid()
            && output.st_uid == input.st_uid
            && input.st_rdev == output.st_rdev
    }
}

/// Jobs of the service always run as private. The global list names them too,
/// so the plain local list keeps their heading, without agents.
const SERVICE: &str = "Parley · usługa";

fn listed(s: &Snapshot) -> bool {
    s.public() || s.root == SERVICE
}

fn service_heading(id: &str) -> String {
    format!("{SERVICE}  #{id}   szczegóły tylko w terminalu")
}

fn group_heading(s: &Snapshot, group: usize) -> String {
    let name = label(&super::trace::clean(&s.groups[group].name), 200);
    format!("  Grupa {name} · {}", s.counts(group, false).text())
}

pub(super) fn run(once: bool, mut scope: Scope, owner: Option<i32>) -> Result<()> {
    // wcwidth uses LC_CTYPE for non-ASCII characters, including box drawing.
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"".as_ptr());
    }
    let mut agy = super::agy::Models::default();
    let mut history = super::super::journal::WorkLog::default();
    if once || !owner_terminal() {
        let mut boards = read()?;
        boards.retain(listed);
        scope.filter(&mut boards);
        agy.fill(&mut boards);
        super::fill_history(&mut boards, &mut history);
        boards.iter_mut().for_each(Snapshot::arrange);
        // The server of such a job looks like a private session, so it is gone.
        let mut jobs = super::service_jobs()?;
        jobs.retain(|id| scope.has(id) && boards.iter().all(|s| &s.id != id));
        if boards.is_empty() && jobs.is_empty() {
            match &scope {
                Scope::Id(id) => println!("Brak aktywnej sesji {id} w tym katalogu."),
                _ => println!("Brak aktywnych zespołów w tym katalogu."),
            }
        }
        for s in &boards {
            if !s.public() {
                println!("{}", service_heading(&s.id));
                continue;
            }
            println!("{}", label(&root(s, false), 200));
            if let Some(u) = s.usage {
                println!(
                    " Podagenci   {} tokenów · wejście {} (cache {}) · wyjście {}",
                    u.total, u.input, u.cached, u.output
                );
            }
            if !s.agents.is_empty() {
                println!("{}", header(168));
            }
            for spot in groups::spots(&s.groups, s.agents.len(), |_| true) {
                let i = match spot {
                    Spot::Agent(i) => i,
                    Spot::Group(g, _) => {
                        println!("{}", group_heading(s, g));
                        continue;
                    }
                };
                let j = &s.agents[i];
                let text = j.snapshot_row(i + 1 == s.agents.len(), now());
                println!(
                    "{}{}",
                    " ".repeat(text.len() - text.trim_start().len()),
                    label(&text, 512)
                );
                if let Some(phase) = j.phase() {
                    println!("    {phase} · bez podpowiedzi z pamięci");
                }
                if let Some(u) = j.usage {
                    println!("    {}", j.token_line(u));
                }
                if !j.activity.task.is_empty() {
                    println!("     {}", label(&j.activity.task, 1200));
                }
            }
        }
        for id in &jobs {
            println!("{}", service_heading(id));
        }
        for line in limits::snapshot(&quota::cached(), super::now_ms()) {
            println!("{line}");
        }
        return Ok(());
    }
    let _guard = Terminal::start()?;
    let mut view = View {
        project: std::env::current_dir()?
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        ..Default::default()
    };
    let color = std::env::var_os("NO_COLOR").is_none();
    if let Scope::Id(id) = &scope {
        view.message = Some(format!("Czekam na sesję {id}"));
    }
    let mut screen = Screen::default();
    let mut pick = 0;
    let mut pages = super::pages::Pages::default();
    let mut limits_at = 0;
    let mut reader = keys::Reader::default();
    while !STOP.load(Ordering::Relaxed) {
        if let Some(pid) = owner
            && unsafe { libc::kill(pid, 0) } != 0
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            break;
        }
        let mut boards = read()?;
        if matches!(scope, Scope::Pick) && boards.len() == 1 {
            scope = Scope::Id(boards[0].id.clone());
        }
        if !pages.project() {
            scope.filter(&mut boards);
        }
        agy.fill(&mut boards);
        super::fill_history(&mut boards, &mut history);
        boards.iter_mut().for_each(Snapshot::arrange);
        let choosing = matches!(scope, Scope::Pick) && boards.len() > 1;
        pick = pick.min(boards.len().saturating_sub(1));
        let (w, h) = dimensions();
        let rows = if choosing {
            chooser(&boards, pick, w, h)
        } else {
            view.sync(std::mem::take(&mut boards));
            let t = now();
            if limits_at <= t {
                view.limits = quota::cached();
                limits_at = t + 3;
            }
            view.draw(w, h, t, &mut pages)
        };
        screen.paint(rows, (w, h), color)?;
        let mut buf = [0; 64];
        let pressed = match input(&mut buf)? {
            Some(0) => break,
            Some(n) => reader.read(&buf[..n]),
            None if reader.timeout() => vec![Key::Byte(27)],
            None => continue,
        };
        for key in pressed {
            let (Key::Byte(c) | Key::Nav(c)) = key;
            if choosing {
                match c {
                    b'q' | b'Q' | 3 | 4 => return Ok(()),
                    10 | 13 => {
                        view.message = Some(format!("Czekam na sesję {}", boards[pick].id));
                        scope = Scope::Id(boards[pick].id.clone());
                        break;
                    }
                    9 => pick = (pick + 1).min(boards.len() - 1),
                    _ => pick = step(c, pick, h.saturating_sub(4) / 2, boards.len() - 1),
                }
                continue;
            }
            let project_before = pages.project();
            if pages.press(key) {
                if project_before != pages.project() {
                    view.reset();
                }
                continue;
            }
            match c {
                b'q' | b'Q' | 3 | 4 => return Ok(()),
                10 | 13 if pages.tab == 0 => view.enter(),
                b'w' if pages.tab == 0 => view.by_turn = !view.by_turn,
                b'm' if !view.expanded && pages.tab == 0 => view.models = !view.models,
                _ => view.go(c),
            }
        }
    }
    Ok(())
}

/// The position after a navigation key. Any other key keeps it.
pub(super) fn step(key: u8, pos: usize, page: usize, last: usize) -> usize {
    match key {
        b'j' => pos.saturating_add(1),
        b'k' => pos.saturating_sub(1),
        b'd' => pos.saturating_add(page.max(1)),
        b'u' => pos.saturating_sub(page.max(1)),
        b'g' => 0,
        b'G' => last,
        _ => pos,
    }
    .min(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::monitor::Activity;
    use serde_json::json;

    #[test]
    fn missing_choice_takes_precedence_over_paused_work() {
        for (missing, expected) in [
            (true, "wymaga wyboru modelu"),
            (false, "wstrzymano po wznowieniu"),
        ] {
            let mut j = Entry {
                usage: None,
                info: json!({"name":"worker","backend":"codex","status":"paused"}),
                activity: Activity::idle(),
            };
            // A running server adds the field only when a choice is missing.
            if missing {
                j.info["choice_required"] = json!(true);
            }
            assert_eq!(j.state(false).2, expected);
            assert!(j.snapshot_row(true, now()).ends_with(expected));
            // The counters of a group say the same as the rows.
            for status in ["idle", "paused", "done", "stopped"] {
                j.info["status"] = json!(status);
                if missing {
                    assert_eq!(j.state(false).2, expected, "{status}");
                    assert_eq!(j.kind(false), Some(Kind::Waiting), "{status}");
                }
            }
        }
    }

    #[test]
    fn plain_list_skips_private_and_unknown_sessions() {
        let mut s = team(&TEAM).pop().unwrap();
        for (private, expected) in [(Some(false), true), (Some(true), false), (None, false)] {
            s.private = private;
            assert_eq!(listed(&s), expected);
        }
        s.root = SERVICE.into();
        assert!(listed(&s) && !s.public());
    }

    #[test]
    fn no_room_means_no_text_even_without_width() {
        for s in ["", "abc", "測", "\u{301}", "\u{301}a"] {
            assert_eq!(fit(s, 0), "", "{s:?}");
        }
        assert_eq!(fit("abc", 2), "a…");
    }

    #[test]
    fn known_causes_replace_raw_errors_and_warnings_need_running_work() {
        let t = now();
        let mut v = View {
            boards: team(&[("ada", "", "failed"), ("jan", "", "running")]),
            ..Default::default()
        };
        let agents = &mut v.boards[0].agents;
        agents[0].activity.note("CANARY /tmp/plik");
        agents[0].info["code"] = json!("exit_nonzero");
        agents[0].info["exit_code"] = json!(3);
        agents[0].explain();
        agents[1].info["silent_ms"] = json!(420_000);
        agents[1].info["repeated_at"] = json!(vec![t * 1000; 4]);
        let row = agents[0].snapshot_row(false, t);
        assert!(row.ends_with("błąd · CLI zakończyło się błędem (kod 3)"));
        let row = agents[1].snapshot_row(true, t);
        assert!(
            row.ends_with(" · ⚠ możliwa pętla ×4 · cisza 7 min"),
            "{row}"
        );
        for (w, h) in [(38, 10), (54, 24), (80, 28), (132, 28)] {
            v.selected = 0;
            let text = screen(&mut v, w, h);
            assert!(text.contains("CLI zakończyło się"), "{w}x{h}: {text}");
            assert!(!text.contains("CANARY"), "{text}");
            v.selected = 1;
            let text = screen(&mut v, w, h);
            assert!(text.contains("⚠ możliwa pętla ×4"), "{w}x{h}: {text}");
            assert!(text.contains("cisza 7 min"), "{w}x{h}: {text}");
        }
        v.closed = true;
        assert!(!screen(&mut v, 80, 28).contains('⚠'));
        let j = &mut v.boards[0].agents[1];
        j.info["status"] = json!("done");
        assert!(j.alert(t, false).is_empty());
        // An older server does not tell the cause.
        j.info["status"] = json!("failed");
        j.activity.note("stary opis");
        j.explain();
        assert_eq!(j.activity.current(), "stary opis");
    }

    #[test]
    fn unknown_and_unsupported_effort_in_details_and_next_turn() {
        let j = Entry {
            usage: None,
            info: json!({"name":"worker","backend":"codex","status":"idle",
                "next":{"model":"fixed","effort_supported":false,"permissions":"read-only"}}),
            activity: Activity::idle(),
        };
        let text = details::agent(&j, 100, 24, now(), false, true, false)
            .iter()
            .map(Line::plain)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("fixed · brak") && text.matches("nieustalony").count() >= 2,
            "{text}"
        );
    }

    #[test]
    fn old_agy_snapshot_uses_the_effort_in_the_model_name() {
        let j = Entry {
            usage: None,
            info: json!({"backend":"agy","model":"gemini-4-carbon-high"}),
            activity: Activity::idle(),
        };
        assert_eq!(j.effort(), "high");
    }

    #[test]
    fn tree_and_details_keep_worker_fields_in_small_and_large_panes() {
        let mut a = Activity::new("Zbadaj zmianę");
        a.note("czyta lib.rs");
        let j = Entry {
            usage: Some(Usage {
                total: 12345,
                ..Usage::default()
            }),
            info: json!({"name":"mapa","role":"Architekt API","backend":"codex","model":"test-model","effort":"xhigh","status":"running"}),
            activity: a,
        };
        for w in [38, 48, 65, 74, 80, 110, 112, 132, 200] {
            let text = details::agent(&j, w, 21, now(), false, true, false)
                .iter()
                .map(Line::plain)
                .collect::<Vec<_>>()
                .join("\n");
            for field in [
                "mapa",
                "Architekt API",
                "codex",
                "test-model",
                "xhigh",
                "czyta lib.rs",
                "12345",
            ] {
                assert!(text.contains(field), "{w} missing {field}: {text}");
            }
        }
    }

    fn sample_view() -> View {
        let agents = (0..8).map(|i| {
            let mut activity = Activity::new("Sprawdź poprawki symulacji płynów w grze.");
            activity.note("wywołuje read_file");
            activity.note("zakończył read_file");
            activity.note("edytuje Liquid.cs");
            activity.tools=28;
            Entry {
                usage:Some(Usage {total:114000,..Usage::default()}),
                activity,
                info: json!({"name":format!("agent-{i}"),"status":"running","role":"Programista","backend":"agy","model":"gemini-4-neon-high","permissions":"workspace-write","persistent":true,"pid":92015,"spawn_ms":0})
            }
        }).collect();
        View {
            selected: 7,
            boards: vec![Snapshot {
                shared: false,
                private: Some(false),
                id: "abcdef012345".into(),
                usage: None,
                pid: 1,
                root: "Claude Code · MCP".into(),
                start: now(),
                agents,
                groups: vec![],
            }],
            ..View::default()
        }
    }

    /// Name, group and status of each agent. "ask" stands for an open question.
    fn team(agents: &[(&str, &str, &str)]) -> Vec<Snapshot> {
        let mut s = sample_view().boards.pop().unwrap();
        s.agents = agents
            .iter()
            .map(|&(name, group, status)| Entry {
                usage: None,
                info: json!({"name":name,"backend":"pi","model":"test","effort":"high",
                    "status":if status == "ask" { "done" } else { status },
                    "question":status == "ask",
                    "group":Some(group).filter(|g| !g.is_empty())}),
                activity: Activity::idle(),
            })
            .collect();
        s.arrange();
        vec![s]
    }

    fn selection(v: &View) -> String {
        let (b, spot) = v.spots()[v.selected];
        match spot {
            Spot::Group(g, _) => format!("[{}]", v.boards[b].groups[g].name),
            Spot::Agent(i) => v.boards[b].agents[i].field("name").into(),
        }
    }

    const TEAM: [(&str, &str, &str); 7] = [
        ("solo", "", "idle"),
        ("ada", "recenzenci", "ask"),
        ("jan", "wykonawcy", "running"),
        ("ewa", "recenzenci", "failed"),
        ("ola", "recenzenci", "running"),
        ("iza", "recenzenci", "done"),
        ("leo", "wykonawcy", "queued"),
    ];

    #[test]
    fn folded_groups_keep_questions_and_errors_visible_at_every_width() {
        let mut v = View {
            boards: team(&TEAM),
            ..Default::default()
        };
        assert_eq!(selection(&v), "[recenzenci]");
        for folded in [false, true] {
            if folded {
                v.enter();
            }
            for w in [38, 44, 48, 54, 62, 80, 104, 105, 132, 200] {
                for h in [10, 12, 14, 21, 24, 28, 40, 53] {
                    let rows = v.draw(w, h, now(), &mut super::super::pages::Pages::default());
                    assert_eq!(rows.len(), h);
                    for row in rows {
                        assert!(row.cells <= w, "{w}x{h}: {}", row.plain());
                    }
                }
                let text = screen(&mut v, w, 28);
                // The name alone is also the title of the details panel.
                let heading = if folded {
                    "▸▸ recenzenci"
                } else {
                    "▸▾ recenzenci"
                };
                let line = text.lines().find(|l| l.contains(heading)).unwrap();
                let short = line.contains("?1") && line.contains("!1");
                let long = line.contains("? pytania 1") && line.contains("! błędy 1");
                assert!(short || long, "{w}: {line}");
                for name in ["wykonawcy", "Pozostali", "solo", "jan"] {
                    assert!(text.contains(name), "{w} missing {name}: {text}");
                }
            }
            let text = screen(&mut v, 38, 53);
            assert_eq!(text.contains("├─ ? ada"), !folded, "{text}");
        }
        // The panel of the group still names its agents, problems first.
        let text = screen(&mut v, 132, 28);
        assert!(text.find("ada").unwrap() < text.find("ola").unwrap());
        assert!(text.contains("4 · pytania 1 · błędy 1 · w toku 1 · gotowe 1"));
    }

    #[test]
    fn selection_and_folding_survive_moves_removals_and_restarts() {
        let mut v = View {
            boards: team(&TEAM),
            ..Default::default()
        };
        v.selected = v.spots().len() - 3;
        assert_eq!(selection(&v), "leo");
        // The agent moves to another group, then to a folded one.
        let mut agents = TEAM;
        agents[6].1 = "recenzenci";
        v.sync(team(&agents));
        assert_eq!(selection(&v), "leo");
        v.sync(team(&TEAM));
        let fold = ("abcdef012345".to_owned(), "recenzenci".to_owned());
        v.folded.insert(fold.clone());
        v.selected = v
            .spots()
            .iter()
            .position(|s| s.1 == Spot::Agent(5))
            .unwrap();
        assert_eq!(selection(&v), "leo");
        v.sync(team(&agents));
        assert_eq!(selection(&v), "[recenzenci]");
        assert!(v.folded.contains(&fold));
        // A group can disappear for a while and stays folded.
        v.sync(team(&TEAM[..1]));
        assert_eq!(selection(&v), "solo");
        v.sync(team(&TEAM));
        assert!(v.folded.contains(&fold));
        assert_eq!(selection(&v), "solo");
        // Open details follow their agent instead.
        v.selected = v
            .spots()
            .iter()
            .position(|s| s.1 == Spot::Agent(5))
            .unwrap();
        v.expanded = true;
        v.sync(team(&agents));
        assert_eq!(selection(&v), "leo");
        assert!(!v.folded.contains(&fold));
        // A removed agent leaves the selection next to its place.
        v.sync(team(&agents[..6]));
        assert_eq!(selection(&v), "iza");
    }

    #[test]
    fn selection_survives_a_restart_and_stays_with_its_own_server() {
        // Two servers of one session, with the same agents.
        let boards = |pid: u32| {
            let mut boards = team(&TEAM);
            boards.extend(team(&TEAM));
            boards[0].pid = pid;
            boards[1].pid = pid + 1;
            boards
        };
        let mut v = View {
            boards: boards(1),
            ..Default::default()
        };
        for wanted in [(0, Spot::Agent(5)), (1, Spot::Agent(5))] {
            v.selected = v.spots().iter().position(|s| *s == wanted).unwrap();
            v.expanded = true;
            v.sync(boards(7));
            assert_eq!(v.spots()[v.selected], wanted);
            assert!(v.expanded);
            assert_eq!(selection(&v), "leo");
        }
    }

    #[test]
    fn a_group_heading_is_never_left_in_open_details() {
        let open = |name: &str| {
            let mut v = View {
                boards: team(&TEAM),
                expanded: true,
                ..Default::default()
            };
            while selection(&v) != name {
                v.selected += 1;
            }
            v
        };
        for (from, key, to, expanded) in [
            ("ada", b'j', "ewa", true),
            ("ada", b'k', "[recenzenci]", false),
            ("leo", b'g', "[recenzenci]", false),
            ("iza", 9, "[wykonawcy]", false),
        ] {
            let mut v = open(from);
            v.go(key);
            assert_eq!((selection(&v).as_str(), v.expanded), (to, expanded));
        }
        // The whole group of the open agent is gone.
        let mut v = open("jan");
        let rest: Vec<_> = TEAM.into_iter().filter(|a| a.1 != "wykonawcy").collect();
        v.sync(team(&rest));
        assert_eq!(selection(&v), "[Pozostali]");
        assert!(!v.expanded);
    }

    #[test]
    fn another_tab_closes_the_details_with_the_selection() {
        // Without groups the first row is an agent, which could stay open.
        let agents = [("ada", "", "idle"), ("jan", "", "idle")];
        let mut v = View {
            boards: team(&agents),
            selected: 1,
            expanded: true,
            ..Default::default()
        };
        v.reset();
        v.sync(team(&agents));
        assert_eq!(selection(&v), "ada");
        assert!(!v.expanded && !v.closed);
    }

    #[test]
    fn plain_group_heading_hides_a_secret_in_the_name() {
        let boards = team(&[("ada", "Testy token=CANARY", "running")]);
        assert_eq!(
            group_heading(&boards[0], 0),
            "  Grupa Testy [ukryto] · 1 · w toku 1"
        );
    }

    #[test]
    fn rows_added_above_do_not_move_the_selected_agent_on_screen() {
        let names: Vec<_> = (0..22).map(|i| format!("a{i:02}")).collect();
        let list = |skip: usize| {
            let agents = names[skip..].iter().map(|n| (n.as_str(), "", "idle"));
            team(&agents.collect::<Vec<_>>())
        };
        let mut v = View {
            boards: list(2),
            selected: 12,
            ..Default::default()
        };
        screen(&mut v, 60, 24);
        v.selected = 9;
        let place = |text: String| text.lines().position(|l| l.contains("▸")).unwrap();
        let before = place(screen(&mut v, 60, 24));
        v.sync(list(0));
        assert_eq!(selection(&v), "a11");
        assert_eq!(place(screen(&mut v, 60, 24)), before);
        // From the top the new rows can be seen.
        let mut v = View {
            boards: list(2),
            ..Default::default()
        };
        screen(&mut v, 60, 24);
        v.sync(list(0));
        assert_eq!(selection(&v), "a02");
        assert!(screen(&mut v, 60, 24).contains("a00"));
    }

    fn screen(view: &mut View, w: usize, h: usize) -> String {
        let rows = view.draw(w, h, now(), &mut super::super::pages::Pages::default());
        assert_eq!(rows.len(), h);
        rows.into_iter()
            .map(|mut row| {
                row.resize(w);
                row.plain()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn selected_agent_shows_present_work_without_an_event_feed() {
        let mut v = sample_view();
        for (w, h) in [(54, 32), (48, 24), (80, 28), (118, 26), (200, 38)] {
            let text = screen(&mut v, w, h);
            assert!(
                text.contains("▸") && text.contains("agent-0") && text.contains("agent-7"),
                "{text}"
            );
            for expanded in [false, true] {
                v.expanded = expanded;
                let text = screen(&mut v, w, h);
                for field in [
                    "agent-7",
                    "edytuje Liquid.cs",
                    "gemini-4-neon-high",
                    "high",
                    "edycja",
                    "28",
                    "114k",
                ] {
                    assert!(text.contains(field), "{field}: {text}");
                }
                for old in ["Historia od startu", "PID 92015", "read_file"] {
                    assert!(!text.contains(old), "{text}");
                }
                assert_eq!(text.contains("agent-0"), !expanded);
            }
            v.expanded = false;
        }
    }

    #[test]
    fn charts_stay_with_the_selected_agent_in_both_layouts() {
        let mut v = sample_view();
        let a = &mut v.boards[0].agents[7].activity;
        a.sample(false);
        for (w, h) in [(38, 24), (54, 32), (120, 27), (160, 40)] {
            v.by_turn = false;
            let text = screen(&mut v, w, h);
            for label in [
                "Co 5 s",
                "Wyj. tok/s",
                "czekam na CLI",
                "Narzędzia",
                "w tury",
                "TOKENY  CZAS",
            ] {
                assert!(text.contains(label), "{w} missing {label}: {text}");
            }
            if w >= 120 {
                assert!(text.contains("NARZĘDZIA  TOKENY  CZAS"));
            }
            v.by_turn = true;
            let text = screen(&mut v, w, h);
            assert!(text.contains("Tury · 1") && text.contains("w czas"));
        }
    }

    #[test]
    fn priority_messages_stay_visible_after_resizing_or_scrolling() {
        let mut view = sample_view();
        for (state, info, msg) in [
            // Consent form of a server started before an upgrade.
            (
                "needs_confirmation",
                json!({"permissions":"ask","approval":{"question":"Zezwolić na zapis?"}}),
                "Zezwolić na zapis?",
            ),
            (
                "done",
                json!({"question":true,"approval":null}),
                "Odpowiedz w czacie",
            ),
            ("failed", json!({}), "Brak dostępu do pliku"),
        ] {
            let j = &mut view.boards[0].agents[7];
            j.info["status"] = json!(state);
            let info = info.as_object().unwrap().clone();
            j.info.as_object_mut().unwrap().extend(info);
            j.activity.note(msg);
            for (w, h) in [(38, 10), (98, 10), (54, 32), (140, 22), (42, 11)] {
                let text = screen(&mut view, w, h);
                assert!(text.contains(msg), "{w}x{h}: {text}");
                assert_eq!(text.contains("· pytanie"), state != "failed", "{text}");
            }
        }
    }

    #[test]
    fn dashboard_stacks_or_splits_and_models_switch_without_moving_selection() {
        let mut v = sample_view();
        let vertical = screen(&mut v, 54, 24);
        assert!(vertical.lines().any(|s| s.starts_with("╭─ agent-7")));
        let wide = screen(&mut v, 120, 27);
        assert!(wide.lines().any(|s| s.contains("╮ ╭─ agent-7")));
        assert!(wide.contains("Tokeny") && wide.contains("Wejście") && wide.contains("Wyjście"));
        v.models = true;
        let models = screen(&mut v, 54, 24);
        assert!(
            models
                .lines()
                .filter(|s| s.contains("gemini-4-neon-high"))
                .count()
                >= 8
        );
        assert!(
            models
                .lines()
                .any(|s| s.contains("▸") && s.contains("agent-7"))
        );
        v.expanded = true;
        assert!(!screen(&mut v, 120, 27).contains("agent-0"));
    }

    #[test]
    fn navigation_panels_and_footers_fit_at_layout_boundaries() {
        let mut v = sample_view();
        for w in [38, 44, 46, 48, 54, 61, 64, 80, 104, 105, 125, 200] {
            for h in [10, 12, 15, 16, 19, 21, 24, 28, 30, 31, 34, 38, 53] {
                for models in [true, false] {
                    v.models = models;
                    let rows = v.draw(w, h, now(), &mut super::super::pages::Pages::default());
                    assert_eq!(rows.len(), h);
                    for row in rows {
                        assert!(row.cells <= w, "{w}x{h}: {}", row.plain());
                    }
                }
            }
        }
        let other = sample_view().boards.pop().unwrap();
        v.boards.push(other);
        v.selected = 15;
        assert!(screen(&mut v, 48, 14).contains("agent-7"));
        assert_eq!(chooser(&v.boards, 1, 48, 15).len(), 15);
    }

    #[test]
    fn limits_use_their_own_row_only_when_tall_and_never_break_the_layout() {
        let t = 1_000_000;
        let mut v = sample_view();
        for (w, h, expected) in [
            (120, 28, "claude 42% ↻02h10"),
            (120, 27, "codex 3% mało"),
            (80, 24, "codex 3% mało"),
            (38, 28, "codex 3% mało"),
            (38, 10, ""),
            (54, 12, ""),
        ] {
            v.limits = limits::sample(t * 1000);
            let rows = v.draw(w, h, t, &mut super::super::pages::Pages::default());
            assert_eq!(rows.len(), h);
            assert!(rows.iter().all(|r| r.cells <= w), "{w}x{h}");
            let text = rows.iter().map(Line::plain).collect::<Vec<_>>().join("\n");
            assert!(text.contains(expected), "{w}x{h}: {text}");
            assert!(text.contains("agent-7"), "{text}");
            // At 38 columns the key hints already fill the footer.
            assert!(w < 54 || text.contains("8/8"), "{text}");
        }
    }

    #[test]
    fn spans_only_use_terminal_attributes_and_never_replay_untrusted_escapes() {
        let mut row = Line::new(ACCENT, "żółć\x1b[2J\n");
        row.put(OK, "abcdef");
        row.resize(11);
        assert_eq!(len(&row.plain()), 11);
        assert!(!row.render(true).contains("\x1b[2J"));
        assert!(row.render(true).contains("\x1b[0;36m"));
        assert!(!row.render(false).contains("\x1b[0;36m"));
        assert!(!row.render(false).contains("\x1b[0;32m"));
    }

    #[test]
    fn totals_stay_on_each_agent_row_even_when_compact_or_switching_models() {
        let mut v = sample_view();
        for (i, j) in v.boards[0].agents.iter_mut().enumerate() {
            j.info["work_ms"] = json!(60000 * (i + 1));
            j.activity.start = 100;
            j.usage.as_mut().unwrap().total = (120000 + i * 1000) as u64;
        }
        for (w, h) in [(38, 24), (54, 24), (54, 32), (80, 46), (110, 26), (160, 40)] {
            for models in [false, true] {
                v.models = models;
                let rows = v.draw(w, h, 107, &mut super::super::pages::Pages::default());
                assert!(rows.iter().any(|r| r.plain().contains("TOKENY  CZAS")));
                let mut column = None;
                for i in 0..8 {
                    let line = rows
                        .iter()
                        .map(Line::plain)
                        .find(|s| s.starts_with('│') && s.contains(&format!("agent-{i}")))
                        .unwrap();
                    let suffix = format!("{}k  0{}:07", 120 + i, 1 + i);
                    let pos = line
                        .find(&suffix)
                        .unwrap_or_else(|| panic!("{w}x{h}: {line}"));
                    let cells = len(&line[..pos]);
                    assert_eq!(*column.get_or_insert(cells), cells);
                }
            }
        }
        let j = &mut v.boards[0].agents[0];
        j.info["status"] = json!("waiting");
        assert_eq!(j.work_time(100000), "01:00");
        j.info["status"] = json!("done");
        j.info["duration_ms"] = json!(1234);
        assert_eq!(j.turn_time(100000), "00:01");
        assert_eq!(j.work_time(100000), "01:00");
    }
}
