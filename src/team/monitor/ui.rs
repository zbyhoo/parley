//! Team cards, plain snapshots and shared terminal handling.
pub(super) mod cards;
pub(super) mod keys;
pub(super) mod limits;
mod line;
pub(super) mod overview;
pub(in crate::team) mod sessions;
mod team;

use super::{Entry, Scope, Snapshot, Usage, agy, label, now, read};
use crate::team::journal::WorkLog;
use crate::team::quota::{self, Provider};
use anyhow::Result;
use keys::Key;
use line::{ACCENT, ERROR, Line, WARN, len, panel};

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) const NORMAL: u8 = 0;
pub(super) const BOLD: u8 = 1;
pub(super) const DIM: u8 = 2;
pub(super) const SELECT: u8 = 7;
pub(super) type Lines = Vec<(u8, String)>;

const SEQ_TIMEOUT: Duration = Duration::from_millis(150);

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

    fn work_time(&self, t: u64) -> String {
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
            .filter(|m| {
                !m.is_empty()
                    && !m.eq_ignore_ascii_case("default")
                    && !m.eq_ignore_ascii_case("domyślny")
            })
            .unwrap_or("nieustalony")
    }
    pub(super) fn effort(&self) -> &str {
        if self.info["effort_supported"].as_bool() == Some(false) {
            return "brak";
        }
        let value = super::effort_label(
            self.field("backend"),
            self.model(),
            self.activity.effort.as_deref(),
            self.info["effort"].as_str(),
            self.info["effort_supported"].as_bool(),
        );
        if value.eq_ignore_ascii_case("default") || value.eq_ignore_ascii_case("domyślny") {
            "nieustalony"
        } else {
            value
        }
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

    fn state(&self) -> (&'static str, &str) {
        match self.field("status") {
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
                ("●", action)
            }
            "needs_confirmation" => ("?", "czeka na Ciebie"),
            "waiting" => ("◌", self.activity.current()),
            "queued" => ("◷", "w kolejce"),
            // Paused work cannot resume before the choice either.
            _ if self.info["choice_required"] == true => ("○", "wymaga wyboru modelu"),
            "paused" => ("Ⅱ", "wstrzymano po wznowieniu"),
            "idle" => ("○", "czeka na zadanie"),
            "done" if self.asks() => ("?", "ma pytanie"),
            "done" => ("✓", "gotowe"),
            "stopped" => ("■", "zatrzymany"),
            "timeout" => ("!", "limit czasu"),
            _ => ("!", "błąd"),
        }
    }
    fn snapshot_row(&self, last: bool, t: u64) -> String {
        let last = self.info["last"].as_bool().unwrap_or(last);
        let indent = self.info["indent"].as_str().unwrap_or_default();
        let branch = if last { "└─" } else { "├─" };
        let (mark, what) = self.state();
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

fn live(id: &str) -> String {
    if !super::super::session::valid_id(id) {
        return String::new();
    }
    let Some(v) = super::existing_project_dir("projects")
        .and_then(|d| super::open_snapshot(&d.join(format!("live-{id}.json"))).ok())
        .and_then(|file| serde_json::from_reader::<_, serde_json::Value>(file).ok())
    else {
        return String::new();
    };
    if v["status"] != "working" {
        return String::new();
    }
    let what = v["tool"].as_str().unwrap_or("pracuje");
    format!(" · {what} {}", v["file"].as_str().unwrap_or(""))
}

fn root(s: &Snapshot) -> String {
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
    let status = if s.agents.is_empty() {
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
    let live = if s.shared { live(&s.id) } else { String::new() };
    format!(
        " {}  #{}{}   {} tok.  ·  {status}",
        s.root,
        s.id,
        live,
        tokens(s.usage)
    )
}

const SIGNALS: [libc::c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGWINCH];

extern "C" fn resize(_: libc::c_int) {}

struct Terminal(libc::termios, [libc::sighandler_t; SIGNALS.len()]);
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
            // A CLI can start in this process after the choice of a session.
            let handlers = SIGNALS.map(|sig| {
                let handler: extern "C" fn(libc::c_int) =
                    if sig == libc::SIGWINCH { resize } else { stop };
                libc::signal(sig, handler as *const () as libc::sighandler_t)
            });
            let term = Self(orig, handlers);
            if libc::tcsetattr(0, libc::TCSANOW, &mode) < 0 {
                return Err(io::Error::last_os_error().into());
            }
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
        for (sig, old) in SIGNALS.into_iter().zip(self.1) {
            unsafe {
                libc::signal(sig, old);
            }
        }
    }
}

