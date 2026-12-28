//! Saved sessions of a project: a plain list and a choice in the terminal.
use super::keys::{Key, Reader};
use super::line::{ACCENT, Line, len, panel};
use super::{BOLD, DIM, NORMAL, STOP, Screen, Terminal, dimensions, fit, input, step};
use anyhow::Result;
use std::io::IsTerminal;
use std::sync::atomic::Ordering;

pub(in crate::team) struct Row {
    pub time: String,
    pub topic: String,
    pub cli: String,
    pub id: String,
    pub agents: String,
    /// Another window holds this session.
    pub open: bool,
}

const TOPIC: usize = 60;
/// Less of a topic or of the names of agents says nothing.
const SHORT: usize = 10;
const OPEN: &str = "● otwarta teraz w innym oknie";

/// Widths of the columns: time, topic, CLI, ID and agents. Zero hides one. The
/// ID always stays whole, also in a terminal narrower than that.
fn widths(rows: &[Row], room: usize) -> [usize; 5] {
    let max = |f: fn(&Row) -> &str| rows.iter().map(|r| len(f(r))).max().unwrap_or(0);
    let (time, topic) = (max(|r| &r.time), max(|r| &r.topic).min(TOPIC));
    let (cli, id, agents) = (max(|r| &r.cli), max(|r| &r.id), max(|r| &r.agents));
    // The marker of an open session, then two cells between columns.
    let left = room.saturating_sub(2 + time + 2 + cli + 2 + id);
    if left >= topic + 2 {
        let names = agents.min((left - topic - 2).saturating_sub(2));
        let names = if names < agents.min(SHORT) { 0 } else { names };
        [time, topic, cli, id, names]
    } else if left >= SHORT + 2 {
        [time, left - 2, cli, id, 0]
    } else if room >= 2 + time + 2 + SHORT + 2 + id {
        [time, room - time - id - 6, 0, id, 0]
    } else if room >= 2 + time + 2 + id {
        [time, 0, 0, id, 0]
    } else {
        [0, 0, 0, id, 0]
    }
}

fn line(row: &Row, widths: [usize; 5], selected: bool) -> Line {
    let mut out = Line::new(ACCENT, if row.open { "● " } else { "  " });
    let topic = if selected { BOLD } else { NORMAL };
    let texts = [
        (NORMAL, &row.time),
        (topic, &row.topic),
        (DIM, &row.cli),
        (NORMAL, &row.id),
        (DIM, &row.agents),
    ];
    let mut gap = false;
    for ((style, text), width) in texts.into_iter().zip(widths) {
        if width > 0 {
            if std::mem::replace(&mut gap, true) {
                out.put(NORMAL, "  ");
            }
            out.put(style, fit(text, width));
        }
    }
    out
}

fn locale() {
    // wcwidth uses LC_CTYPE for non-ASCII characters.
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"".as_ptr());
    }
}

pub(in crate::team) fn print(rows: &[Row]) {
    locale();
    let (w, _) = dimensions();
    let terminal = std::io::stdout().is_terminal() && w > 0;
    let widths = widths(rows, if terminal { w } else { usize::MAX });
    for row in rows {
        println!("{}", line(row, widths, false).plain().trim_end());
    }
    if rows.iter().any(|r| r.open) {
        println!("\n{OPEN}");
    }
}

fn draw(rows: &[Row], pick: usize, note: Option<&str>, w: usize, h: usize) -> Vec<Line> {
    let number = rows.len().to_string().len();
    // Two borders with padding, the cursor and the number with its gap.
    let widths = widths(rows, w.saturating_sub(4 + 2 + number + 1));
    let framed = h >= 6 && w >= 4 + 2 + number + 1 + 2 + widths[3];
    let room = if framed { h - 3 } else { h.saturating_sub(1) }.max(1);
    let first = (pick + 1).saturating_sub(room);
    let body: Vec<_> = rows
        .iter()
        .enumerate()
        .skip(first)
        .take(room)
        .map(|(i, row)| {
            // Without the frame there is no room for anything but the ID.
            let mut out = Line::new(ACCENT, if i == pick { "▸ " } else { "  " });
            if framed {
                out.put(DIM, format!("{:>number$} ", i + 1));
                out.append(line(row, widths, i == pick));
            } else {
                out.put(if i == pick { BOLD } else { NORMAL }, &row.id);
            }
            out
        })
        .collect();
    let mut out = if framed {
        let count = format!("{}/{}", pick + 1, rows.len());
        panel(w, h - 1, "Wybierz sesję", (ACCENT, &count), body)
    } else {
        body
    };
    out.push(match note {
        Some(note) => Line::new(BOLD, format!(" {note}")),
        None => {
            let mut foot = Line::new(DIM, " ↑↓ lub numer   ↵ otwórz   Esc wyjście");
            if rows.iter().any(|r| r.open) {
                foot.put(DIM, format!("   {OPEN}"));
            }
            foot
        }
    });
    out
}

#[derive(Default)]
struct Choice {
    pick: usize,
    /// Digits typed one after another.
    typed: usize,
}

#[derive(Debug, PartialEq)]
enum Action {
    Stay,
    Open,
    Leave,
}

impl Choice {
    fn press(&mut self, key: Key, page: usize, count: usize) -> Action {
        let typed = std::mem::take(&mut self.typed);
        match key {
            Key::Byte(b'q' | b'Q' | 27 | 3 | 4) => return Action::Leave,
            Key::Byte(10 | 13) => return Action::Open,
            Key::Byte(c @ b'0'..=b'9') => {
                let digit = usize::from(c - b'0');
                let number = typed * 10 + digit;
                let number = if number > count { digit } else { number };
                if (1..=count).contains(&number) {
                    self.pick = number - 1;
                    self.typed = number;
                }
            }
            Key::Byte(9) => self.pick = (self.pick + 1).min(count - 1),
            Key::Byte(c) | Key::Nav(c) => self.pick = step(c, self.pick, page, count - 1),
        }
        Action::Stay
    }
}

