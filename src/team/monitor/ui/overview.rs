use super::super::global::{Agent, Catalog, Content, Origin, Page, Roster, Row, Source};
use super::super::trace::clean;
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
    if r.project.is_empty() {
        r.key.clone()
    } else {
        r.project.clone()
    }
}

fn metadata(r: &Row) -> Vec<String> {
    let mut lines = vec![
        format!("ID       {}", r.id),
        format!("Projekt  {}", name(r)),
        format!("Klucz    {}", r.key),
        format!("Źródło   {}", r.source),
        format!("CLI      {}", r.host),
        format!("Wersja   {}", r.parley_version.as_deref().unwrap_or("?")),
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
    lines
}

fn number<T: std::fmt::Display>(n: Option<T>) -> String {
    n.map(|n| n.to_string()).unwrap_or_else(|| "—".into())
}

fn model_label(a: &Agent) -> String {
    if a.effort.is_empty() {
        clean(&a.model)
    } else {
        format!("{} · {}", clean(&a.model), clean(&a.effort))
    }
}

fn warning(agent: &Agent) -> String {
    let text = super::super::warning(agent.repeats(), agent.silent_ms);
    if text.is_empty() { text } else { text + " · " }
}

fn details(r: &Row, roster: &Roster, width: usize, selected: usize) -> (Vec<Line>, Vec<usize>) {
    let mut rows = Vec::new();
    let mut positions = Vec::new();
    if roster
        .agents
        .iter()
        .all(|a| a.origin == Origin::Coordinator)
    {
        rows.push(Line::new(
            DIM,
            match roster.source {
                Source::Live if !roster.partial => "Brak podagentów w tej sesji",
                Source::Team if !roster.partial => "Brak podagentów w zapisie",
                _ => "Brak danych o agentach",
            },
        ));
    }
    for (i, a) in roster.agents.iter().enumerate() {
        positions.push(rows.len());
        let mark = if i == selected { "▸" } else { " " };
        let branch = if a.depth > 0 {
            "  ".repeat(a.depth.min(4) - 1) + "└ "
        } else {
            String::new()
        };
        let m = &a.metrics;
        let alert = warning(a);

        let id = format!(
            "{mark} {branch}{} · {} / {} · {}",
            clean(&a.name),
            clean(&a.cli),
            model_label(a),
            clean(&a.role)
        );
        let style = if i == selected { SELECT } else { BOLD };
        if len(&id) > width {
            for line in line::wrap(&id, width, 2) {
                rows.push(Line::new(style, line));
            }
        } else {
            rows.push(Line::new(style, id));
        }
        let summary = if a.origin == Origin::Coordinator {
            format!("  {} · {}", r.status(), a.action)
        } else if m.total.is_none() && m.tools.is_none() && alert.is_empty() {
            format!("  {} · {}", a.state, a.action)
        } else {
            format!(
                "  {alert}{} · {} tok. · Δ60s {} · {} narz. · {}",
                a.state,
                tokens(m.total),
                number(m.delta(now())),
                number(m.tools),
                a.action
            )
        };
        let style = match a.cause {
            _ if !alert.is_empty() => WARN,
            Some(_) => ERROR,
            None => NORMAL,
        };
        if len(&summary) > width {
            for line in line::wrap(&summary, width - 2, 3) {
                rows.push(Line::new(style, format!("  {line}")));
            }
        } else {
            rows.push(Line::new(style, summary));
        }
    }
    rows.push(Line::new(ACCENT, "Metadane sesji"));
    for line in metadata(r) {
        if len(&line) <= width {
            rows.push(Line::new(NORMAL, line));
            continue;
        }
        for s in line::wrap(&line, width, usize::MAX) {
            rows.push(Line::new(NORMAL, s));
        }
    }
    (rows, positions)
}

fn usage(u: Option<Usage>) -> String {
    u.map(|u| {
        format!(
            "{} · input {} · output {} · cache {}",
            u.total, u.input, u.output, u.cached
        )
    })
    .unwrap_or_else(|| "—".into())
}

fn drill(r: &Row, a: &Agent, detail: &Content, w: usize, limits: &[Provider]) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut add = |style, text: String| {
        for line in text.lines() {
            let mut part = String::new();
            let mut used = 0;
            for c in line.chars() {
                if used + width(c) > w {
                    lines.push(Line::new(style, std::mem::take(&mut part)));
                    used = 0;
                }
                part.push(c);
                used += width(c);
            }
            lines.push(Line::new(style, part));
        }
    };
    let m = &a.metrics;
    let sec = now();
    let live_ms = if m.running {
        m.start
            .and_then(|t| sec.checked_sub(t))
            .map(|d| d.saturating_mul(1000))
    } else {
        None
    };
    let duration = live_ms.or(m.duration_ms);
    let work = m
        .work_ms
        .map(|n| n.saturating_add(live_ms.unwrap_or_default()));
    let age = m
        .last
        .filter(|&t| t != 0)
        .and_then(|t| sec.checked_sub(t))
        .map(clock);
    let state = if a.origin == Origin::Coordinator {
        r.status()
    } else {
        a.state
    };
    let alert = warning(a);
    add(
        if alert.is_empty() { BOLD } else { WARN },
        format!(
            "{alert}{state} · {} / {} · narzędzia {} · exit {}",
            clean(&a.cli),
            model_label(a),
            number(m.tools),
            number(m.exit)
        ),
    );
    if let Some(cause) = a.cause {
        add(ERROR, format!("Przyczyna · {cause}"));
    }
    if !detail.error.is_empty() {
        add(ERROR, format!("Błąd · {}", detail.error));
    }
    add(
        NORMAL,
        format!(
            "Praca {} · tura {} · od aktywności {}",
            number(work.map(|n| clock(n / 1000))),
            number(duration.map(|n| if n >= 1000 {
                clock(n / 1000)
            } else {
                format!("{n} ms")
            })),
            number(age)
        ),
    );
    add(
        ACCENT,
        format!(
            "Łącznie {} · Δ 60 s {}",
            usage(m.total),
            number(m.delta(sec))
        ),
    );
    add(NORMAL, format!("Tura {}", usage(m.turn)));
    if let Some(p) = limits.iter().find(|p| p.backend == a.cli) {
        for (style, text) in limits::provider(p, super::super::now_ms(), w) {
            add(style, text);
        }
    }
    let field = |s: &String| {
        if s.is_empty() {
            "—".to_string()
        } else {
            s.clone()
        }
    };
    add(BOLD, format!("Zadanie · {}", field(&detail.task)));
    add(NORMAL, format!("Odpowiedź · {}", field(&detail.answer)));
    for s in &detail.limits {
        add(DIM, (*s).into());
    }
    add(ACCENT, "Operacje i zdarzenia · najnowsze na górze".into());
    if detail.notes.is_empty() {
        add(DIM, "Brak zarejestrowanych operacji".into());
    }
    for (ms, note) in detail.notes.iter().rev() {
        add(NORMAL, format!("{}  {note}", date(*ms)));
    }
    lines
}

