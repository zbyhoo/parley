use super::super::global::{Catalog, Page, Roster, Row, Source};
use super::*;
use std::time::{Duration, Instant};

fn date(ms: u64) -> String {
    if ms == 0 {
        return "—".into();
    }
    let seconds = (ms / 1000) as libc::time_t;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&seconds, &mut t) }.is_null() {
        return "—".into();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    )
}

fn name(r: &Row) -> String {
    match (r.project.as_str(), r.alias.as_str()) {
        ("", "") => r.key.clone(),
        ("", alias) => alias.into(),
        (project, alias) if alias.is_empty() || alias == project => project.into(),
        (project, alias) => format!("{alias} · {project}"),
    }
}

fn metadata(r: &Row) -> Vec<String> {
    let mut lines = vec![
        format!("ID       {}", r.id),
        format!("Projekt  {}", name(r)),
        format!("Klucz    {}", r.key),
        format!("Źródło   {}", r.source),
        format!("CLI      {}", r.host),
        format!("Sesja    {}", r.state()),
        format!("Zapis    {}", r.status()),
        format!("Start    {}", date(r.start)),
        format!("Zmiana   {}", date(r.updated)),
    ];
    if let Some(n) = r.agents {
        lines.push(format!("Podagenci   {n}"));
    }
    if r.turns > 0 {
        lines.push(format!(
            "Tury agentów   {} · bez sukcesu {}",
            r.turns, r.failures
        ));
    }
    if !r.jobs.is_empty() {
        lines.push("Zadania · ostatni zapis".into());
        for job in r.jobs.iter().rev() {
            lines.push(format!("{}  {}", job.id, job.status));
            lines.push(format!("  {}", date(job.ms)));
        }
    }
    lines
}

fn details(r: &Row, roster: &Roster, width: usize) -> Vec<Line> {
    let mut rows = vec![];
    let mut add = |style, text: &str| {
        if len(text) <= width {
            rows.push(Line::new(style, text));
            return;
        }
        let indent = if text.starts_with("  ") { "  " } else { "" };
        for part in super::details::wrap(text, width - indent.len(), usize::MAX) {
            rows.push(Line::new(style, format!("{indent}{part}")));
        }
    };
    if roster.agents.is_empty() {
        add(
            DIM,
            match roster.source {
                Source::Live if !roster.partial => "Brak podagentów w tej sesji",
                Source::Team if !roster.partial => "Brak podagentów w zapisie",
                _ => "Brak danych o agentach",
            },
        );
    } else {
        for agent in &roster.agents {
            add(
                BOLD,
                &format!(
                    "{} · {} / {} · {}",
                    agent.name, agent.cli, agent.model, agent.role
                ),
            );
            add(NORMAL, &format!("  {} · {}", agent.state, agent.action));
        }
    }
    add(NORMAL, "");
    add(ACCENT, "Metadane sesji");
    for line in metadata(r) {
        add(NORMAL, &line);
    }
    rows
}