fn chooser(boards: &[Snapshot], selected: usize, w: usize, h: usize) -> Vec<Line> {
    if w < 38 || h < 10 {
        return vec![Line::new(BOLD, "Parley · min. 38 × 10")];
    }
    let monitor_ver = env!("CARGO_PKG_VERSION");
    let mut top = Line::new(SELECT, " PARLEY ");
    let ver_tag = format!(" monitor {monitor_ver}");
    if top.cells + len(&ver_tag) <= w {
        top.put(DIM, ver_tag);
    }
    let mut rows = vec![top];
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
        let used_tokens = tokens(s.usage);
        let ver = s.parley_version.as_deref().unwrap_or("?");
        if w >= 54 && row.cells + 2 + len(ver) + 2 + len(&used_tokens) <= w - 4 {
            let style = if s
                .parley_version
                .as_deref()
                .is_some_and(|v| v != monitor_ver)
            {
                WARN
            } else {
                DIM
            };
            row.put(DIM, "  ");
            row.put(style, ver);
        }
        row.right(w - 4, DIM, &used_tokens);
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
    rows.push(Line::new(DIM, " ↑↓ wybór   ↵ otwórz   q/Esc wyjście"));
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
        let mut buf = String::new();
        if (w, h) != self.size {
            self.prev.clear();
            self.size = (w, h);
            buf.push_str("\x1b[2J");
        }
        for (i, row) in rows.iter_mut().enumerate() {
            row.resize(w);
            if self.prev.get(i) != Some(row) {
                let _ = write!(buf, "\x1b[{};1H{}", i + 1, row.render(color));
            }
        }
        self.prev = rows;
        if !buf.is_empty() {
            let mut out = io::stdout().lock();
            out.write_all(buf.as_bytes())?;
            out.flush()?;
        }
        Ok(())
    }
}

fn input(buf: &mut [u8]) -> io::Result<Option<usize>> {
    input_timeout(buf, 150)
}

fn input_timeout(buf: &mut [u8], timeout_ms: i32) -> io::Result<Option<usize>> {
    let mut fd = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    if unsafe { libc::poll(&mut fd, 1, timeout_ms) } > 0 {
        return io::stdin().read(buf).map(Some);
    }
    Ok(None)
}

// Keep keys after Enter when the chooser opens a team.
#[derive(Default)]
struct Input {
    reader: keys::Reader,
    deadline: Option<Instant>,
    pressed: std::vec::IntoIter<Key>,
}

impl Input {
    fn wait(&mut self, wake: Instant) -> io::Result<bool> {
        if self.pressed.len() > 0 {
            return Ok(true);
        }
        let mut buf = [0; 64];
        let timeout = self
            .deadline
            .unwrap_or(wake)
            .min(wake)
            .saturating_duration_since(Instant::now())
            .as_nanos()
            .div_ceil(1_000_000)
            .min(i32::MAX as u128) as i32;
        match input_timeout(&mut buf, timeout)? {
            Some(0) => return Ok(false),
            Some(n) => self.pressed = self.reader.read(&buf[..n]).into_iter(),
            None if self.deadline.is_some_and(|due| Instant::now() >= due) => {
                if self.reader.timeout() {
                    self.pressed = vec![Key::Byte(27)].into_iter();
                }
            }
            None => return Ok(true),
        }
        self.deadline = self.reader.pending().then(|| Instant::now() + SEQ_TIMEOUT);
        Ok(true)
    }
}

