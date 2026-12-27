//! Project-wide views. Slow views are cached independently of the live tree.
use super::groups::{self, Spot};
use super::ui::keys::{self, Key};
use super::ui::{BOLD, DIM, Lines, NORMAL, SELECT, fit, limits, step, tokens};
use super::{Snapshot, now, now_ms};
use crate::team::{memory, project, quota, stats};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Pages {
    pub(super) tab: u8,
    scroll: usize,
    room: usize,
    cache: Lines,
    refresh: u64,
    query: Vec<u8>,
    editing: bool,
    detail: Option<String>,
    selected: usize,
    ids: Vec<String>,
}

impl Pages {
    pub fn project(&self) -> bool {
        self.tab == 1
    }
    pub fn press(&mut self, key: Key) -> bool {
        match key {
            Key::Nav(_) if self.editing => true,
            Key::Byte(c) | Key::Nav(c) => self.key(c),
        }
    }

    fn key(&mut self, c: u8) -> bool {
        if self.editing {
            match c {
                13 | 10 => {
                    self.editing = false;
                    self.refresh = 0;
                    self.selected = 0;
                    self.scroll = 0
                }
                27 => {
                    self.editing = false;
                    self.query.clear();
                    self.refresh = 0
                }
                3 | 4 => return false,
                _ => keys::edit(&mut self.query, c),
            }
            return true;
        }
        match c {
            b'1'..=b'5' => {
                *self = Self {
                    tab: c - b'1',
                    ..Default::default()
                };
                true
            }
            b'/' if self.tab == 4 => {
                self.query.clear();
                self.detail = None;
                self.editing = true;
                true
            }
            13 | 10 if self.tab == 4 => {
                self.detail = if self.detail.is_some() {
                    None
                } else {
                    self.ids.get(self.selected).cloned()
                };
                self.scroll = 0;
                self.refresh = 0;
                true
            }
            b'j' | b'k' | b'd' | b'u' | b'g' | b'G' if self.tab >= 1 => {
                if self.tab == 4 && self.detail.is_none() {
                    // Each record takes three rows.
                    let last = self.ids.len().saturating_sub(1);
                    self.selected = step(c, self.selected, self.room / 3, last);
                } else {
                    let last = self.cache.len().saturating_sub(self.room);
                    self.scroll = step(c, self.scroll, self.room, last);
                }
                true
            }
            _ => false,
        }
    }

    fn history(&mut self, w: usize) -> anyhow::Result<Lines> {
        self.ids.clear();
        let mut lines = vec![];
        if let Some(id) = &self.detail {
            let turn = memory::lookup("read", id)?;
            lines.push((
                BOLD,
                format!(
                    " #{}   {} · {}",
                    id,
                    field(&turn, "backend"),
                    field(&turn, "agent")
                ),
            ));
            for (key, name) in [("question", "PYTANIE"), ("answer", "ODPOWIEDŹ")] {
                lines.push((DIM, format!(" ── {name}")));
                for line in field(&turn, key).lines() {
                    let mut part = String::new();
                    let mut used = 0;
                    for ch in line.chars() {
                        let size = super::ui::width(ch);
                        if used + size > w - 3 {
                            lines.push((NORMAL, format!("  {part}")));
                            part.clear();
                            used = 0
                        }
                        part.push(ch);
                        used += size;
                    }
                    lines.push((NORMAL, format!("  {part}")));
                }
            }
        } else {
            let q = String::from_utf8_lossy(&self.query);
            let records = memory::lookup(if q.is_empty() { "recent" } else { "search" }, &q)?;
            for v in records.as_array().unwrap() {
                self.ids.push(
                    v["id"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v["id"].to_string()),
                );
                lines.push((
                    BOLD,
                    format!(
                        " #{}   {} / {}   ·  {}",
                        self.ids.last().unwrap(),
                        field(v, "backend"),
                        field(v, "agent"),
                        field(v, "team")
                    ),
                ));
                lines.push((NORMAL, format!("   › {}", field(v, "question"))));
                lines.push((DIM, format!("   ‹ {}", field(v, "answer"))));
            }
            if lines.is_empty() {
                lines.push((DIM, " Brak wyników.".into()))
            }
        }
        Ok(lines)
    }