fn print(page: Page, history: bool) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "PARLEY · {} · {}",
        if history {
            "historia"
        } else {
            "aktywne i kolejka"
        },
        page.rows.len()
    )?;
    if page.incomplete {
        writeln!(out, "Uwaga · niepełne dane")?;
    }
    for r in page.rows {
        writeln!(
            out,
            "{}  {}  #{}  {}  {}  {}  {}  {}",
            date(r.updated),
            name(&r),
            r.id,
            r.state(),
            r.status(),
            r.source,
            r.host,
            r.key
        )?;
        if let Some(n) = r.agents {
            writeln!(out, "  Podagenci {n}")?;
        }
        if history {
            for j in r.jobs.iter().rev().filter(|j| j.id != r.id) {
                writeln!(out, "  {}  {}  {}", date(j.ms), j.id, j.status)?;
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct ViewState {
    page: Page,
    visible: Vec<usize>,
    selected: usize,
    scroll: usize,
    max_scroll: usize,
    offset: usize,
    project: String,
    room: usize,
    history: bool,
    details: Option<Roster>,
    editing: bool,
    query: Vec<u8>,
    escape: Vec<u8>,
    refresh: bool,
}

impl ViewState {
    fn row(&self) -> Option<&Row> {
        self.page.rows.get(*self.visible.get(self.selected)?)
    }

    // Reuse a historical roster only while its validated sources are
    // unchanged and the same details panel has stayed open.
    fn sync(&mut self, page: Page) -> bool {
        let previous = std::mem::replace(&mut self.page, page);
        let old = self.visible.get(self.selected).map(|&i| &previous.rows[i]);
        self.filter();
        if let Some(old) = old {
            if let Some(i) = self.visible.iter().position(|&i| {
                let r = &self.page.rows[i];
                r.key == old.key && r.id == old.id
            }) {
                self.selected = i;
                let row = &self.page.rows[self.visible[i]];
                return self.details.as_ref().is_some_and(|roster| {
                    self.refresh || roster.partial || !row.same_archive(old)
                });
            }
            self.details = None;
            self.scroll = 0;
        }
        false
    }

    fn filter(&mut self) {
        let q = String::from_utf8_lossy(&self.query).to_lowercase();
        self.visible = self
            .page
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                q.is_empty()
                    || r.matches_project(&q)
                    || r.state().contains(&q)
                    || r.host.contains(&q)
                    || r.source.contains(&q)
                    || r.id.to_lowercase().contains(&q)
                    || r.status().contains(&q)
                    || r.jobs.iter().any(|j| j.id.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect();
        self.selected = self.selected.min(self.visible.len().saturating_sub(1));
    }

    fn cancel(&mut self) {
        self.escape.clear();
        self.details = None;
        if self.editing {
            self.editing = false;
            self.query.clear();
            self.filter();
        }
    }

    fn keys(&mut self, bytes: &[u8]) -> bool {
        for &c in bytes {
            if matches!(c, 3 | 4) {
                return true;
            }
            if self.escape == [27] && !matches!(c, b'[' | b'O') {
                self.cancel();
            }
            if c == 27 {
                self.escape = vec![27];
                continue;
            }
            let key = if !self.escape.is_empty() {
                if self.escape.len() >= 32 {
                    if (0x40..=0x7e).contains(&c) {
                        self.escape.clear();
                    }
                    continue;
                }
                self.escape.push(c);
                if self.escape.len() == 2 && matches!(c, b'[' | b'O') {
                    continue;
                }
                if (0x20..=0x3f).contains(&c) {
                    continue;
                }
                let seq = std::mem::take(&mut self.escape);
                if self.editing {
                    continue;
                }
                match seq.as_slice() {
                    b"\x1b[A" => b'k',
                    b"\x1b[B" => b'j',
                    b"\x1b[5~" => b'u',
                    b"\x1b[6~" => b'd',
                    b"\x1b[H" | b"\x1bOH" => b'g',
                    b"\x1b[F" | b"\x1bOF" => b'G',
                    _ => continue,
                }
            } else {
                c
            };
            if self.editing {
                match key {
                    10 | 13 => self.editing = false,
                    8 | 127 => {
                        self.query.pop();
                        while std::str::from_utf8(&self.query).is_err() {
                            self.query.pop();
                        }
                    }
                    32..=255 if self.query.len() < 160 => self.query.push(key),
                    _ => {}
                }
                self.selected = 0;
                self.filter();
                continue;
            }
            let cursor = if self.details.is_some() {
                &mut self.scroll
            } else {
                &mut self.selected
            };
            match key {
                b'q' | b'Q' => return true,
                b'j' => *cursor = cursor.saturating_add(1),
                b'k' => *cursor = cursor.saturating_sub(1),
                b'd' => *cursor = cursor.saturating_add(self.room),
                b'u' => *cursor = cursor.saturating_sub(self.room),
                b'g' => *cursor = 0,
                b'G' => *cursor = usize::MAX,
                b'h' | 9 => {
                    self.history = !self.history;
                    self.details = None;
                    self.selected = 0;
                    self.refresh = true;
                    self.visible.clear();
                }
                b'/' | b'c' => {
                    self.query.clear();
                    if key == b'c' && !self.project.is_empty() {
                        self.project.clear();
                        self.refresh = true;
                    }
                    self.editing = key == b'/';
                    self.details = None;
                    self.filter();
                    self.selected = 0;
                }
                10 | 13 if self.row().is_some() => {
                    self.details = self.details.is_none().then(Roster::default);
                    self.refresh |= self.details.is_some();
                    self.max_scroll = usize::MAX;
                    self.scroll = 0;
                }
                _ => {}
            }
            self.selected = self.selected.min(self.visible.len().saturating_sub(1));
            self.scroll = self.scroll.min(self.max_scroll);
        }
        false
    }

    fn draw(&mut self, w: usize, h: usize) -> Vec<Line> {
        if w < 38 || h < 10 {
            return vec![Line::new(BOLD, "Parley · min. 38 × 10")];
        }
        let mut top = Line::new(SELECT, " PARLEY ");
        top.put(
            BOLD,
            if self.history {
                " Historia"
            } else {
                " Aktywne i kolejka"
            },
        );
        if self.page.incomplete || self.details.as_ref().is_some_and(|r| r.partial) {
            top.put(WARN, " · niepełne");
        }
        let mut rows = vec![top];
        let query = String::from_utf8_lossy(&self.query);
        rows.push(
            if let Some(r) = self.row().filter(|_| self.details.is_some()) {
                Line::new(BOLD, format!(" #{} · {}", r.id, name(r)))
            } else if self.editing {
                Line::new(ACCENT, format!(" /{query}▏"))
            } else if !self.project.is_empty() {
                Line::new(
                    BOLD,
                    format!(" Projekt · {}  /{query}  c wyczyść", self.project),
                )
            } else if !query.is_empty() {
                Line::new(BOLD, format!(" Filtr · {query}   c wyczyść"))
            } else {
                Line::new(DIM, " / filtr projektu, ID lub stanu")
            },
        );
        let mut body = vec![];
        let pos = if self.visible.is_empty() {
            0
        } else {
            self.selected + 1
        };
        let mut tag = format!("{pos}/{}", self.visible.len());
        let mut title = "Sesje";
        self.room = h - 5;
        if let (Some(roster), Some(r)) = (&self.details, self.row()) {
            title = match roster.source {
                Source::Missing => "Agenci",
                Source::Live => "Agenci · na żywo",
                Source::Team | Source::Journal if w < 54 => "Agenci · zapis",
                Source::Team => "Agenci · ostatni zapis zespołu",
                Source::Journal => "Agenci · ostatni zapis z dziennika",
            };
            let lines = details(r, roster, w - 4);
            self.max_scroll = lines.len().saturating_sub(self.room);
            self.scroll = self.scroll.min(self.max_scroll);
            tag = format!(
                "{}–{}/{}",
                self.scroll + 1,
                (self.scroll + self.room).min(lines.len()),
                lines.len()
            );
            body.extend(lines.into_iter().skip(self.scroll).take(self.room));
        } else {
            let narrow = w < 84;
            if narrow {
                self.room /= 2;
            }
            self.offset = self
                .offset
                .min(self.selected)
                .min(self.visible.len().saturating_sub(self.room))
                .max((self.selected + 1).saturating_sub(self.room));
            for (i, &n) in self
                .visible
                .iter()
                .enumerate()
                .skip(self.offset)
                .take(self.room)
            {
                let r = &self.page.rows[n];
                let mark = if r.live {
                    "●"
                } else if r.active() {
                    "◷"
                } else {
                    "·"
                };
                let style = if i == self.selected { SELECT } else { NORMAL };
                if narrow {
                    body.push(Line::new(
                        style,
                        format!("{mark} {}  {}", fit(&r.id, 13), r.summary()),
                    ));
                    body.push(Line::new(
                        DIM,
                        format!("  {}  {}", fit(&name(r), w - 27), date(r.updated)),
                    ));
                } else {
                    body.push(Line::new(
                        style,
                        format!(
                            "{mark} {} {} {} {}  {}",
                            fit(&name(r), w - 71),
                            fit(&r.id, 13),
                            fit(r.summary(), 21),
                            date(r.updated),
                            r.host
                        ),
                    ));
                }
            }
            if self.visible.is_empty() {
                body.push(Line::new(DIM, "Brak pasujących sesji"));
            }
        }
        rows.extend(panel(w, h - 3, title, (ACCENT, &tag), body));
        rows.push(Line::new(
            DIM,
            if self.editing {
                " ↵ zatwierdź  Esc wyczyść"
            } else if self.details.is_some() {
                " ↑↓ przewiń  ↵/Esc wróć  q wyjście"
            } else if self.history {
                " h aktywne  ↵ agenci  q wyjście  ↑↓ wybór  PgUp/PgDn strona"
            } else {
                " h historia  ↵ agenci  q wyjście  ↑↓ wybór  PgUp/PgDn strona"
            },
        ));
        rows
    }
}

pub(in crate::team::monitor) fn run(once: bool, history: bool, project: String) -> Result<()> {
    let mut catalog = Catalog::default();
    if once || !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        if let Err(e) = print(catalog.read(history, &project), history)
            && e.kind() != io::ErrorKind::BrokenPipe
        {
            return Err(e.into());
        }
        return Ok(());
    }
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"".as_ptr());
    }
    let _guard = Terminal::start()?;
    let color = std::env::var_os("NO_COLOR").is_none();
    let mut screen = Screen::default();
    let mut view = ViewState {
        history,
        project,
        refresh: true,
        ..Default::default()
    };
    let mut last = Instant::now();
    while !STOP.load(Ordering::Relaxed) {
        if view.refresh || last.elapsed() >= Duration::from_secs(2) {
            if view.sync(catalog.read(view.history, &view.project)) {
                view.details = view.row().map(|r| catalog.roster(r, view.history));
            }
            view.refresh = false;
            last = Instant::now();
        }
        let (w, h) = dimensions();
        screen.paint(view.draw(w, h), (w, h), color)?;
        let mut buf = [0; 128];
        if let Some(n) = input(&mut buf)? {
            if n == 0 || view.keys(&buf[..n]) {
                break;
            }
        } else if !view.escape.is_empty() {
            view.cancel();
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modified_arrows_and_escape_do_not_steal_filter_input() {
        let mut v = ViewState::default();
        v.keys(b"/test\x1b[1;5A");
        assert_eq!(v.query, b"test");
        assert!(v.keys(b"\x1bq"));
        assert!(!v.editing);
    }

    #[test]
    fn scroll_filter_and_selection_survive_refresh() {
        let page = || Page {
            rows: (0..155)
                .map(|i| {
                    let mut r = Row::default();
                    r.project = if i == 153 {
                        "żółć".into()
                    } else {
                        "demo".into()
                    };
                    r.id = format!("abc{i:03}");
                    r.host = "service";
                    r
                })
                .collect(),
            incomplete: false,
        };
        let mut v = ViewState::default();
        v.sync(page());
        for width in [38, 57, 80, 84, 132, 200] {
            v.keys(b"G");
            let lines = v.draw(width, 10);
            assert_eq!(lines.len(), 10);
            assert!(lines.iter().any(|l| l.plain().contains("abc154")));
            if width >= 84 {
                assert!(lines.iter().any(|l| l.plain().contains("service")));
            }
            v.keys(b"g");
        }
        v.keys(b"\x1b[");
        v.keys(b"6~");
        assert!(v.selected > 0);
        let id = v.row().unwrap().id.clone();
        let mut changed = page();
        changed.rows.remove(0);
        v.sync(changed);
        assert_eq!(v.row().unwrap().id, id);
        v.keys("/żółćq\x7f\r".as_bytes());
        assert_eq!(v.row().unwrap().id, "abc153");
        v.keys(b"\r");
        assert!(v.details.is_some());
        v.sync(Page {
            rows: vec![],
            incomplete: true,
        });
        assert!(v.details.is_none());
        assert_eq!(v.draw(38, 10).len(), 10);
    }
    #[test]
    fn details_fit_small_terminals_and_keep_scroll_until_selection_changes() {
        let page = |key: &str| {
            let mut r = Row::default();
            r.key = key.into();
            r.id = "same".into();
            Page {
                rows: vec![r],
                incomplete: false,
            }
        };
        let mut v = ViewState::default();
        v.sync(page("one"));
        v.keys(b"\r");
        for (source, msg) in [
            (Source::Missing, "Brak danych o agentach"),
            (Source::Live, "Brak podagentów w tej sesji"),
            (Source::Team, "Brak podagentów w zapisie"),
        ] {
            v.details.as_mut().unwrap().source = source;
            assert!(v.draw(38, 10)[3].plain().contains(msg));
        }
        let roster = v.details.as_mut().unwrap();
        roster.source = Source::Live;
        for i in 1..=16 {
            roster.agents.push(crate::team::monitor::global::Agent {
                name: format!("Agent{i}"),
                cli: "pi".into(),
                model: "meta/test".into(),
                role: "Jakość".into(),
                state: "w toku",
                action: "odczyt pliku",
            });
        }
        for width in [38, 57, 80, 132] {
            v.keys(b"g");
            let lines = v.draw(width, 10);
            assert_eq!(lines.len(), 10);
            assert!(lines.iter().all(|l| l.cells <= width));
            let top = lines.iter().map(Line::plain).collect::<String>();
            for word in [
                "Agent1",
                "na żywo",
                "pi",
                "meta/test",
                "Jakość",
                "w toku",
                "odczyt pliku",
            ] {
                assert!(top.contains(word), "{top}");
            }
            v.keys(b"\x1b[6~");
            let next = v.draw(width, 10)[3].plain();
            assert!(v.scroll > 0);
            v.sync(page("one"));
            assert_eq!(v.draw(width, 10)[3].plain(), next);
            v.keys(b"Gk");
            assert_eq!(v.scroll, v.max_scroll - 1);
        }
        v.sync(page("two"));
        assert!(v.details.is_none());
        v.keys(b"/Agent1\r\r");
        assert!(v.visible.is_empty() && v.details.is_none());
    }
}
