//! Terminal defaults and ANSI attributes only. The monitor never writes to the
//! agent's input. --once and redirected output use the same tree as the TUI.
use super::{Entry, Scope, Snapshot, Usage, label, now, read};
use anyhow::Result;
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

fn tokens(usage: Option<Usage>) -> String {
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
        fit(effort, 8)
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
    fn age(&self, t: u64) -> u64 {
        self.activity
            .end
            .unwrap_or(t)
            .saturating_sub(self.activity.start)
    }
    pub(super) fn model(&self) -> &str {
        self.activity
            .model
            .as_deref()
            .or(self.info["model"].as_str())
            .unwrap_or_else(|| match (self.field("backend"), self.field("status")) {
                ("agy", "idle") => "auto · przy starcie",
                ("agy", _) => "niezgłoszony",
                _ => "domyślny",
            })
    }
    pub(super) fn effort(&self) -> &str {
        self.activity
            .effort
            .as_deref()
            .or_else(|| {
                if self.field("backend") == "agy" {
                    super::super::agent::agy_effort(self.model())
                } else {
                    None
                }
            })
            .or(self.info["effort"].as_str())
            .unwrap_or("domyślny")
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
    fn rows(&self, w: usize, last: bool, t: u64, closed: bool) -> Lines {
        let last = self.info["last"].as_bool().unwrap_or(last);
        let indent = self.info["indent"].as_str().unwrap_or_default();
        let indent = if indent.chars().count() > w.saturating_sub(38).min(16) {
            "… "
        } else {
            indent
        };
        let branch = if last { "└─" } else { "├─" };
        let stem = if last { "  " } else { "│ " };
        let (style, mark, what) = match self.field("status") {
            "running" | "waiting" | "queued" if closed => (DIM, "–", "brak połączenia"),
            "running" => (BOLD, "●", self.activity.current()),
            "needs_confirmation" => (BOLD, "?", "czeka na Ciebie"),
            "waiting" => (BOLD, "◌", self.activity.current()),
            "paused" => (BOLD, "Ⅱ", "wstrzymano po wznowieniu"),
            "queued" => (NORMAL, "◷", "w kolejce"),
            "idle" => (NORMAL, "○", "czeka na zadanie"),
            "done" => (NORMAL, "✓", "gotowe"),
            "stopped" => (DIM, "■", "zatrzymany"),
            "timeout" => (BOLD, "!", "limit czasu"),
            _ => (BOLD, "!", "błąd"),
        };
        let tail = match (self.field("status"), what) {
            ("failed", _) => format!("{what} · {}", self.activity.current()),
            (_, "czeka na model") => {
                let recent = self
                    .activity
                    .events
                    .iter()
                    .rev()
                    .map(|(_, e)| e.as_str())
                    .find(|e| {
                        ["czyta ", "szuka ", "przegląda ", "terminal · "]
                            .iter()
                            .any(|s| e.starts_with(s))
                    });
                recent.map_or_else(|| what.into(), |last| format!("{what} · ostatnio {last}"))
            }
            _ => what.into(),
        };
        let name = self.field("name");
        let cli = self.field("backend");
        let role = self.role();
        let model = self.model();
        let effort = self.effort();
        let elapsed = if self.field("status") == "idle" {
            "  —  ".into()
        } else {
            clock(self.age(t))
        };
        let prefix = format!(" {indent}{branch} {mark} ");
        let used = tokens(self.usage);
        if w >= 112 {
            return vec![(
                style,
                format!(
                    "{}{used:>7}  {elapsed}  {tail}",
                    columns(w, &prefix, name, cli, model, effort, role)
                ),
            )];
        }
        let name = fit(name, (w / 5).clamp(8, 18));
        if w >= 74 {
            let role = fit(role, (w / 4).clamp(16, 28));
            return vec![
                (style, format!("{prefix}{name}  {role}  {elapsed}  {tail}")),
                (
                    NORMAL,
                    format!(
                        " {stem}   {}  {}  effort {effort}  {used} tok.",
                        fit(cli, 8),
                        fit(model, (w - 49).min(42))
                    ),
                ),
            ];
        }
        vec![
            (style, format!("{prefix}{name}  {role}")),
            (
                NORMAL,
                format!(
                    " {indent}{stem}   {cli} · {} · {effort}",
                    fit(model, w.saturating_sub(12 + cli.len() + effort.len()))
                ),
            ),
            (
                NORMAL,
                format!(" {indent}{stem}   {elapsed}  {used} tok.  {tail}"),
            ),
        ]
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
    let questions = s
        .agents
        .iter()
        .filter(|j| j.field("status") == "needs_confirmation")
        .count();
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
            state.push_str(&format!(" · ? potwierdzenia {questions}"));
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

fn details(j: &Entry, w: usize, h: usize, t: u64) -> Lines {
    let a = &j.activity;
    let mut lines = vec![];
    lines.push((BOLD, format!(" {}  ·  {}", j.field("name"), j.role())));
    let meta = format!(
        " CLI {}   model {}   effort {}",
        j.field("backend"),
        j.model(),
        j.effort()
    );
    if meta.chars().count() > w {
        lines.push((
            NORMAL,
            format!(" CLI {}   effort {}", j.field("backend"), j.effort()),
        ));
        lines.push((NORMAL, format!(" Model {}", j.model())));
    } else {
        lines.push((NORMAL, meta));
    }
    if let Some(phase) = j.phase() {
        lines.push((BOLD, format!(" {phase} · bez podpowiedzi z pamięci")));
    }
    if let Some(u) = j.usage {
        let turn = tokens(a.usage);
        let full = j.token_line(u);
        if full.chars().count() <= w {
            lines.push((NORMAL, full));
        } else {
            lines.push((NORMAL, format!(" Tokeny {}  ·  tura {turn}", u.total)));
            lines.push((
                NORMAL,
                format!(" ↓ {}  ↑ {}  cache {}", u.input, u.output, u.cached),
            ));
        }
    }
    if let Some(selected) = j.info["model"].as_str()
        && selected != j.model()
    {
        lines.push((NORMAL, format!(" Wybrany model {selected}")));
    }
    if let Some(selected) = j.info["effort"].as_str()
        && selected != j.effort()
    {
        lines.push((NORMAL, format!(" Wybrany effort {selected}")));
    }
    if let Some(question) = j.info["approval"]["question"].as_str() {
        lines.push((BOLD, format!(" ? {question}")));
        lines.push((NORMAL, " Odpowiedz w czacie koordynatora.".into()));
    }
    let access = if j.field("permissions") == "ask" {
        "edycja za zgodą"
    } else if j.field("permissions") == "workspace-write" {
        "edycja"
    } else {
        "odczyt"
    };
    let memory = if j.info["persistent"] == true {
        "wł."
    } else {
        "wył."
    };
    let queued = j.info["queued"].as_u64().unwrap_or(0);
    lines.push((
        NORMAL,
        format!(" {access} · pamięć {memory} · w kolejce {queued}"),
    ));
    if let Some(next) = j.info["next"].as_object() {
        let value = |k: &str| next.get(k).and_then(|v| v.as_str()).unwrap_or("domyślny");
        lines.push((
            NORMAL,
            format!(
                " Od następnej tury   {} · {} · {}",
                value("model"),
                value("effort"),
                value("permissions")
            ),
        ));
    }
    if j.field("status") == "idle" {
        lines.push((NORMAL, " Czeka na zadanie od koordynatora.".into()));
        lines.truncate(h);
        return lines;
    }
    let mut row = String::from(" Zadanie   ");
    let mut used = row.len();
    let max = lines.len() + (h / 3).clamp(1, 5) - 1;
    for word in a.task.split_whitespace() {
        let len = word.chars().map(width).sum::<usize>();
        if used + len > w && used > 11 {
            if lines.len() >= max {
                row.push('…');
                break;
            }
            lines.push((NORMAL, row.trim_end().to_owned()));
            row = "           ".into();
            used = 11;
        }
        row.push_str(word);
        row.push(' ');
        used += len + 1;
    }
    lines.push((NORMAL, row.trim_end().to_owned()));
    if j.running() {
        lines.push((
            NORMAL,
            format!(
                " Ostatni sygnał {} s temu  ·  narzędzia {}",
                t.saturating_sub(a.last),
                a.tools
            ),
        ));
    } else {
        lines.push((
            NORMAL,
            format!(" Czas {}  ·  narzędzia {}", clock(j.age(t)), a.tools),
        ));
    }
    let mut heading = String::from("─ Historia od startu ");
    if let (Some(pid), Some(ms)) = (j.info["pid"].as_u64(), j.info["spawn_ms"].as_u64()) {
        let elapsed = if ms == 0 { "<1".into() } else { ms.to_string() };
        heading.push_str(&format!("· PID {pid} · start {elapsed} ms "));
    }
    heading.push_str(&"─".repeat(w.saturating_sub(heading.chars().count())));
    lines.push((DIM, heading));
    for (i, (time, what)) in a.events.iter().rev().enumerate() {
        let at = clock(time.saturating_sub(a.start));
        let mut line = format!(" +{at}   ");
        let mut used = line.len();
        for ch in what.chars() {
            if used + width(ch) > w {
                lines.push((NORMAL, line));
                line = "          ".into();
                used = 10;
            }
            line.push(ch);
            used += width(ch);
        }
        lines.push((if i == 0 { BOLD } else { NORMAL }, line));
    }
    lines.truncate(h);
    lines
}

#[derive(Default)]
struct View {
    selected: usize,
    offset: usize,
    boards: Vec<Snapshot>,
    closed: bool,
    project: String,
    expanded: bool,
    closed_at: u64,
}

impl View {
    fn sync(&mut self, boards: Vec<Snapshot>) {
        if !self.closed && boards.is_empty() {
            self.closed_at = now();
        }
        self.closed = boards.is_empty() && !self.boards.is_empty();
        if self.closed {
            return;
        }
        let key = self
            .boards
            .iter()
            .flat_map(|s| s.agents.iter().map(move |a| (s.pid, a.field("name"))))
            .nth(self.selected);
        let mut keys = boards
            .iter()
            .flat_map(|s| s.agents.iter().map(move |a| (s.pid, a.field("name"))));
        self.selected = keys.position(|x| Some(x) == key).unwrap_or_default();
        self.boards = boards;
    }

    fn draw(&mut self, w: usize, h: usize, t: u64) -> Lines {
        if w < 38 || h < 10 {
            return vec![(BOLD, " Parley · min. 38 × 10 · q wyjście".into())];
        }
        let t = if self.closed { self.closed_at } else { t };
        let mut lines = vec![
            (BOLD, format!(" PARLEY   /   {}", self.project)),
            (DIM, "─".repeat(w)),
        ];
        let mut tree = vec![];
        let mut current = None;
        let mut continuations = Vec::new();
        let mut focus = 0;
        let mut focus_height = 1;
        let mut index = 0;
        for board in &self.boards {
            tree.push((BOLD, root(board, self.closed)));
            if w >= 112 && !board.agents.is_empty() {
                tree.push((DIM, header(w)));
            }
            for (i, j) in board.agents.iter().enumerate() {
                let mut rows = j.rows(w, i + 1 == board.agents.len(), t, self.closed);
                if index == self.selected {
                    focus = tree.len();
                    focus_height = rows.len();
                    rows[0].0 = SELECT;
                    current = Some(j);
                }
                continuations.extend(tree.len() + 1..tree.len() + rows.len());
                tree.extend(rows);
                index += 1;
            }
        }
        if tree.is_empty() {
            lines.push((BOLD, " Czekam na zespół w tym katalogu.".into()));
            lines.push((NORMAL, " W drugim panelu uruchom".into()));
            let example = if std::path::Path::new("./dist/parley").is_file() {
                "./dist/parley"
            } else {
                "parley"
            };
            lines.push((BOLD, format!(" {example}")));
        } else {
            let room = if self.expanded && current.is_some() {
                focus_height
            } else {
                (h - 4)
                    .div_ceil(2)
                    .max(h.saturating_sub(9).min(16))
                    .min(tree.len())
            };
            // Align scrolling to complete worker entries, including the metadata
            // and activity lines in narrow terminal panes.
            let boundary = |row: usize| row == tree.len() || !continuations.contains(&row);
            let min_offset = (focus + focus_height).saturating_sub(room);
            self.offset = self
                .offset
                .min(focus)
                .max(min_offset)
                .min(tree.len() - room);
            while self.offset > min_offset && !boundary(self.offset) {
                self.offset -= 1;
            }
            while !boundary(self.offset) {
                self.offset += 1;
            }
            let mut end = (self.offset + room).min(tree.len());
            while !boundary(end) {
                end -= 1;
            }
            lines.extend(tree.drain(self.offset..end));
            if let Some(j) = current {
                lines.push((DIM, "─".repeat(w)));
                lines.extend(details(j, w, h - lines.len() - 1, t));
            }
        }
        lines.resize(h - 1, (NORMAL, String::new()));
        let pos = if index == 0 {
            String::new()
        } else {
            format!("   {}/{}", self.selected + 1, index)
        };
        let toggle = if self.expanded {
            "drzewo"
        } else {
            "szczegóły"
        };
        lines.push((NORMAL, format!(" ↑↓ agent  ↵ {toggle}  q wyjście{pos}")));
        lines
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

fn chooser(boards: &[Snapshot], selected: usize, h: usize) -> Lines {
    let mut lines = vec![
        (BOLD, " PARLEY   /   Wybierz sesję".into()),
        (DIM, " ↑↓ wybór   Enter otwórz   q wyjście".into()),
    ];
    let room = h.saturating_sub(2).max(1);
    let offset = (selected + 1).saturating_sub(room);
    for (i, s) in boards.iter().enumerate().skip(offset).take(room) {
        let roles = s
            .agents
            .iter()
            .map(|j| j.field("name"))
            .collect::<Vec<_>>()
            .join(", ");
        let name = s.root.trim_end_matches(" · MCP");
        let text = format!(
            " {}  {}  {name}  ·  {}",
            if i == selected { "›" } else { " " },
            s.id,
            if roles.is_empty() {
                "czeka na zadania"
            } else {
                &roles
            }
        );
        lines.push((if i == selected { SELECT } else { NORMAL }, text));
    }
    lines.resize(h, (NORMAL, String::new()));
    lines
}

pub(super) fn run(once: bool, mut scope: Scope, owner: Option<i32>) -> Result<()> {
    // wcwidth uses LC_CTYPE for non-ASCII characters, including box drawing.
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"".as_ptr());
    }
    let mut agy = super::agy::Models::default();
    if once || !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        let mut boards = read()?;
        scope.filter(&mut boards);
        agy.fill(&mut boards);
        if boards.is_empty() {
            match &scope {
                Scope::Id(id) => println!("Brak aktywnej sesji {id} w tym katalogu."),
                _ => println!("Brak aktywnych zespołów w tym katalogu."),
            }
        }
        for s in &boards {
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
            for (i, j) in s.agents.iter().enumerate() {
                for (_, text) in j.rows(168, i + 1 == s.agents.len(), now(), false) {
                    println!(
                        "{}{}",
                        " ".repeat(text.len() - text.trim_start().len()),
                        label(&text, 512)
                    );
                }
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
    let mut prev = Vec::new();
    let mut size = (0, 0);
    let mut pick = 0;
    let mut pages = super::pages::Pages::default();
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
        let choosing = matches!(scope, Scope::Pick) && boards.len() > 1;
        pick = pick.min(boards.len().saturating_sub(1));
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        unsafe {
            libc::ioctl(1, libc::TIOCGWINSZ, &mut ws);
        }
        let (w, h) = (ws.ws_col as usize, ws.ws_row as usize);
        let mut out = io::stdout().lock();
        if (w, h) != size {
            prev.clear();
            size = (w, h);
            write!(out, "\x1b[2J")?;
        }
        let rows = if choosing {
            chooser(&boards, pick, h)
        } else {
            view.sync(std::mem::take(&mut boards));
            let mut rows = view.draw(w, h, now());
            if let Scope::Id(id) = &scope
                && view.boards.is_empty()
                && rows.len() > 4
            {
                rows[2] = (BOLD, format!(" Czekam na sesję {id}"));
                rows[3] = (NORMAL, String::new());
                rows[4] = (NORMAL, String::new());
            }
            pages.draw(rows, w, h, &view.boards)
        };
        for (i, (attr, text)) in rows.iter().enumerate() {
            if prev.get(i) != Some(&rows[i]) {
                let clean = text.replace(char::is_control, " ");
                write!(
                    out,
                    "\x1b[{};1H\x1b[0;{attr}m{}\x1b[0m",
                    i + 1,
                    fit(&clean, w)
                )?;
            }
        }
        prev = rows;
        out.flush()?;
        drop(out);
        let mut fd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut fd, 1, 150) } > 0 {
            let mut buf = [0; 64];
            let n = io::stdin().read(&mut buf)?;
            if n == 0 {
                break;
            }
            let count: usize = view.boards.iter().map(|b| b.agents.len()).sum();
            for c in &buf[..n] {
                if choosing {
                    match c {
                        b'q' | b'Q' | 3 | 4 => return Ok(()),
                        10 | 13 => {
                            scope = Scope::Id(boards[pick].id.clone());
                            break;
                        }
                        b'j' | b'B' | 9 => pick = (pick + 1).min(boards.len() - 1),
                        b'k' | b'A' => pick = pick.saturating_sub(1),
                        _ => {}
                    }
                    continue;
                }
                let project_before = pages.project();
                if pages.key(*c) {
                    if project_before != pages.project() {
                        view.boards.clear();
                        view.closed = false;
                        view.selected = 0;
                        view.offset = 0;
                    }
                    continue;
                }
                match c {
                    b'q' | b'Q' | 3 | 4 => return Ok(()),
                    10 | 13 => view.expanded = !view.expanded,
                    b'j' | b'B' | 9 => {
                        view.selected = (view.selected + 1).min(count.saturating_sub(1))
                    }
                    b'k' | b'A' => view.selected = view.selected.saturating_sub(1),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::monitor::Activity;
    use serde_json::json;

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
    fn tree_keeps_all_worker_fields_in_small_and_large_panes() {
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
            let text = j
                .rows(w, true, now(), false)
                .iter()
                .map(|(_, s)| fit(s, w))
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
}