fn stopped(owner: Option<i32>) -> bool {
    STOP.load(Ordering::Relaxed)
        || owner.is_some_and(|pid| {
            (unsafe { libc::kill(pid, 0) } != 0)
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        })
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

pub(super) fn run(once: bool, scope: Scope, owner: Option<i32>) -> Result<()> {
    // wcwidth uses LC_CTYPE for non-ASCII characters, including box drawing.
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"".as_ptr());
    }
    if once || !owner_terminal() {
        let mut boards = read()?;
        boards.retain(Snapshot::public);
        scope.filter(&mut boards);
        agy::Models::default().fill(&mut boards);
        super::fill_history(&mut boards, &mut WorkLog::default());

        if boards.is_empty() {
            match &scope {
                Scope::Id(id) => println!("Brak aktywnej sesji {id} w tym katalogu."),
                _ => println!("Brak aktywnych zespołów w tym katalogu."),
            }
        }
        for s in &boards {
            println!("{}", label(&root(s), 200));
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
        for line in limits::snapshot(&quota::cached(), super::now_ms()) {
            println!("{line}");
        }
        return Ok(());
    }
    let _guard = Terminal::start()?;
    team::run(scope, owner)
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
                generation: 0,
                usage: None,
                info: json!({"name":"worker","backend":"codex","status":"paused"}),
                activity: Activity::idle(),
            };
            // A running server adds the field only when a choice is missing.
            if missing {
                j.info["choice_required"] = json!(true);
            }
            assert_eq!(j.state().1, expected);
            assert!(j.snapshot_row(true, now()).ends_with(expected));
            for status in ["idle", "paused", "done", "stopped"] {
                j.info["status"] = json!(status);
                if missing {
                    assert_eq!(j.state().1, expected, "{status}");
                }
            }
        }
    }

    #[test]
    fn plain_list_skips_private_and_unknown_sessions() {
        let mut s = board(vec![]);
        for (private, expected) in [(Some(false), true), (Some(true), false), (None, false)] {
            s.private = private;
            assert_eq!(s.public(), expected);
        }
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
        let mut s = team(&[("ada", "failed"), ("jan", "running")]);
        let agents = &mut s.agents;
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
        let j = &mut agents[1];
        assert!(j.alert(t, true).is_empty());
        j.info["status"] = json!("done");
        assert!(j.alert(t, false).is_empty());
        // An older server does not tell the cause.
        j.info["status"] = json!("failed");
        j.activity.note("stary opis");
        j.explain();
        assert_eq!(j.activity.current(), "stary opis");
    }

    #[test]
    fn unknown_and_unsupported_effort() {
        let mut j = Entry {
            generation: 0,
            usage: None,
            info: json!({"backend":"codex"}),
            activity: Activity::idle(),
        };
        assert_eq!(j.model(), "nieustalony");
        assert_eq!(j.effort(), "nieustalony");
        j.info["effort_supported"] = json!(false);
        assert_eq!(j.effort(), "brak");
    }

    #[test]
    fn old_agy_snapshot_uses_the_effort_in_the_model_name() {
        let j = Entry {
            generation: 0,
            usage: None,
            info: json!({"backend":"agy","model":"gemini-4-carbon-high"}),
            activity: Activity::idle(),
        };
        assert_eq!(j.effort(), "high");
    }

    #[test]
    fn plain_row_keeps_worker_fields() {
        let mut a = Activity::new("Zbadaj zmianę");
        a.note("czyta lib.rs");
        let j = Entry {
            generation: 0,
            usage: Some(Usage {
                total: 12345,
                ..Usage::default()
            }),
            info: json!({"name":"mapa","role":"Architekt API","backend":"codex","model":"test-model","effort":"xhigh","status":"running"}),
            activity: a,
        };
        let text = j.snapshot_row(true, now());
        for field in [
            "mapa",
            "Architekt API",
            "codex",
            "test-model",
            "xhigh",
            "czyta lib.rs",
            "12345",
        ] {
            assert!(text.contains(field), "missing {field}: {text}");
        }
    }

    fn board(agents: Vec<Entry>) -> Snapshot {
        Snapshot {
            launch: None,
            shared: false,
            private: Some(false),
            id: "abcdef012345".into(),
            parley_version: None,
            usage: None,
            pid: 1,
            root: "Claude Code · MCP".into(),
            start: now(),
            agents,
        }
    }

    /// Name and status of each agent. "ask" stands for an open question.
    fn team(agents: &[(&str, &str)]) -> Snapshot {
        let agents = agents
            .iter()
            .map(|&(name, status)| Entry {
                generation: 0,
                usage: None,
                info: json!({"name":name,"backend":"pi","model":"test","effort":"high",
                    "status":if status == "ask" { "done" } else { status },
                    "question":status == "ask"}),
                activity: Activity::idle(),
            })
            .collect();

        board(agents)
    }

    #[test]
    fn chooser_fits_at_layout_boundaries() {
        let boards = [team(&[("ada", "idle")]), team(&[("jan", "done")])];
        for (w, h) in [(38, 10), (48, 15), (104, 24)] {
            let rows = chooser(&boards, 1, w, h);
            assert_eq!(rows.len(), h);
            assert!(rows.iter().all(|r| r.cells <= w));
            assert!(rows.iter().any(|r| r.plain().contains("jan")));
        }
    }

    #[test]
    fn spans_only_use_terminal_attributes_and_never_replay_untrusted_escapes() {
        let mut row = Line::new(ACCENT, "żółć\x1b[2J\n");
        row.put(ERROR, "abcdef");
        row.resize(11);
        assert_eq!(len(&row.plain()), 11);
        assert!(!row.render(true).contains("\x1b[2J"));
        assert!(row.render(true).contains("\x1b[0;36m"));
        assert!(!row.render(false).contains("\x1b[0;36m"));
        assert!(!row.render(false).contains("\x1b[0;31m"));
    }

    #[test]
    fn plain_row_keeps_total_tokens_and_work_across_turns() {
        let mut s = team(&[("ada", "running")]);
        let j = &mut s.agents[0];
        j.info["work_ms"] = json!(60000);
        j.activity.start = 100;
        j.usage = Some(Usage {
            total: 120000,
            ..Usage::default()
        });
        assert!(j.snapshot_row(true, 107).contains("120k  01:07"));
        j.info["status"] = json!("waiting");
        assert_eq!(j.work_time(100000), "01:00");
        j.info["status"] = json!("done");
        j.info["duration_ms"] = json!(1234);
        assert_eq!(j.turn_time(100000), "00:01");
        assert_eq!(j.work_time(100000), "01:00");
    }

    #[test]
    fn spinner_frames_have_fixed_single_cell_width_and_cycle() {
        let mut seen = std::collections::HashSet::new();
        let mut picture = cards::draw(&cards::fixture(1), &cards::Look::default(), 80, 24);
        assert_eq!(picture.spinners.len(), 1);
        for i in 0..=cards::SPIN.len() {
            picture.spin(i);
            let spot = &picture.spinners[0];
            let ch = picture.canvas.row(spot.y)[spot.x].ch;
            assert_eq!(width(ch), 1);
            assert_eq!(ch.to_string(), cards::SPIN[i % cards::SPIN.len()]);
            assert_eq!(seen.insert(ch), i < cards::SPIN.len());
        }
    }

    #[test]
    fn animation_updates_only_visible_working_cards() {
        use cards::canvas::{Depth, Theme};
        let mut scene = cards::fixture(8);
        for card in &mut scene.cards[1..] {
            card.state = cards::State::Done;
        }
        let mut look = cards::Look::default();
        for (w, h) in [(44, 8), (80, 24), (160, 40)] {
            let mut picture = cards::draw(&scene, &look, w, h);
            assert_eq!(picture.spinners.len(), 1);
            let before = picture.canvas.clone();
            picture.spin(1);
            for depth in [Depth::True, Depth::Mono] {
                let theme = Theme {
                    pair: look.pair,
                    depth,
                };
                let patch = theme.paint_spinners(&picture);
                assert!(patch.contains(cards::SPIN[1]));
                assert_eq!(patch, theme.paint(Some(&before), &picture.canvas));
            }
        }
        look.scroll = 1;
        assert!(cards::draw(&scene, &look, 44, 8).spinners.is_empty());
        assert!(cards::draw(&scene, &look, 43, 8).spinners.is_empty());
    }

    #[test]
    fn plain_rows_use_static_status_marks() {
        for (status, mark) in [
            ("running", "●"),
            ("done", "✓"),
            ("failed", "!"),
            ("timeout", "!"),
            ("needs_confirmation", "?"),
            ("ask", "?"),
            ("stopped", "■"),
            ("queued", "◷"),
            ("waiting", "◌"),
            ("paused", "Ⅱ"),
            ("idle", "○"),
        ] {
            let s = team(&[("ada", status)]);
            let row = s.agents[0].snapshot_row(true, now());
            assert!(row.starts_with(&format!(" └─ {mark} ada")), "{row}");
        }
    }
}