fn print(catalog: &mut Catalog, page: Page, history: bool, limits: &[Provider]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "PARLEY · {} · {}",
        if history { "historia" } else { "aktywne" },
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
        for line in catalog.summary(&r, history) {
            writeln!(out, "  {line}")?;
        }
    }
    for line in limits::snapshot(limits, super::super::now_ms()) {
        writeln!(out, "{line}")?;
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
    inner_max: usize,
    positions: Vec<usize>,
    offset: usize,
    project: String,
    room: usize,
    history: bool,
    details: Option<Roster>,
    agent: usize,
    content: Option<Content>,
    inner_scroll: usize,
    focus: bool,
    editing: bool,
    query: Vec<u8>,
    reader: keys::Reader,
    refresh: bool,
    limits: Vec<Provider>,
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
            self.close_session();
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
            })
            .map(|(i, _)| i)
            .collect();
        self.selected = self.selected.min(self.visible.len().saturating_sub(1));
    }

    fn close_session(&mut self) {
        self.details = None;
        self.content = None;
        self.agent = 0;
        self.focus = false;
        self.positions.clear();
        self.scroll = 0;
    }

    fn reload(&mut self, catalog: &mut Catalog) {
        let Some(row) = self.row() else { return };
        let roster = catalog.roster(row, self.history);
        let pos = self.show(roster);
        if self.content.is_some() {
            self.content = self
                .row()
                .zip(self.details.as_ref())
                .and_then(|(r, d)| pos.map(|i| r.content(&d.agents[i])));
        }
    }

    fn show(&mut self, roster: Roster) -> Option<usize> {
        let previous = self.details.as_ref().and_then(|r| r.agents.get(self.agent));
        let pos = previous.and_then(|old| {
            roster.agents.iter().position(|a| {
                a.name == old.name
                    && a.cli == old.cli
                    && (a.origin == old.origin
                        || matches!(
                            (&a.origin, &old.origin),
                            (Origin::Saved(..), Origin::Saved(..))
                        ))
            })
        });
        let next = pos.unwrap_or_default();
        self.focus |= next != self.agent;
        self.agent = next;
        self.details = Some(roster);
        pos
    }

    fn cancel(&mut self) {
        if self.content.take().is_some() {
            self.focus = true;
            return;
        }
        self.close_session();
        if self.editing {
            self.editing = false;
            self.query.clear();
            self.filter();
        }
    }

    fn keys(&mut self, bytes: &[u8]) -> bool {
        for key in self.reader.read(bytes) {
            let key = match key {
                Key::Byte(3 | 4) => return true,
                Key::Byte(27) => {
                    self.cancel();
                    continue;
                }
                Key::Nav(_) if self.editing => continue,
                Key::Byte(c) | Key::Nav(c) => c,
            };
            if self.editing {
                match key {
                    10 | 13 => self.editing = false,
                    _ => keys::edit(&mut self.query, key),
                }
                self.selected = 0;
                self.filter();
                continue;
            }
            if self.content.is_none()
                && let Some(r) = &self.details
            {
                let last = r.agents.len().saturating_sub(1);
                match key {
                    b'j' if self.agent < last => {
                        self.agent += 1;
                        self.focus = true;
                        continue;
                    }
                    b'k' if self
                        .positions
                        .get(self.agent)
                        .is_some_and(|&p| self.scroll > p) =>
                    {
                        self.scroll -= 1;
                        continue;
                    }
                    b'k' if self.agent > 0 => {
                        self.agent -= 1;
                        self.focus = true;
                        continue;
                    }
                    b'g' => {
                        self.agent = 0;
                        self.focus = true;
                    }
                    b'G' => {
                        self.agent = last;
                        self.focus = false;
                    }
                    b'd' | b'u' => {
                        self.scroll = if key == b'd' {
                            self.scroll.saturating_add(self.room).min(self.max_scroll)
                        } else {
                            self.scroll.saturating_sub(self.room)
                        };
                        self.agent = self
                            .positions
                            .partition_point(|&p| p < self.scroll)
                            .min(last);
                        self.focus = false;
                        continue;
                    }
                    10 | 13
                        if !self.focus
                            && self.positions.get(self.agent).is_some_and(|&p| {
                                p < self.scroll || p >= self.scroll + self.room
                            }) =>
                    {
                        self.focus = true;
                        continue;
                    }
                    _ => (),
                }
            }
            let cursor = if self.content.is_some() {
                &mut self.inner_scroll
            } else if self.details.is_some() {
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
                    self.close_session();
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
                    self.close_session();
                    self.filter();
                    self.selected = 0;
                }
                b'r' => self.refresh = true,
                10 | 13 if self.details.is_some() => {
                    if self.content.is_none()
                        && self
                            .details
                            .as_ref()
                            .is_some_and(|r| r.agents.get(self.agent).is_some())
                    {
                        self.content = Some(Content::default());
                        self.refresh = true;
                        self.inner_scroll = 0;
                        self.inner_max = usize::MAX;
                    }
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
            if self.content.is_none() {
                self.scroll = self.scroll.min(self.max_scroll);
            } else {
                self.inner_scroll = self.inner_scroll.min(self.inner_max);
            }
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
                " Aktywne"
            },
        );
        if self.page.incomplete || self.details.as_ref().is_some_and(|r| r.partial) {
            top.put(WARN, " · niepełne");
        }
        let monitor_ver = env!("CARGO_PKG_VERSION");
        let tall = h >= limits::TALL && !self.limits.is_empty();
        if tall || self.limits.is_empty() || w >= 64 {
            let tag = format!(" · {monitor_ver}");
            if top.cells + len(&tag) + 2 <= w {
                top.put(DIM, tag);
            }
        }
        let ms = super::super::now_ms();
        if !tall {
            let line = limits::compact(&self.limits, ms, w.saturating_sub(top.cells + 3));
            top.pad(w - 1 - line.cells);
            top.append(line);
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
        if tall {
            let mut row = Line::new(NORMAL, " ");
            row.append(limits::compact(&self.limits, ms, w - 2));
            rows.push(row);
        }
        let mut body = vec![];
        let pos = if self.visible.is_empty() {
            0
        } else {
            self.selected + 1
        };
        let mut tag = format!("{pos}/{}", self.visible.len());
        let mut title = "Sesje";
        self.room = h - 5 - usize::from(tall);
        let anchor = self.positions.get(self.agent).copied();

        if let (Some(roster), Some(r)) = (&self.details, self.row()) {
            title = match roster.source {
                Source::Missing => "Agenci",
                Source::Live => "Agenci · na żywo",
                Source::Team | Source::Journal if w < 54 => "Agenci · zapis",
                Source::Team => "Agenci · ostatni zapis zespołu",
                Source::Journal => "Agenci · ostatni zapis z dziennika",
            };
            let (lines, positions) =
                if let (Some(detail), Some(a)) = (&self.content, roster.agents.get(self.agent)) {
                    title = if matches!(a.origin, Origin::Board(..))
                        || (r.live && a.origin == Origin::Coordinator)
                    {
                        "Szczegóły · na żywo"
                    } else {
                        "Szczegóły · zapis"
                    };
                    rows[1] = Line::new(
                        BOLD,
                        format!(" {} · #{} · {}", clean(&a.name), r.id, name(r)),
                    );
                    (drill(r, a, detail, w - 4, &self.limits), vec![])
                } else {
                    details(r, roster, w - 4, self.agent)
                };
            let max = lines.len().saturating_sub(self.room);
            let scroll = if self.content.is_some() {
                self.inner_max = max;
                &mut self.inner_scroll
            } else {
                self.max_scroll = max;
                self.positions = positions;
                if let (Some(old), Some(new)) = (anchor, self.positions.get(self.agent)) {
                    if self.scroll > 0 {
                        self.scroll = self.scroll.saturating_add(*new).saturating_sub(old);
                    } else {
                        // At the top new rows stay visible, if the selection fits too.
                        self.focus = true;
                    }
                }
                &mut self.scroll
            };
            if self.focus
                && self.content.is_none()
                && let Some(pos) = self.positions.get(self.agent)
            {
                let end = self
                    .positions
                    .get(self.agent + 1)
                    .copied()
                    .unwrap_or(pos + 2);
                *scroll = (*scroll).max(end.saturating_sub(self.room)).min(*pos);
            }
            self.focus = false;
            *scroll = (*scroll).min(max);
            tag = format!(
                "{}–{}/{}",
                *scroll + 1,
                (*scroll + self.room).min(lines.len()),
                lines.len()
            );
            body.extend(lines.into_iter().skip(*scroll).take(self.room));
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
                let mark = if r.live { "●" } else { "·" };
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
                } else if w >= 100 {
                    let ver = r.parley_version.as_deref().unwrap_or("?");
                    let mut row = Line::new(
                        style,
                        format!(
                            "{mark} {} {} {} {}  {}  ",
                            fit(&name(r), w - 81),
                            fit(&r.id, 13),
                            fit(r.summary(), 21),
                            date(r.updated),
                            fit(r.host, 6),
                        ),
                    );
                    let mismatch = r.live
                        && r.parley_version
                            .as_deref()
                            .is_some_and(|v| v != monitor_ver);
                    let ver_style = if mismatch {
                        WARN
                    } else if i == self.selected {
                        SELECT
                    } else {
                        DIM
                    };
                    row.put(ver_style, fit(ver, 8));
                    body.push(row);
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
        rows.extend(panel(
            w,
            h - 3 - usize::from(tall),
            title,
            (ACCENT, &tag),
            body,
        ));
        rows.push(Line::new(
            DIM,
            if self.editing {
                " ↵ zatwierdź  Esc wyczyść"
            } else if self.content.is_some() {
                " ↑↓ przewiń  Esc wróć  r odśwież  q wyjście"
            } else if self.details.is_some() {
                " ↑↓ wybór  ↵ szczegóły  Esc wróć  r odśwież  q wyjście"
            } else if self.history {
                " h aktywne  ↵ agenci  q wyjście  ↑↓ wybór  PgUp/PgDn strona"
            } else {
                " h historia  ↵ agenci  q wyjście  ↑↓ wybór  PgUp/PgDn strona"
            },
        ));
        for row in &mut rows {
            if row.cells > w {
                row.resize(w);
            }
        }
        rows
    }
}

pub(in crate::team::monitor) fn run(once: bool, history: bool, project: String) -> Result<()> {
    let mut catalog = Catalog::default();
    if once || !owner_terminal() {
        let mut page = catalog.read(history, &project);
        page.rows.retain(Row::listed);
        if let Err(e) = print(&mut catalog, page, history, &quota::cached())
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
                view.reload(&mut catalog);
            }
            view.limits = quota::cached();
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
        } else if view.reader.timeout() {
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
        v.keys("ż".repeat(100).as_bytes());
        assert_eq!(v.query, format!("test{}", "ż".repeat(78)).as_bytes());
        v.keys("aż".as_bytes());
        assert_eq!(v.query.len(), 160);
        assert!(v.keys(b"\x1bq"));
        assert!(!v.editing);
    }

    #[test]
    fn limits_fit_the_global_view_and_details_show_only_the_agents_provider() {
        let mut v = ViewState {
            limits: limits::sample(super::super::super::now_ms()),
            ..Default::default()
        };
        for (w, h, expected) in [
            (132, 28, "agy sprzed 05h00"),
            (80, 12, "codex 3% mało"),
            (38, 28, "codex 3% mało"),
            (38, 10, ""),
        ] {
            let rows = v.draw(w, h);
            assert_eq!(rows.len(), h);
            assert!(rows.iter().all(|r| r.cells <= w), "{w}x{h}");
            let text = rows.iter().map(Line::plain).collect::<Vec<_>>().join("\n");
            assert!(text.contains(expected), "{w}x{h}: {text}");
        }
        let agent = Agent {
            cli: "codex".into(),
            ..Default::default()
        };
        let text = drill(&Row::default(), &agent, &Content::default(), 60, &v.limits)
            .iter()
            .map(Line::plain)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Limit codex") && text.contains("zostało 3% mało"));
        assert!(!text.contains("Limit claude"), "{text}");
    }

    #[test]
    fn agents_added_above_the_selection_are_visible_from_the_top() {
        let roster = |saved: usize| {
            let mut r = Roster::default();
            for i in 0..saved {
                r.agents.push(Agent {
                    name: format!("Old{i}"),
                    ..Default::default()
                });
            }
            r.agents.push(Agent {
                name: "Koordynator".into(),
                origin: Origin::Coordinator,
                ..Default::default()
            });
            r
        };
        let mut v = ViewState::default();
        v.sync(Page {
            rows: vec![Row::default()],
            incomplete: false,
        });
        v.keys(b"\r");
        for (saved, first) in [(0, true), (1, true), (9, false)] {
            v.show(roster(saved));
            let lines = v.draw(80, 12);
            let text = lines.iter().map(Line::plain).collect::<Vec<_>>().join("\n");
            assert_eq!(
                v.details
                    .as_ref()
                    .unwrap()
                    .agents
                    .get(v.agent)
                    .unwrap()
                    .name,
                "Koordynator"
            );
            assert!(text.contains("▸ Koordynator"), "{text}");
            assert_eq!(v.scroll == 0, first, "{text}");
            assert_eq!(text.contains("Old0"), saved == 1, "{text}");
        }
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
                    r.host = "codex";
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
                assert!(lines.iter().any(|l| l.plain().contains("codex")));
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
                ..Default::default()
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
            assert!(v.positions[v.agent] >= v.scroll && v.positions[v.agent] < v.scroll + v.room);
            v.keys(b"Gk");
            assert_eq!(v.scroll, v.max_scroll - 1);
            v.keys(b"gj\r");
            assert!(v.content.is_some());
            v.content
                .as_mut()
                .unwrap()
                .notes
                .push((0, "żółć".repeat(220)));
            let deep = v.draw(width, 10);
            assert!(deep.iter().all(|l| l.cells <= width));
            v.keys(b"Gk");
            assert_eq!(v.inner_scroll, v.inner_max - 1);
            v.keys(b"\x1bG");
            assert!(v.content.is_none() && v.scroll == v.max_scroll);
        }
        v.sync(page("two"));
        assert!(v.details.is_none());
        v.keys(b"/Agent1\r\r");
        assert!(v.visible.is_empty() && v.details.is_none());
    }

    #[test]
    fn overview_shows_monitor_version_once_and_session_version_when_wide() {
        let current = env!("CARGO_PKG_VERSION");
        let make = |id: &str, ver: Option<&str>| {
            let mut r = Row::default();
            r.project = "parley".into();
            r.id = id.into();
            r.host = "claude";
            r.live = true;
            r.parley_version = ver.map(str::to_owned);
            r
        };
        let mut v = ViewState::default();
        v.sync(Page {
            rows: vec![
                make("same01", Some(current)),
                make("old002", Some("0.0.1")),
                make("unk003", None),
            ],
            incomplete: false,
        });

        let wide = v.draw(110, 12);
        assert!(wide[0].plain().contains(current), "{}", wide[0].plain());
        assert!(wide.iter().all(|l| l.cells <= 110));
        let plain: Vec<_> = wide.iter().map(Line::plain).collect();
        let old_idx = plain.iter().position(|r| r.contains("old002")).unwrap();
        assert!(plain[old_idx].contains("0.0.1"), "{}", plain[old_idx]);
        assert!(
            wide[old_idx].render(true).contains("\x1b[0;33m0.0.1"),
            "{}",
            wide[old_idx].render(true)
        );
        let unk_idx = plain.iter().position(|r| r.contains("unk003")).unwrap();
        assert!(plain[unk_idx].contains('?'), "{}", plain[unk_idx]);

        // Selecting the mismatching row must preserve its warning color.
        v.keys(b"j");
        let wide_selected = v.draw(110, 12);
        let sel_rendered = wide_selected[old_idx].render(true);
        assert!(
            sel_rendered.contains("\x1b[0;7m") && sel_rendered.contains("\x1b[0;33m0.0.1"),
            "{sel_rendered}"
        );

        let narrow = v.draw(80, 12);
        assert!(narrow[0].plain().contains(current), "{}", narrow[0].plain());
        assert!(narrow.iter().all(|l| l.cells <= 80));
        assert!(!narrow.iter().any(|l| l.plain().contains("0.0.1")));
    }
}