    fn project_rows(boards: &[Snapshot], w: usize, t: u64) -> Lines {
        let mut lines = vec![];
        for board in boards {
            // A schedule, a demo or a standalone server is not shared either.
            let private = if board.private == Some(true) {
                "  ·  prywatna"
            } else {
                ""
            };
            let inbox = if board.shared {
                project::inbox_count(&board.id).unwrap_or_default()
            } else {
                0
            };
            let mail = if inbox > 0 {
                format!("  ✉ {inbox}")
            } else {
                String::new()
            };
            lines.push((
                BOLD,
                format!(" #{}   {}{private}{mail}", board.id, board.root),
            ));
            let current = if board.shared {
                live(&board.id)
            } else {
                String::new()
            };
            if !current.is_empty() {
                lines.push((NORMAL, format!("  {current}")))
            }
            for spot in groups::spots(&board.groups, board.agents.len(), |_| true) {
                let j = match spot {
                    Spot::Agent(i) => &board.agents[i],
                    Spot::Group(g, _) => {
                        let counts = board.counts(g, false).text();
                        lines.push((BOLD, format!("  {} · {counts}", board.groups[g].name)));
                        continue;
                    }
                };
                let (mark, attr) = match j.field("status") {
                    _ if j.asks() => ("?", SELECT),
                    "running" => ("●", BOLD),
                    "failed" | "timeout" => ("!", BOLD),
                    "done" => ("✓", DIM),
                    _ => ("○", NORMAL),
                };
                lines.push((
                    attr,
                    format!(
                        "   {mark} {}  ·  {} / {}  ·  {}",
                        j.field("name"),
                        j.field("backend"),
                        j.model(),
                        j.effort()
                    ),
                ));
                let metrics = format!("{:>6} tok.  {:>5}", tokens(j.usage), j.work_time(t));
                lines.push((
                    NORMAL,
                    format!(
                        "     {} {metrics}",
                        fit(
                            j.activity.current(),
                            w.saturating_sub(6 + metrics.chars().count())
                        )
                    ),
                ));
            }
            lines.push((DIM, String::new()));
        }
        lines
    }

    fn timeline(boards: &[Snapshot]) -> Lines {
        let mut events = vec![];
        for board in boards {
            for j in &board.agents {
                for (ts, event) in j.activity.events.iter().rev() {
                    events.push((*ts, j.field("name"), event, &board.id))
                }
            }
        }
        events.sort_by_key(|r| std::cmp::Reverse(r.0));
        let t = now();
        events
            .iter()
            .map(|(ts, name, text, id)| {
                let team = if boards.len() > 1 {
                    format!(" {id} /")
                } else {
                    String::new()
                };
                (
                    NORMAL,
                    format!(
                        " {:4}s temu {team} {name}  ·  {text}",
                        t.saturating_sub(*ts)
                    ),
                )
            })
            .collect()
    }

    pub fn draw(&mut self, w: usize, h: usize, boards: &[Snapshot]) -> Lines {
        let mut lines = vec![];
        let t = now();
        if self.tab == 1 {
            if self.refresh <= t {
                self.cache = Self::project_rows(boards, w, t);
                self.refresh = t + 1;
            }
        } else if self.tab == 2 {
            self.cache = Self::timeline(boards);
        } else if self.refresh <= t && !self.editing {
            let rows = if self.tab == 3 {
                stats::lines(w).map(|rows| {
                    rows.into_iter()
                        .map(|s| (if s.starts_with("   ") { NORMAL } else { BOLD }, s))
                        .collect()
                })
            } else {
                self.history(w)
            };
            self.cache = rows.unwrap_or_else(|e| vec![(DIM, format!(" {e}"))]);
            if self.tab == 3 {
                let mut top = limits::rows(&quota::cached(), now_ms(), w);
                top.push((NORMAL, String::new()));
                top.append(&mut self.cache);
                self.cache = top;
            }
            self.refresh = t + 3;
        }
        let sub = match self.tab {
            1 => format!("Sesje projektu · {}", boards.len()),
            2 => "Ostatnie operacje".into(),
            3 => "Limity i zużycie według modelu".into(),
            _ => format!(
                " / {}{}",
                String::from_utf8_lossy(&self.query),
                if self.editing {
                    "▏"
                } else {
                    "  ·  historia projektu"
                }
            ),
        };
        lines.push((DIM, sub));
        if self.cache.is_empty() {
            lines.push((DIM, " Brak zdarzeń.".into()))
        }
        let room = h - 2;
        self.room = room;
        let select = self.tab == 4 && self.detail.is_none() && !self.ids.is_empty();
        if select {
            self.selected = self.selected.min(self.ids.len() - 1);
            let pos = self.selected * 3;
            self.scroll = self.scroll.min(pos).max((pos + 3).saturating_sub(room))
        }
        self.scroll = self.scroll.min(self.cache.len().saturating_sub(room));
        for (i, (attr, s)) in self.cache.iter().enumerate().skip(self.scroll).take(room) {
            lines.push((
                if select && i == self.selected * 3 {
                    SELECT
                } else {
                    *attr
                },
                s.clone(),
            ))
        }
        lines.resize(h - 1, (NORMAL, String::new()));
        let tip = if self.editing {
            " ↵ szukaj   Esc anuluj"
        } else if self.tab == 4 {
            " ↑↓  / szukaj  ↵ otwórz/wróć  q wyjście"
        } else {
            " ↑↓ przewiń   1 zespół   q wyjście"
        };
        lines.push((NORMAL, tip.into()));
        lines
    }
}
fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("—")
}

