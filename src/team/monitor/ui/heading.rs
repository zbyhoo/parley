//! Group headings. Questions and errors stay visible at any width.
use super::line::{ACCENT, ERROR, Line, OK, WARN, len, panel};
use super::{BOLD, DIM, Entry, NORMAL, SELECT, fit};
use crate::team::monitor::groups::{Counts, Kind};

// In the order of Kind.
const STYLES: [u8; 7] = [WARN, ERROR, ACCENT, NORMAL, OK, DIM, DIM];

pub(super) fn row(name: &str, counts: &Counts, w: usize, selected: bool, open: bool) -> Line {
    let mut row = Line::new(ACCENT, if selected { "▸" } else { " " });
    row.put(DIM, if open { "▾ " } else { "▸ " });
    let total = format!("  {}", counts.total);
    let room = w.saturating_sub(row.cells + len(&total));
    let mut parts: Vec<_> = counts
        .each()
        .map(|(i, mark, word, n)| (STYLES[i], format!("   {mark} {word} {n}")))
        .collect();
    let mut used: usize = parts.iter().map(|(_, s)| len(s)).sum();
    if len(name) + used > room {
        // First shorten the name, then drop the least important states.
        let floor = len(name).min(8);
        used = 0;
        parts.clear();
        for (i, mark, _, n) in counts.each() {
            let text = format!("  {mark}{n}");
            if i > Kind::Error as usize && floor + used + len(&text) > room {
                break;
            }
            used += len(&text);
            parts.push((STYLES[i], text));
        }
    }
    let name = fit(name, len(name).min(room.saturating_sub(used)));
    row.put(if selected { SELECT } else { BOLD }, name);
    row.put(DIM, total);
    for (style, text) in parts {
        row.put(style, text);
    }
    row
}

/// The panel next to the tree while a heading is selected.
pub(super) fn details(
    name: &str,
    counts: &Counts,
    agents: &[Entry],
    (w, h): (usize, usize),
    closed: bool,
) -> Vec<Line> {
    let mut agents: Vec<_> = agents.iter().collect();
    agents.sort_by_key(|j| match j.kind(closed) {
        Some(Kind::Question) => 0,
        Some(Kind::Error) => 1,
        _ => 2,
    });
    let mut body = vec![Line::new(NORMAL, counts.text())];
    let room = h.saturating_sub(3);
    let shown = if agents.len() > room && room > 1 {
        room - 1
    } else {
        agents.len()
    };
    for j in &agents[..shown] {
        let (_, mark, state) = j.state(closed);
        let mut row = Line::new(j.tone(closed), format!("{mark} "));
        row.put(BOLD, fit(j.field("name"), 14));
        row.put(NORMAL, format!("  {state}"));
        if j.kind(closed) == Some(Kind::Error) {
            row.put(NORMAL, format!(" · {}", j.activity.current()));
        }
        body.push(row);
    }
    if shown < agents.len() {
        body.push(Line::new(
            DIM,
            format!("… jeszcze {}", agents.len() - shown),
        ));
    }
    panel(w, h, name, (DIM, "GRUPA"), body)
}
