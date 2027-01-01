//! Width-aware spans. Only the renderer emits escape sequences.
use super::{BOLD, DIM, NORMAL, fit, width};

pub(super) const ERROR: u8 = 31;
pub(super) const WARN: u8 = 33;
pub(super) const ACCENT: u8 = 36;

fn style(attr: u8, color: bool) -> u8 {
    if !color && attr >= 30 { BOLD } else { attr }
}

pub(super) fn len(s: &str) -> usize {
    s.chars().map(width).sum()
}

pub(super) fn wrap(text: &str, w: usize, n: usize) -> Vec<String> {
    let mut rows = vec![];
    if n == 0 {
        return rows;
    }
    let mut line = String::new();
    let mut used = 0;
    for word in text.split_whitespace() {
        let len = word.chars().map(width).sum::<usize>();
        if used > 0 && used + 1 + len > w {
            if rows.len() + 1 == n {
                line.push('…');
                break;
            }
            rows.push(std::mem::take(&mut line));
            used = 0;
        }
        if used > 0 {
            line.push(' ');
            used += 1;
        }
        for c in word.chars() {
            if used + width(c) > w {
                if rows.len() + 1 == n {
                    line.push('…');
                    rows.push(fit(&line, w));
                    return rows;
                }
                rows.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(c);
            used += width(c);
        }
    }
    if !line.is_empty() {
        rows.push(fit(&line, w).trim_end().to_owned());
    }
    rows
}

#[derive(Default, PartialEq)]
pub(super) struct Line {
    pub cells: usize,
    parts: Vec<(u8, String)>,
}

impl Line {
    pub fn new(style: u8, text: impl Into<String>) -> Self {
        let mut row = Self::default();
        row.put(style, text);
        row
    }

    pub fn put(&mut self, style: u8, text: impl Into<String>) {
        let text = text.into();
        let control =
            |c: char| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}');
        let text = if text.contains(control) {
            text.replace(control, " ")
        } else {
            text
        };
        self.cells += len(&text);
        self.parts.push((style, text));
    }

    pub fn append(&mut self, other: Self) {
        self.cells += other.cells;
        self.parts.extend(other.parts);
    }

    pub fn pad(&mut self, end: usize) {
        if self.cells < end {
            self.put(NORMAL, " ".repeat(end - self.cells));
        }
    }

    pub fn right(&mut self, end: usize, style: u8, text: &str) {
        self.pad(end.saturating_sub(len(text)));
        self.put(style, text);
    }

    pub fn resize(&mut self, w: usize) {
        if self.cells > w {
            let mut left = w;
            self.parts.retain_mut(|(_, s)| {
                if left == 0 {
                    return false;
                }
                let n = len(s);
                if n > left {
                    *s = fit(s, left);
                }
                left = left.saturating_sub(n);
                true
            });
            self.cells = w;
        }
        self.pad(w);
    }

    pub fn render(&self, color: bool) -> String {
        let mut out = String::new();
        for (attr, text) in &self.parts {
            let attr = style(*attr, color);
            out.push_str(&format!("\x1b[0;{attr}m"));
            out.push_str(text);
        }
        out.push_str("\x1b[0m");
        out
    }

    pub fn plain(&self) -> String {
        self.parts.iter().map(|(_, s)| s.as_str()).collect()
    }
}

// One cell of padding inside each border. A panel never overflows its region.
pub(super) fn panel(
    w: usize,
    h: usize,
    title: &str,
    tag: (u8, &str),
    body: Vec<Line>,
) -> Vec<Line> {
    let mut top = Line::new(DIM, "╭─ ");
    let label = fit(title, w.saturating_sub(len(tag.1) + 10).max(8));
    top.put(BOLD, label.trim_end());
    top.put(DIM, " ");
    let room = w.saturating_sub(top.cells + 1);
    if !tag.1.is_empty() && len(tag.1) + 4 <= room {
        top.put(DIM, format!("{} ", "─".repeat(room - len(tag.1) - 3)));
        top.put(tag.0, tag.1);
        top.put(DIM, " ─");
    } else {
        top.put(DIM, "─".repeat(room));
    }
    top.put(DIM, "╮");
    let mut rows = vec![top];
    let mut body = body.into_iter();
    for _ in 2..h {
        let mut row = Line::new(DIM, "│ ");
        let mut content = body.next().unwrap_or_default();
        content.resize(w - 4);
        row.append(content);
        row.put(DIM, " │");
        rows.push(row);
    }
    rows.push(Line::new(DIM, format!("╰{}╯", "─".repeat(w - 2))));
    rows
}