/// The chosen row, or None if the user left. `refuse` tells why a row cannot be
/// opened right now.
pub(in crate::team) fn choose(
    rows: &[Row],
    refuse: impl Fn(usize) -> Option<String>,
) -> Result<Option<usize>> {
    if rows.is_empty() {
        return Ok(None);
    }
    locale();
    let color = std::env::var_os("NO_COLOR").is_none();
    let _terminal = Terminal::start()?;
    let mut screen = Screen::default();
    let mut reader = Reader::default();
    let mut choice = Choice::default();
    let mut note: Option<String> = None;
    while !STOP.load(Ordering::Relaxed) {
        let (w, h) = match dimensions() {
            // A terminal that does not report its size.
            (0, _) | (_, 0) => (80, 24),
            size => size,
        };
        screen.paint(
            draw(rows, choice.pick, note.as_deref(), w, h),
            (w, h),
            color,
        )?;
        let mut buf = [0; 64];
        let keys = match input(&mut buf) {
            Ok(Some(0)) => break,
            Ok(Some(n)) => reader.read(&buf[..n]),
            Ok(None) if reader.timeout() => vec![Key::Byte(27)],
            Ok(None) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        for key in keys {
            note = None;
            match choice.press(key, h.saturating_sub(3).max(1), rows.len()) {
                Action::Stay => {}
                Action::Leave => return Ok(None),
                Action::Open => {
                    note = refuse(choice.pick);
                    if note.is_none() {
                        return Ok(Some(choice.pick));
                    }
                }
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(time: &str, topic: &str, open: bool) -> Row {
        Row {
            time: time.into(),
            topic: topic.into(),
            cli: "claude".into(),
            id: "0123456789ab".into(),
            agents: "diagnoza, monitor, recenzja, testy".into(),
            open,
        }
    }

    #[test]
    fn rows_fit_every_width_and_keep_the_whole_id() {
        let rows = [
            row("5 min temu", &"Długi temat rozmowy ".repeat(5), false),
            row("wczoraj 21:03", "Krótki", true),
        ];
        for w in 14..200 {
            let columns = widths(&rows, w);
            for r in &rows {
                let text = line(r, columns, false).plain();
                assert!(len(&text) <= w, "{w}: {text:?}");
                assert!(text.contains(&r.id), "{w}: {text:?}");
            }
        }
        for w in 1..14 {
            assert!(
                line(&rows[0], widths(&rows, w), false)
                    .plain()
                    .contains(&rows[0].id)
            );
        }
        let wide = line(&rows[1], widths(&rows, 200), false).plain();
        let order: Vec<_> = [
            "● wczoraj 21:03",
            "Krótki",
            "claude",
            "0123456789ab",
            "diagnoza, monitor, recenzja, testy",
        ]
        .iter()
        .map(|s| wide.find(s).unwrap())
        .collect();
        assert!(order.is_sorted(), "{wide}");
        // Names of agents are shortened before the topic.
        let rows = [row("5 min temu", "Krótki temat rozmowy", false)];
        let text = line(&rows[0], widths(&rows, 72), false).plain();
        assert!(text.contains("Krótki temat rozmowy") && text.contains("diagnoza"));
        assert!(text.trim_end().ends_with('…'), "{text}");
    }

    #[test]
    fn the_choice_draws_every_size_and_keeps_the_selected_row_visible() {
        let rows: Vec<_> = (0..30)
            .map(|i| {
                let mut r = row("dziś 14:20", &format!("Temat {i}"), i == 3);
                r.id = format!("{i:012}");
                r
            })
            .collect();
        for (w, h) in [(1, 1), (14, 3), (24, 5), (40, 12), (80, 24), (200, 60)] {
            for pick in [0, 17, 29] {
                let lines = draw(&rows, pick, None, w, h);
                assert!(lines.len() <= h.max(2), "{w}x{h}");
                let text: Vec<_> = lines.iter().map(Line::plain).collect();
                let selected = text.iter().find(|t| t.contains('▸')).unwrap();
                assert!(selected.contains(&rows[pick].id), "{w}x{h}: {selected}");
                let rows = &lines[..lines.len() - 1];
                assert!(w < 14 || rows.iter().all(|l| l.cells <= w), "{w}x{h}");
            }
        }
    }

    #[test]
    fn arrows_numbers_and_leaving() {
        let mut c = Choice::default();
        let mut press = |key| {
            let action = c.press(key, 5, 12);
            (action, c.pick)
        };
        assert_eq!(press(Key::Byte(b'\r')), (Action::Open, 0));
        assert_eq!(press(Key::Nav(b'j')), (Action::Stay, 1));
        assert_eq!(press(Key::Nav(b'k')), (Action::Stay, 0));
        assert_eq!(press(Key::Nav(b'k')), (Action::Stay, 0));
        // Two digits make one number. A new number starts when it gets too big.
        assert_eq!(press(Key::Byte(b'1')), (Action::Stay, 0));
        assert_eq!(press(Key::Byte(b'2')), (Action::Stay, 11));
        assert_eq!(press(Key::Byte(b'3')), (Action::Stay, 2));
        assert_eq!(press(Key::Byte(b'0')), (Action::Stay, 2));
        for key in [b'q', 27, 3] {
            assert_eq!(press(Key::Byte(key)).0, Action::Leave);
        }
    }
}