pub(super) fn live(id: &str) -> String {
    if !super::super::session::valid_id(id) {
        return String::new();
    }
    let Some(v) = super::existing_project_dir("projects")
        .and_then(|d| super::open_snapshot(&d.join(format!("live-{id}.json"))).ok())
        .and_then(|file| serde_json::from_reader::<_, Value>(file).ok())
    else {
        return String::new();
    };
    if v["status"] != "working" {
        return String::new();
    }
    let what = v["tool"].as_str().unwrap_or("pracuje");
    format!(" · {what} {}", v["file"].as_str().unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::super::ui::keys::Reader;
    use super::*;

    #[test]
    fn special_keys_scroll_and_never_switch_tabs_or_edit_the_search() {
        let mut pages = Pages {
            tab: 2,
            room: 10,
            cache: vec![(NORMAL, String::new()); 35],
            ..Default::default()
        };
        let mut reader = Reader::default();
        for (parts, scroll) in [
            (["\x1b[6", "~"], 10),
            (["\x1b[", "3~"], 10),
            (["\x1b[2~", "\x1b[15~"], 10),
            (["\x1b[F", ""], 25),
            (["\x1b[", "5~"], 15),
            (["\x1b[", "A"], 14),
            (["\x1bO", "H"], 0),
        ] {
            for part in parts {
                for key in reader.read(part.as_bytes()) {
                    pages.press(key);
                }
                assert!(!reader.timeout());
            }
            assert_eq!((pages.tab, pages.scroll), (2, scroll), "{parts:?}");
        }
        for key in reader.read(b"5/ab\x1b[3~\x1b[5~\x1b[Ac") {
            assert!(pages.press(key));
        }
        assert!(pages.editing);
        assert_eq!((pages.tab, pages.query.as_slice()), (4, &b"abc"[..]));
        pages.press(Key::Byte(27));
        assert!(!pages.editing && pages.query.is_empty());
    }

    #[test]
    fn only_a_private_session_is_labelled_as_private() {
        for (private, expected) in [(Some(true), true), (Some(false), false), (None, false)] {
            let board = Snapshot {
                shared: false,
                private,
                id: "test".into(),
                usage: None,
                pid: 1,
                root: "Harmonogram".into(),
                start: 0,
                agents: vec![],
                groups: vec![],
            };
            let rows = Pages::project_rows(&[board], 80, 0);
            assert!(rows[0].1.contains("#test   Harmonogram"));
            assert_eq!(rows[0].1.contains("prywatna"), expected, "{private:?}");
        }
    }

    #[test]
    fn unicode_search_does_not_trigger_shortcuts() {
        let mut pages = Pages::default();
        for c in "5/żółć q123".bytes() {
            assert!(pages.key(c))
        }
        assert_eq!(pages.tab, 4);
        assert!(pages.editing);
        for _ in 0..6 {
            pages.key(127);
        }
        assert_eq!(pages.query, "żół".as_bytes());
        for c in format!("{}aż", "ż".repeat(100)).bytes() {
            pages.key(c);
        }
        assert_eq!(pages.query, format!("żół{}", "ż".repeat(77)).as_bytes());
        pages.key(13);
        assert!(!pages.editing);
        pages.key(b'2');
        assert!(pages.project());
        pages.key(b'1');
        assert!(!pages.project());
    }
}