#[cfg(test)]
mod grok_screen {
    use super::*;
    use crate::team::monitor::{Activity, live::Links, scene};
    use crate::team::quota::{Provider, Status, Window};
    use cards::canvas::Ink;
    use serde_json::json;

    const NOW: u64 = 1_893_456_000_000;
    const WEEK_MS: u64 = 7 * 24 * 3_600_000;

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

    fn grok_board() -> Snapshot {
        let mut active = Entry {
            generation: 1,
            usage: None,
            info: json!({
                "name": "grok-dev",
                "role": "Wdrożenie",
                "backend": "grok",
                "model": "grok-4.7",
                "effort_supported": false,
                "status": "running",
                "indent": "",
                "work_ms": 15_000
            }),
            activity: Activity::new("Zbadaj zmianę"),
        };
        active.activity.start = NOW / 1000 - 20;
        active.activity.note("czyta src/lib.rs");

        let mut ask = Entry {
            generation: 2,
            usage: None,
            info: json!({
                "name": "grok-q",
                "role": "Pytanie",
                "backend": "grok",
                "model": "grok-4.7",
                "effort_supported": false,
                "status": "done",
                "question": true,
                "approval": {"question": "Zatwierdzić migrację?"},
                "indent": "",
                "work_ms": 8_000
            }),
            activity: Activity::idle(),
        };
        ask.activity.end = Some(NOW / 1000 - 5);

        Snapshot {
            launch: None,
            shared: false,
            private: Some(false),
            id: "abcdef012345".into(),
            parley_version: None,
            usage: None,
            pid: 99,
            root: crate::team::grok::LABEL.into(),
            start: NOW / 1000 - 120,
            agents: vec![active, ask],
        }
    }

    fn render_rows(canvas: &cards::canvas::Canvas) -> Vec<String> {
        (0..canvas.height())
            .map(|y| {
                canvas
                    .row(y)
                    .iter()
                    .filter(|c| c.ch != '\0')
                    .map(|c| c.ch)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn one_screen_layouts_at_60x16_80x24_and_120x36_across_grok_limit_states() {
        let board = grok_board();
        assert_eq!(board.agents[0].effort(), "brak");
        let header_line = root(&board);
        assert!(header_line.contains("Grok Build · MCP"));
        assert!(header_line.contains("w toku 1/2"));
        assert!(header_line.contains("? pytania 1"));
        assert!(!header_line.contains("domyśln"));

        let base = [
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
            mk_provider(
                "codex",
                Status::Ok,
                Some(NOW),
                vec![mk_win("primary", "5 h", Some(62.0), Some(NOW + 3_600_000))],
            ),
            mk_provider(
                "agy",
                Status::Ok,
                Some(NOW),
                vec![mk_win(
                    "Gemini Models",
                    "5 h",
                    Some(85.0),
                    Some(NOW + 3_600_000),
                )],
            ),
        ];

        let variants = [
            (
                "null-period",
                mk_provider(
                    "grok",
                    Status::Ok,
                    Some(NOW),
                    vec![mk_win("plan", "plan", Some(45.0), Some(NOW + WEEK_MS))],
                ),
            ),
            (
                "renewed",
                mk_provider(
                    "grok",
                    Status::Stale,
                    Some(NOW - 120_000),
                    vec![mk_win("plan", "plan", Some(0.0), Some(NOW))],
                ),
            ),
            (
                "weekly",
                mk_provider(
                    "grok",
                    Status::Ok,
                    Some(NOW),
                    vec![mk_win("plan", "7 dni", Some(40.0), Some(NOW + WEEK_MS / 2))],
                ),
            ),
            (
                "stale-zero",
                mk_provider(
                    "grok",
                    Status::Stale,
                    Some(NOW - 20 * 60_000),
                    vec![mk_win("plan", "plan", Some(0.0), Some(NOW + 3_600_000))],
                ),
            ),
        ];

        for (tag, grok) in variants {
            let mut limits = base.to_vec();
            limits.push(grok);
            let sc = scene::build(
                std::slice::from_ref(&board),
                None,
                &limits,
                (&Links::default(), cards::Period::Minute),
                (NOW, Instant::now()),
            );
            assert_eq!(
                sc.meters
                    .iter()
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>(),
                ["claude", "codex", "agy", "grok"],
                "{tag}"
            );

            for (w, h) in [(60, 16), (60, 20), (80, 24), (120, 36)] {
                let pic = cards::draw(&sc, &cards::Look::default(), w, h);
                assert_eq!((pic.canvas.width(), pic.canvas.height()), (w, h));
                let lines = render_rows(&pic.canvas);
                let full = lines.join("\n");
                // One screen, stable provider order in meter header, no "domyślny".
                let place = |name: &str| {
                    let name = format!(" {name} ");
                    let y = lines
                        .iter()
                        .position(|l| l.contains(&name) && l.starts_with(['╭', '├']))
                        .unwrap_or_else(|| panic!("{tag} {w}×{h}:\n{full}"));
                    let x = lines[y].find(&name).unwrap();
                    (y, lines[y][..x].chars().count())
                };
                let all = ["claude", "codex", "agy", "grok"].map(place);
                assert!(all.is_sorted(), "{tag} {w}×{h}:\n{full}");
                // Two by two unless the window is wide or a question needs the room.
                let one = w == 120 || h == 16;
                let (meter_y, _) = all[3];
                assert_eq!(all[0].0 == meter_y, one, "{tag} {w}×{h}:\n{full}");
                assert_eq!((all[0].0, meter_y), (all[1].0, all[2].0));
                assert!(meter_y + 3 <= h, "{tag} {w}×{h}: meter_y={meter_y}");
                assert!(!full.contains("domyśln"), "{tag} {w}×{h}:\n{full}");
                assert!(full.contains("grok-dev"), "{tag} {w}×{h}:\n{full}");
                assert!(full.contains("grok-q"), "{tag} {w}×{h}:\n{full}");

                // Check Grok meter cell inks in the rightmost column.
                let grok_start = if one { (w - 1) * 3 / 4 } else { w / 2 };
                let grok_row = &pic.canvas.row(meter_y + 1)[grok_start..];
                let meter_bottom_y = (meter_y + 3).min(h - 1);
                let grok_bottom = &pic.canvas.row(meter_bottom_y)[grok_start..];
                let cells = grok_row.iter().chain(grok_bottom);
                let grok_text: String = cells.map(|c| c.ch).collect();
                match tag {
                    "stale-zero" | "renewed" => {
                        // No stale alarm, no red zero, no pace alert, no renewal mark ┃.
                        assert!(
                            grok_row
                                .iter()
                                .all(|c| !matches!(c.ink, Ink::Fault | Ink::Alert(_) | Ink::Mark)),
                            "{tag} {w}×{h}"
                        );
                        assert!(
                            grok_bottom.iter().all(|c| c.ink != Ink::Fault),
                            "{tag} {w}×{h}"
                        );
                    }
                    "null-period" => {
                        assert!(grok_text.contains(if h == 16 { " pl " } else { " plan " }));
                        assert!(grok_text.contains(" 7d00h "));
                        // 45% fresh durationless uses ordinary calm Ink::Tone, no pace alert, no mark.
                        assert!(
                            grok_row.iter().any(|c| matches!(c.ink, Ink::Tone(_))),
                            "{tag} {w}×{h}"
                        );
                        assert!(
                            grok_row
                                .iter()
                                .all(|c| !matches!(c.ink, Ink::Fault | Ink::Alert(_) | Ink::Mark)),
                            "{tag} {w}×{h}"
                        );
                    }
                    "weekly" => {
                        // The mark and the time, in one row of meters and in two. The bars
                        // of the lowest window are too short for the mark.
                        assert!(grok_text.contains(" 7d ") && grok_text.contains(" 3d12h "));
                        let mark = grok_row.iter().any(|c| c.ink == Ink::Mark);
                        assert_eq!(mark, h != 16, "{tag} {w}×{h}");
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn limits_views_distinguish_zero_sub_one_missing_and_stale_without_stale_alarm() {
        let grok_zero = mk_provider(
            "grok",
            Status::Ok,
            Some(NOW),
            vec![mk_win("plan", "plan", Some(0.0), Some(NOW + 3_600_000))],
        );
        let grok_sub_one = mk_provider(
            "grok",
            Status::Ok,
            Some(NOW),
            vec![mk_win("plan", "plan", Some(0.4), Some(NOW + 3_600_000))],
        );
        let grok_missing = mk_provider("grok", Status::Unknown, None, vec![]);
        let grok_stale_zero = mk_provider(
            "grok",
            Status::Stale,
            Some(NOW - 15 * 60_000),
            vec![mk_win("plan", "plan", Some(0.0), Some(NOW + 3_600_000))],
        );

        let c_zero = limits::compact(std::slice::from_ref(&grok_zero), NOW, 80);
        assert!(
            c_zero.plain().contains("grok plan 0% mało"),
            "{}",
            c_zero.plain()
        );
        assert!(c_zero.render(true).contains("\x1b[0;33m"));

        let c_sub = limits::compact(std::slice::from_ref(&grok_sub_one), NOW, 80);
        assert!(
            c_sub.plain().contains("grok plan <1% mało"),
            "{}",
            c_sub.plain()
        );

        let c_miss = limits::compact(std::slice::from_ref(&grok_missing), NOW, 80);
        // Grok takes no space before its first reading.
        assert_eq!(c_miss.plain(), "");

        let c_stale = limits::compact(std::slice::from_ref(&grok_stale_zero), NOW, 80);
        assert!(
            c_stale.plain().contains("grok plan 0% ↻1h00 sprzed 15:00"),
            "{}",
            c_stale.plain()
        );
        assert!(!c_stale.plain().contains("mało"));
        assert!(!c_stale.render(true).contains("\x1b[0;33m"));

        // --once snapshot / provider detail consistency.
        let p_stale = limits::provider(&grok_stale_zero, NOW, 80);
        assert!(
            p_stale[0]
                .1
                .contains("Limit grok · nieaktualny, sprzed 15:00")
        );
        assert_eq!(p_stale[1].0, DIM);
        assert!(!p_stale[1].1.contains("mało"));
        assert!(p_stale[1].1.contains("0%"));

        let p_sub = limits::provider(&grok_sub_one, NOW, 80);
        assert_eq!(p_sub[1].0, WARN);
        assert!(p_sub[1].1.contains("<1% mało"));

        let p_miss = limits::provider(&grok_missing, NOW, 80);
        assert_eq!(p_miss[0].1, "Limit grok · nieznany");
    }

    #[test]
    fn chooser_shows_monitor_version_once_and_session_version_when_room_allows() {
        let current = env!("CARGO_PKG_VERSION");
        let make = |id: &str, ver: Option<&str>| Snapshot {
            launch: None,
            shared: false,
            private: Some(false),
            id: id.into(),
            parley_version: ver.map(str::to_owned),
            usage: None,
            pid: 1,
            root: "Claude Code · MCP".into(),
            start: now(),
            agents: vec![],
        };
        let boards = [
            make("same01", Some(current)),
            make("old002", Some("0.0.1")),
            make("unk003", None),
        ];

        let wide = chooser(&boards, 0, 80, 14);
        assert!(wide[0].plain().contains(&format!("monitor {current}")));
        let rendered: Vec<_> = wide.iter().map(|l| l.render(true)).collect();
        let plain: Vec<_> = wide.iter().map(Line::plain).collect();
        let old_row = plain.iter().position(|r| r.contains("old002")).unwrap();
        assert!(plain[old_row].contains("0.0.1"), "{}", plain[old_row]);
        assert!(
            rendered[old_row].contains("\x1b[0;33m0.0.1"),
            "{}",
            rendered[old_row]
        );
        let unk_row = plain.iter().position(|r| r.contains("unk003")).unwrap();
        assert!(plain[unk_row].contains("?"), "{}", plain[unk_row]);

        let narrow = chooser(&boards, 0, 40, 14);
        assert!(narrow[0].plain().contains(&format!("monitor {current}")));
        let narrow_plain: Vec<_> = narrow.iter().map(Line::plain).collect();
        assert!(narrow.iter().all(|l| l.cells <= 40));
        assert!(!narrow_plain.iter().any(|r| r.contains("0.0.1")));
    }
}
