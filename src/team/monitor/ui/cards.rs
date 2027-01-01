pub(super) mod canvas;
mod chart;

use canvas::{Canvas, Ink, cells, cut};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(in crate::team::monitor) enum Period {
    #[default]
    Minute,
    Five,
    Thirty,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::team::monitor) enum Pair {
    #[default]
    Mint,
    Ice,
    Heather,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::team::monitor) enum State {
    Work,
    Wait,
    Ask,
    Fault,
    Done,
    Rest,
}

/// Bin `i` covers (first + i) * step_ms .. + step_ms of the wall clock.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(in crate::team::monitor) struct Trail {
    pub(in crate::team::monitor) first: u64,
    pub(in crate::team::monitor) step_ms: u64,
    /// Mean and peak of a bin.
    pub(in crate::team::monitor) levels: Vec<[u8; 2]>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::team::monitor) enum Chart {
    Blank,
    Missing(String),
    Trail {
        trail: Trail,
        /// The last 1.5 s from the finest row, the same for every period.
        /// With fewer samples the oldest one repeats on the left.
        now: [u8; 3],
        at_ms: u64,
        span_ms: u64,
        live: bool,
    },
}

#[derive(Clone, Debug)]
pub(in crate::team::monitor) struct Card {
    pub(in crate::team::monitor) name: String,
    pub(in crate::team::monitor) model: String,
    pub(in crate::team::monitor) effort: String,
    /// 0–5 lit steps, or None if the model has no effort setting.
    pub(in crate::team::monitor) steps: Option<u8>,
    pub(in crate::team::monitor) state: State,
    pub(in crate::team::monitor) verb: String,
    pub(in crate::team::monitor) what: String,
    pub(in crate::team::monitor) note: String,
    pub(in crate::team::monitor) alarm: bool,
    pub(in crate::team::monitor) extra: String,
    /// Seconds worked, or None before the first turn.
    pub(in crate::team::monitor) clock: Option<u64>,
    /// Index of an earlier card in Scene::cards.
    pub(in crate::team::monitor) parent: Option<usize>,
    pub(in crate::team::monitor) depth: usize,
    pub(in crate::team::monitor) awaited: bool,
    pub(in crate::team::monitor) chart: Chart,
    /// Seconds since the agent finished.
    pub(in crate::team::monitor) rested: Option<u64>,
}

#[derive(Clone, Debug)]
pub(in crate::team::monitor) struct Gauge {
    pub(in crate::team::monitor) label: String,
    /// The part of the limit that is left, 0 to 1.
    pub(in crate::team::monitor) left: Option<f64>,
    /// The part of the window left until the reset, 0 to 1.
    pub(in crate::team::monitor) time_left: Option<f64>,
    /// The same in words, for a bar without the mark. May be empty.
    pub(in crate::team::monitor) renewal: String,
}

#[derive(Clone, Debug)]
pub(in crate::team::monitor) struct Meter {
    pub(in crate::team::monitor) name: String,
    pub(in crate::team::monitor) gauges: Vec<Gauge>,
    /// When empty, the drawing describes the bars that it shows.
    pub(in crate::team::monitor) note: String,
    pub(in crate::team::monitor) spent: bool,
}

#[derive(Clone, Debug, Default)]
pub(in crate::team::monitor) struct Scene {
    pub(in crate::team::monitor) cards: Vec<Card>,
    pub(in crate::team::monitor) meters: Vec<Meter>,
    pub(in crate::team::monitor) message: String,
}

#[derive(Clone, Debug, Default)]
pub(in crate::team::monitor) struct Look {
    pub(in crate::team::monitor) period: Period,
    pub(in crate::team::monitor) pair: Pair,
    /// Also trees that finished long ago.
    pub(in crate::team::monitor) all: bool,
    pub(in crate::team::monitor) scroll: usize,
    pub(in crate::team::monitor) frame: usize,
}

#[derive(Clone, Debug)]
pub(in crate::team::monitor) struct Spot {
    pub(in crate::team::monitor) x: usize,
    pub(in crate::team::monitor) y: usize,
}

pub(in crate::team::monitor) struct Picture {
    pub(in crate::team::monitor) canvas: Canvas,
    pub(in crate::team::monitor) spinners: Vec<Spot>,
    pub(in crate::team::monitor) max_scroll: usize,
    /// Look::all changes this picture.
    pub(in crate::team::monitor) folds: bool,
}

pub(in crate::team::monitor) const SPIN: [&str; 10] =
    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const STEPS: [&str; 5] = ["▁", "▂", "▃", "▄", "▅"];
/// Seconds after which a finished tree may fold.
const OLD: u64 = 300;

impl Period {
    const ALL: [(Self, &str); 4] = [
        (Self::Minute, "1 min"),
        (Self::Five, "5 min"),
        (Self::Thirty, "30 min"),
        (Self::All, "całość"),
    ];
}

impl Pair {
    fn name(self) -> &'static str {
        match self {
            Self::Mint => "mięta",
            Self::Ice => "lód",
            Self::Heather => "wrzos",
        }
    }
}

impl Picture {
    /// Changes only the cells of the spinners.
    pub(in crate::team::monitor) fn spin(&mut self, frame: usize) {
        for spot in &self.spinners {
            let glyph = SPIN[frame % SPIN.len()];
            self.canvas.bold(spot.x, spot.y, glyph, Ink::Spinner);
        }
    }
}

pub(in crate::team::monitor) fn draw(scene: &Scene, look: &Look, w: usize, h: usize) -> Picture {
    let mut sheet = Sheet {
        canvas: Canvas::new(w, h),
        spinners: Vec::new(),
        max_scroll: 0,
        folds: false,
        scene,
        look,
        w,
    };
    sheet.draw(h);
    let mut picture = Picture {
        canvas: sheet.canvas,
        spinners: sheet.spinners,
        max_scroll: sheet.max_scroll,
        folds: sheet.folds,
    };
    picture.spin(look.frame);
    picture
}

/// At most 5 cells.
pub(in crate::team::monitor) fn span(seconds: Option<u64>) -> String {
    let Some(s) = seconds else {
        return "—".into();
    };
    match (s / 3600, s / 60) {
        (_, 0) => format!("{s}s"),
        (0, m) => format!("{m}m"),
        (h, m) if h < 100 => format!("{h}h{:02}", m % 60),
        (h, _) if h / 24 < 1000 => format!("{}d", h / 24),
        _ => "999d+".into(),
    }
}

/// Drops a leading `#session ` prefix when keeping it would starve the agent name.
fn fit_name(name: &str, room: usize) -> String {
    if cells(name) <= room {
        return name.into();
    }
    if let Some((tag, rest)) = name.split_once(' ')
        && let Some(id) = tag.strip_prefix('#')
        && !id.is_empty()
        && !rest.is_empty()
        && room < cells(tag) + 1 + 4
    {
        return cut(rest, room);
    }
    cut(name, room)
}

/// 0% only when really spent, 100% only when untouched. Without the time the color
/// depends on LOW and SPARE, so rounding must not reach them before the limit does.
fn percent(left: Option<f64>, time_left: Option<f64>) -> String {
    let Some(left) = left else {
        return "—".into();
    };
    let whole = match left {
        k if k <= 0.0 => 0,
        k if k >= 1.0 => 100,
        k => ((k * 100.0 + 0.5) as usize).clamp(1, 99),
    };
    let early = time_left.is_none()
        && [LOW, SPARE]
            .iter()
            .any(|&k| left < k && whole as f64 >= k * 100.0);
    format!("{}%", whole - usize::from(early))
}

/// Without the time a bar is red below LOW and orange below SPARE.
const LOW: f64 = 0.2;
const SPARE: f64 = 0.5;

/// The limit and the time are as good as even up to one percentage point apart.
const EVEN: f64 = 0.01 + 1e-9;

/// The number of filled cells of a bar and the cell of the time mark.
///
/// The fill depends only on the limit, the mark only on the time, and both are
/// rounded down on the same cells. So neither ever moves back, and the fill is never
/// on the wrong side of the mark. A difference within a cell looks even; then the
/// color tells the pace.
///
/// The mark never takes the first cell, where a small rest must stay visible, nor
/// the last one, which is filled only when the limit is untouched.
fn bar_parts(left: Option<f64>, time_left: Option<f64>, bar: usize) -> (usize, Option<usize>) {
    // The margin is for products like 0.58 × 50.
    let cell = |k: f64| (k * bar as f64 + 1e-9) as usize;
    let fill = match left {
        Some(k) if k >= 1.0 => bar,
        Some(k) if k > 0.0 => cell(k).min(bar.saturating_sub(1)).max(1).min(bar),
        _ => 0,
    };
    // A very short bar has no room for the mark.
    let time = time_left.filter(|_| bar >= 5);
    (fill, time.map(|k| cell(k).clamp(1, bar - 2)))
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Alarm {
    Calm,
    Warn,
    High,
}

/// Until the reset only the pace counts: a small rest is fine when it lasts. High is
/// less than half of what even use would need. Without the time the rest decides.
fn alarm(left: f64, time_left: Option<f64>) -> Alarm {
    let (warn, high) = match time_left {
        _ if left <= 0.0 => (true, true),
        Some(time) => {
            let warn = time - left > EVEN;
            (warn, warn && left < time / 2.0 - 1e-9)
        }
        None => (left < SPARE, left < LOW),
    };
    match (warn, high) {
        (_, true) => Alarm::High,
        (true, _) => Alarm::Warn,
        _ => Alarm::Calm,
    }
}

/// The ink of a filled cell, `k` of the way along the whole bar.
fn bar_ink(alarm: Alarm, k: f64) -> Ink {
    let step = |from: f64, to: f64| (from + (to - from) * k).round() as u8;
    match alarm {
        Alarm::Calm => Ink::Tone(step(0.0, 40.0)),
        Alarm::Warn => Ink::Alert(step(10.0, 14.0)),
        Alarm::High => Ink::Alert(20),
    }
}

fn short_verb(verb: &str) -> &str {
    match verb {
        "uruchamia" => "włącza",
        "przegląda" => "ogląda",
        "sprawdza" => "bada",
        "startuje" => "rusza",
        _ => verb,
    }
}

fn wrap(s: &str, first: usize, rest: usize, rows: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    let mut width = first;
    let mut used = 0;
    for word in s.split_whitespace() {
        let len = cells(word);
        let gap = usize::from(!line.is_empty());
        if used + gap + len > width && len <= rest && out.len() + 1 < rows {
            out.push(std::mem::take(&mut line));
            width = rest;
            used = 0;
        } else if gap > 0 {
            if used + 1 + len > width && out.len() + 1 == rows {
                line.push_str(" …");
                break;
            }
            line.push(' ');
            used += 1;
        }
        for ch in word.chars() {
            let n = cells(ch.encode_utf8(&mut [0; 4]));
            if used + n > width {
                if out.len() + 1 == rows {
                    line.push('…');
                    out.push(cut(&line, width));
                    return out;
                }
                out.push(line.trim_end().to_owned());
                line.clear();
                width = rest;
                used = 0;
            }
            line.push(ch);
            used += n;
        }
    }
    out.push(cut(&line, width));
    out
}

/// Width of everything left of the chart, the same for all cards.
fn axis(w: usize) -> usize {
    6 + (w * 28 / 100).clamp(16, 30)
}

fn caption_cells(w: usize) -> usize {
    match w {
        0..60 => 12,
        60..72 => 34,
        72..80 => 44,
        _ => 54,
    }
}

fn accent(state: State) -> Ink {
    match state {
        State::Work | State::Wait => Ink::Work,
        State::Ask => Ink::Ask,
        State::Fault => Ink::Fault,
        State::Done => Ink::Done,
        State::Rest => Ink::Muted,
    }
}

impl Card {
    fn border(&self) -> Ink {
        match self.state {
            State::Ask => Ink::AskFrame,
            State::Fault => Ink::FaultFrame,
            _ => Ink::Frame,
        }
    }

    fn main(&self) -> Ink {
        match self.state {
            State::Ask => Ink::Ask,
            State::Fault => Ink::Fault,
            State::Rest => Ink::Text,
            _ => Ink::White,
        }
    }

    fn note_ink(&self) -> Ink {
        if self.alarm {
            Ink::Ask
        } else {
            accent(self.state)
        }
    }
}

#[derive(Clone, Copy)]
struct Area {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// Shown depth and the position of the card to which the connector leads.
type Shape = (usize, Option<usize>);

/// How connectors look in one layout.
struct Rail {
    x: usize,
    step: usize,
    arm: &'static str,
    /// The connector starts in the bottom edge of the parent.
    tee: bool,
}

/// `team` in the methods holds indexes into Scene::cards.
struct Sheet<'a> {
    canvas: Canvas,
    spinners: Vec<Spot>,
    max_scroll: usize,
    folds: bool,
    scene: &'a Scene,
    look: &'a Look,
    w: usize,
}

impl<'a> Sheet<'a> {
    fn put(&mut self, x: usize, y: usize, s: &str, ink: Ink) -> usize {
        self.canvas.put(x, y, s, ink)
    }

    fn bold(&mut self, x: usize, y: usize, s: &str, ink: Ink) -> usize {
        self.canvas.bold(x, y, s, ink)
    }

    /// Text in an edge, with a space on both sides.
    fn label(&mut self, x: usize, y: usize, s: &str, ink: Ink, room: usize) -> usize {
        if s.is_empty() || room < 5 {
            return x;
        }
        self.put(x, y, &format!(" {} ", cut(s, room - 2)), ink)
    }

    fn frame(&mut self, Area { x, y, w, h }: Area, ink: Ink) {
        let edge = "─".repeat(w - 2);
        self.put(x, y, &format!("╭{edge}╮"), ink);
        for row in y + 1..y + h - 1 {
            self.put(x, row, "│", ink);
            self.put(x + w - 1, row, "│", ink);
        }
        self.put(x, y + h - 1, &format!("╰{edge}╯"), ink);
    }

    fn mark(&mut self, x: usize, y: usize, card: &Card) -> usize {
        let glyph = match card.state {
            State::Work => {
                self.spinners.push(Spot { x, y });
                " " // Picture::spin draws it.
            }
            State::Wait => "…",
            State::Ask => "?",
            State::Fault => "×",
            State::Done => "✓",
            State::Rest => "·",
        };
        self.bold(x, y, glyph, accent(card.state))
    }

    fn steps(&mut self, mut x: usize, y: usize, lit: u8) -> usize {
        for (i, glyph) in STEPS.into_iter().enumerate() {
            let ink = if i < lit.into() {
                Ink::Step
            } else {
                Ink::Empty
            };
            x = self.put(x, y, glyph, ink);
        }
        x
    }

    fn title(&mut self, x: usize, y: usize, w: usize, card: &Card) {
        let mut word = String::new();
        if w >= 66 && !card.effort.is_empty() {
            word = format!("{} ", card.effort);
        }
        if cells(&word) + 31 > w {
            word.clear();
        }
        let word_cells = cells(&word);
        let model = cut(&card.model, w.saturating_sub(25 + word_cells).max(6));
        let right = cells(&model) + word_cells + 9;
        let p = self.put(x + 2, y, " ", Ink::Text);
        let p = self.mark(p, y, card);
        let name = fit_name(&card.name, w.saturating_sub(8 + right));
        self.bold(p, y, &format!(" {name} "), Ink::White);
        let q = self.put(x + w - 2 - right, y, &format!(" {model} "), Ink::Text);
        let q = self.put(q, y, &word, Ink::Muted);
        if let Some(lit) = card.steps {
            let q = self.steps(q, y, lit);
            self.put(q, y, " ", Ink::Text);
        }
    }

    /// The object always starts in the same column.
    fn one_line(&mut self, x: usize, y: usize, w: usize, card: &Card) {
        if w < 17 {
            let wait = if card.state == State::Wait {
                "czeka "
            } else {
                ""
            };
            let text = cut(&format!("{wait}{}", card.what), w);
            self.bold(x, y, &text, card.main());
        } else {
            self.put(x, y, &cut(short_verb(&card.verb), 7), Ink::Muted);
            self.bold(x + 8, y, &cut(&card.what, w - 8), card.main());
        }
    }

    fn clock(&mut self, end: usize, y: usize, card: &Card) {
        let clock = span(card.clock);
        self.bold(end.saturating_sub(cells(&clock)), y, &clock, Ink::Text);
    }

    fn chart(&mut self, Area { x, y, w, h }: Area, card: &Card) {
        match &card.chart {
            Chart::Blank => {}
            Chart::Trail {
                trail,
                now,
                at_ms,
                span_ms,
                live,
            } => {
                let levels = chart::series(trail, *now, *at_ms, *span_ms, w * 2);
                chart::draw(&mut self.canvas, Area { x, y, w, h }, &levels, *live);
            }
            Chart::Missing(why) => {
                let text = cut(if w < 12 { "b/d" } else { why }, w);
                self.put(x, y + (h - 1) / 2, &text, Ink::Dim);
            }
        }
    }

    /// `at` and `room`: the free part of the bottom edge.
    fn card(&mut self, area: Area, gx: usize, card: &Card, at: usize, room: usize) {
        let Area { x, y, w, h } = area;
        self.frame(area, card.border());
        self.title(x, y, w, card);
        let (inner, tx, end) = (h - 2, x + 2, x + w - 2);
        let text = gx.saturating_sub(tx + 7);
        if inner == 1 && card.state == State::Ask {
            self.bold(tx, y + 1, &cut(&card.what, end - tx), Ink::Ask);
        } else {
            let mut chart_height = inner;
            if inner == 1 {
                self.one_line(tx, y + 1, text, card);
            } else if card.state == State::Ask {
                let lines = wrap(&card.what, gx.saturating_sub(tx + 8), end - tx, inner);
                for (i, line) in lines.iter().enumerate() {
                    if tx + cells(line) + 1 > gx {
                        chart_height = chart_height.min(i);
                    }
                    self.bold(tx, y + 1 + i, line, Ink::Ask);
                }
            } else {
                self.put(tx, y + 1, &cut(&card.verb, text), Ink::Muted);
                let what = cut(&card.what, gx.saturating_sub(tx + 2));
                self.bold(tx, y + 2, &what, card.main());
            }
            self.clock(gx - 2, y + 1, card);
            let area = Area {
                x: gx,
                y: y + 1,
                w: end.saturating_sub(gx),
                h: chart_height,
            };
            self.chart(area, card);
        }
        let (bottom, end) = (y + h - 1, x + at + room);
        let mut p = self.label(x + at, bottom, &card.note, card.note_ink(), room);
        if !card.note.is_empty() {
            p += 1;
        }
        let room = end.saturating_sub(p);
        self.label(p, bottom, &card.extra, Ink::Muted, room);
    }

    fn depths(&self, team: &[usize]) -> Vec<Shape> {
        let cap = if self.w >= 80 { 3 } else { 2 };
        let depth = |i: usize| self.scene.cards[i].depth.min(cap);
        let shape = team.iter().map(|&i| {
            let mut parent = self.scene.cards[i].parent;
            while let Some(p) = parent
                && depth(p) >= depth(i)
            {
                parent = self.scene.cards[p].parent;
            }
            let place = parent.and_then(|p| team.iter().position(|&k| k == p));
            (depth(i), place)
        });
        shape.collect()
    }

    /// `rows`: the first row below the title part and the row of the joint.
    fn links(&mut self, team: &[usize], shape: &[Shape], rows: &[(usize, usize)], rail: Rail) {
        let scene = self.scene;
        let awaited = |k: usize| scene.cards[team[k]].awaited;
        let glow = |on: bool| if on { Ink::Glow } else { Ink::Frame };
        for p in 0..team.len() {
            let kids: Vec<_> = (0..team.len()).filter(|&k| shape[k].1 == Some(p)).collect();
            let Some(&last) = kids.last() else {
                continue;
            };
            let x = rail.x + shape[p].0 * rail.step + if rail.step == 4 { 2 } else { 0 };
            let hot = kids.iter().filter(|&&k| awaited(k)).map(|&k| rows[k].1);
            let hot = hot.max().unwrap_or(0);
            if rail.tee {
                self.put(x, rows[p].0 - 1, "┬", glow(hot > 0));
            }
            for y in rows[p].0..rows[last].1 {
                self.put(x, y, "│", glow(y < hot));
            }
            for k in kids {
                let (y, ink) = (rows[k].1, glow(awaited(k)));
                self.put(x, y, if k == last { "╰" } else { "├" }, ink);
                self.put(x + 1, y, rail.arm, ink);
            }
        }
    }

    fn meters(&mut self, y: usize, h: usize) {
        let (scene, w) = (self.scene, self.w);
        self.frame(Area { x: 0, y, w, h }, Ink::Frame);
        let n = scene.meters.len().min((w - 1) / 14).max(1);
        let edge = |i: usize| (i * (w - 1) * 2 + n) / (2 * n);
        let hidden = scene.meters.len().saturating_sub(n);
        let mut meters: Vec<_> = scene.meters.iter().collect();
        if hidden > 0 {
            meters.sort_by_key(|m| !m.spent);
        }
        for (i, meter) in meters.into_iter().take(n).enumerate() {
            let (a, b) = (edge(i), edge(i + 1));
            if i > 0 {
                self.put(a, y, "┬", Ink::Frame);
                for row in y + 1..y + h - 1 {
                    self.put(a, row, "│", Ink::Frame);
                }
                self.put(a, y + h - 1, "┴", Ink::Frame);
            }
            let wide = b - a >= cells(&meter.name) + 11;
            let p = if hidden > 0 && i + 1 == n {
                self.put(a + 2, y, &format!(" +{hidden} "), Ink::Muted)
            } else {
                self.put(a + 2, y, if wide { " limit " } else { " " }, Ink::Muted)
            };
            let name = cut(&meter.name, b.saturating_sub(p + 2));
            self.bold(p, y, &format!("{name} "), Ink::White);

            let labels = meter.gauges.iter().map(|g| cells(&g.label));
            let start = 3 + labels.max().unwrap_or(2);
            let bar = (b - a).saturating_sub(6 + start);
            let first = if h == 3 && meter.spent {
                meter
                    .gauges
                    .iter()
                    .position(|g| g.left.is_some_and(|k| k <= 0.0))
                    .unwrap_or(0)
            } else {
                0
            };
            let shown = meter.gauges[first..].iter().take(h - 2);
            let mut note = meter.note.as_str();
            for (r, gauge) in shown.clone().enumerate() {
                let y = y + 1 + r;
                self.put(a + 2, y, &gauge.label, Ink::Muted);
                let pct = percent(gauge.left, gauge.time_left);
                let alarm = gauge.left.map(|k| alarm(k, gauge.time_left));
                let ink = match alarm {
                    None => Ink::Muted,
                    Some(_) if gauge.left == Some(0.0) => Ink::Fault,
                    Some(Alarm::Calm) => Ink::White,
                    Some(alarm) => bar_ink(alarm, 0.0),
                };
                self.bold(b - 1 - cells(&pct), y, &pct, ink);
                let (fill, mark) = bar_parts(gauge.left, gauge.time_left, bar);
                for k in 0..bar {
                    let ink = match alarm {
                        Some(alarm) if k < fill => {
                            bar_ink(alarm, k as f64 / (bar - 1).max(1) as f64)
                        }
                        _ => Ink::Empty,
                    };
                    self.put(a + start + k, y, "▬", ink);
                }
                if let Some(k) = mark {
                    self.put(a + start + k, y, "┃", Ink::Mark);
                }
                if mark.is_none() && note.is_empty() {
                    note = &gauge.renewal;
                }
            }
            if note.is_empty() && shown.clone().all(|g| g.left.is_none()) {
                note = "brak pomiaru";
            }
            if cells(note) > b - a - 5 {
                note = match note {
                    "brak pomiaru" => "brak pom.",
                    _ => note.split_once(' ').map_or(note, |(_, rest)| rest),
                };
            }
            let ink = if meter.spent { Ink::Fault } else { Ink::Muted };
            self.label(a + 2, y + h - 1, note, ink, b - a - 3);
        }
    }

    /// The periods of the charts and the colors, with their keys.
    fn caption(&mut self, y: usize) {
        let w = self.w;
        let mut x = w - 2 - caption_cells(w);
        if w < 60 {
            let (_, name) = Period::ALL[self.look.period as usize];
            x = self.bold(x, y, &format!(" {name:<6} "), Ink::White);
            self.put(x, y, "[t] ", Ink::Work);
            return;
        }
        let word = if w < 72 { " " } else { " aktywność " };
        x = self.put(x, y, word, Ink::Muted);
        for (period, name) in Period::ALL {
            x = if period == self.look.period {
                self.bold(x, y, name, Ink::White)
            } else {
                self.put(x, y, name, Ink::Dim)
            };
            x = self.put(x, y, "  ", Ink::Dim);
        }
        x = self.put(x - 1, y, "[t] ", Ink::Work);
        if w >= 80 {
            let name = format!("{:<5} ", self.look.pair.name());
            x = self.put(x, y, &name, Ink::Text);
            self.put(x, y, "[k] ", Ink::Work);
        }
    }

    // Layouts. Each returns the first free row.

    /// `last`: the caption goes into the bottom edge of the last card.
    fn cards(&mut self, team: &[usize], each: usize, left: usize, w: usize, last: bool) -> usize {
        let scene = self.scene;
        let (shape, gx) = (self.depths(team), left + axis(w));
        let mut rows = Vec::new();
        for (i, &k) in team.iter().enumerate() {
            let (indent, y) = (shape[i].0 * 4, i * each);
            let w = w - indent;
            let has_kids = shape.iter().any(|&(_, parent)| parent == Some(i));
            let at = if has_kids { 4 } else { 2 };
            let caption = last && i + 1 == team.len();
            let used = 2 + if caption { caption_cells(self.w) } else { 0 };
            let area = Area {
                x: left + indent,
                y,
                w,
                h: each,
            };
            self.card(area, gx, &scene.cards[k], at, w.saturating_sub(at + used));
            rows.push((y + each, y + (each - 1) / 2));
        }
        let rail = Rail {
            x: left,
            step: 4,
            arm: "─┤",
            tee: true,
        };
        self.links(team, &shape, &rows, rail);
        team.len() * each
    }

    /// Cards share their edges, two rows for an agent.
    fn stacked(&mut self, team: &[usize]) -> usize {
        let (scene, w) = (self.scene, self.w);
        let shape = self.depths(team);
        let gx = axis(w) + if w >= 72 { 4 } else { 2 };
        let mut rows = Vec::new();
        for (i, &k) in team.iter().enumerate() {
            let card = &scene.cards[k];
            let (x, y, ink) = (shape[i].0 * 4, i * 2, card.border());
            rows.push((y + 2, y));
            self.put(x, y, &"─".repeat(w - x), ink);
            let (left, right) = match (i, x) {
                (0, _) => ("╭", "╮"),
                (_, 0) => ("├", "┤"),
                _ => ("│", "┤"),
            };
            self.put(0, y, left, ink);
            self.put(w - 1, y, right, ink);
            self.put(0, y + 1, "│", ink);
            self.put(w - 1, y + 1, "│", ink);
            self.title(x, y, w - x, card);
            if card.state == State::Ask {
                let note = cut(&card.note, (w - x).saturating_sub(24));
                let end = w - 2 - cells(&note);
                let what = cut(&card.what, end.saturating_sub(x + 4));
                self.bold(x + 2, y + 1, &what, Ink::Ask);
                self.put(end, y + 1, &note, Ink::Ask);
            } else {
                self.one_line(x + 2, y + 1, gx.saturating_sub(x + 9), card);
                self.clock(gx - 2, y + 1, card);
                let area = Area {
                    x: gx,
                    y: y + 1,
                    w: w - 2 - gx,
                    h: 1,
                };
                self.chart(area, card);
            }
        }
        let rail = Rail {
            x: 0,
            step: 4,
            arm: "─",
            tee: false,
        };
        self.links(team, &shape, &rows, rail);
        let y = team.len() * 2;
        let ink = scene.cards[team[team.len() - 1]].border();
        self.put(0, y, &format!("╰{}╯", "─".repeat(w - 2)), ink);
        y + 1
    }

    /// One row for an agent. Questions and errors stay when there is no room for all.
    fn lines(&mut self, team: &[usize], h: usize) -> usize {
        let (scene, w, rows) = (self.scene, self.w, h - 2);
        let area = Area { x: 0, y: 0, w, h };
        self.frame(area, Ink::Frame);
        let mut shown = team.to_vec();
        if team.len() > rows {
            let urgent = |k: &usize| matches!(scene.cards[*k].state, State::Ask | State::Fault);
            shown.sort_by_key(|k| !urgent(k));
            self.max_scroll = team.len() - rows;
            let scroll = self.look.scroll.min(self.max_scroll);
            let count = shown.iter().take_while(|k| urgent(k)).count();
            let pinned = if count < rows { count } else { 0 };
            shown.drain(pinned..pinned + scroll);
            shown.truncate(rows);
            shown.sort_unstable();
            let mut p = self.bold(2, h - 1, &format!(" +{} ", self.max_scroll), Ink::Text);
            let lost = count - shown.iter().filter(|k| urgent(k)).count();
            if lost > 0 {
                p = self.bold(p, h - 1, &format!("?{lost} "), Ink::Ask);
            }
            self.put(p, h - 1, "↑↓ ", Ink::Work);
        }
        let (names, acts) = if w >= 72 { (16, 20) } else { (12, 9) };
        let model_cells = if w >= 56 { 13 } else { 8 };
        let effort_cells = if w >= 50 { 5 } else { 1 };
        let ax = 3 + names;
        let mx = w - 3 - effort_cells - model_cells;
        let acts = acts.min(mx - ax - 12); // At least 4 cells of a chart.
        let cx = ax + acts + 7;
        let shape = self.depths(&shown);
        let mut places = Vec::new();
        for (i, &k) in shown.iter().enumerate() {
            let card = &scene.cards[k];
            let (x, y) = (2 + shape[i].0 * 2, 1 + i);
            places.push((y + 1, y));
            self.mark(x, y, card);
            let name = fit_name(&card.name, ax.saturating_sub(x + 3));
            self.bold(x + 2, y, &name, Ink::White);
            if card.state == State::Ask {
                self.bold(ax, y, &cut(&card.what, mx - ax - 1), Ink::Ask);
            } else {
                self.one_line(ax, y, acts, card);
                self.clock(cx - 1, y, card);
                let area = Area {
                    x: cx,
                    y,
                    w: mx - cx - 1,
                    h: 1,
                };
                self.chart(area, card);
            }
            self.put(mx, y, &cut(&card.model, model_cells), Ink::Text);
            match card.steps {
                Some(lit) if effort_cells == 5 => {
                    self.steps(w - 7, y, lit);
                }
                Some(lit @ 1..) => {
                    self.put(w - 3, y, STEPS[usize::from(lit.min(5)) - 1], Ink::Step);
                }
                _ => {}
            }
        }
        let rail = Rail {
            x: 2,
            step: 2,
            arm: "",
            tee: false,
        };
        self.links(&shown, &shape, &places, rail);
        h
    }

    /// The height of a card and the length of the first of at most two columns.
    fn fit(&self, team: &[usize], room: usize) -> Option<(usize, usize)> {
        let n = team.len();
        let tall = if self.w >= 150 { 7 } else { 6 };
        let each = tall.min(room / n);
        if self.w >= 150 && each < 4 {
            let root = |i: &usize| self.scene.cards[team[*i]].parent.is_none();
            let split = (1..n).filter(root).min_by_key(|&i| (i.max(n - i), n - i));
            if let Some(split) = split {
                let both = tall.min(room / split.max(n - split));
                if both > each.max(2) {
                    return Some((both, split));
                }
            }
        }
        (each >= 3).then_some((each, n))
    }

    /// Without trees that finished long ago, the oldest first, until the cards fit.
    fn fold(&self, all: &[usize], room: usize) -> Vec<usize> {
        let cards = &self.scene.cards;
        let trees: Vec<_> = all.chunk_by(|_, &k| cards[k].parent.is_some()).collect();
        let rested = |tree: &[usize]| {
            let rested = tree.iter().map(|&k| match cards[k].state {
                State::Done | State::Rest => cards[k].rested,
                _ => None,
            });
            rested.min().flatten()
        };
        let old = trees.iter().filter(|tree| rested(tree) >= Some(OLD));
        let mut old: Vec<_> = old.collect();
        old.sort_by_key(|tree| Reverse(rested(tree)));
        if old.len() == trees.len() {
            old.pop();
        }
        let mut team = all.to_vec();
        for tree in old {
            team.retain(|k| !tree.contains(k));
            if self.fit(&team, room).is_some() {
                break;
            }
        }
        team
    }

    fn draw(&mut self, h: usize) {
        let w = self.w;
        if w < 44 || h < 8 {
            if h > 0 {
                self.put(0, 0, &cut("za małe okno", w), Ink::Muted);
            }
            return;
        }
        let mut team: Vec<_> = (0..self.scene.cards.len()).collect();
        let limits = if self.scene.meters.is_empty() { 0 } else { 4 };
        let y = if team.is_empty() {
            let area = Area {
                x: 0,
                y: 0,
                w,
                h: 3,
            };
            self.frame(area, Ink::Frame);
            self.put(2, 1, &cut(&self.scene.message, w - 4), Ink::Text);
            3
        } else {
            let mut free = h;
            let mut plan = self.fit(&team, free - limits);
            let mut hint = String::new();
            if plan.is_none() && h >= 12 {
                let fewer = self.fold(&team, h - 1 - limits);
                let hidden = team.len() - fewer.len();
                if hidden > 0 {
                    self.folds = true;
                    free -= 1;
                    if self.look.all {
                        hint = "ukryj gotowe  ".into();
                    } else {
                        hint = format!("+{hidden} gotowe  ");
                        team = fewer;
                        plan = self.fit(&team, free - limits);
                    }
                }
            }
            let n = team.len();
            let (mut y, last) = if let Some((each, split)) = plan {
                let (left, right) = team.split_at(split);
                if right.is_empty() {
                    let y = self.cards(left, each, 0, w, true);
                    (y, y)
                } else {
                    let half = (w - 1) / 2;
                    let y = self.cards(left, each, 0, half, false);
                    let last = self.cards(right, each, w - half, half, true);
                    (y.max(last), last)
                }
            } else if n * 2 + 1 + limits.min(3) <= free {
                let y = self.stacked(&team);
                (y, y)
            } else {
                let limits = if free >= n + 2 + limits {
                    limits
                } else {
                    limits.min(3)
                };
                let y = self.lines(&team, (n + 2).min(free - limits));
                (y, y)
            };
            self.caption(last - 1);
            if self.folds {
                let x = self.put(2, y, &hint, Ink::Muted);
                self.bold(x, y, "[a]", Ink::Work);
                y += 1;
            }
            y
        };
        if limits > 0 {
            self.meters(y, limits.min(h - y));
        }
    }
}

#[cfg(test)]
pub(in crate::team::monitor) fn fixture(count: usize) -> Scene {
    use State::{Ask, Fault, Wait, Work};

    #[rustfmt::skip]
    let rows = [
        ("api-fix", "gpt-6.3-astra", "high", 3, Work, "szuka", "w quota.rs", 1395, None, false, ""),
        ("testy", "haiku-5.5", "medium", 2, Work, "czyta", "limits.rs", 255, Some(0), false, ""),
        ("integracja", "sonnet-5.6", "medium", 2, Work, "testuje", "cargo test", 675, None, false, ""),
        ("migracja", "opus-5.6", "xhigh", 4, Ask, "pyta", "Usunąć tabelę users_old?", 999, None, false, "czeka na Ciebie 36s"),
        ("docs-api", "gemini-4-neon", "max", 5, Fault, "stoi", "limit agy", 2076, None, false, "wraca za 1h 52m"),
        ("recenzent", "opus-5.6", "high", 3, Wait, "czeka", "na audyt", 775, None, false, ""),
        ("audyt", "gpt-6.3-astra", "xhigh", 4, Work, "czyta", "team/mcp.rs", 425, Some(5), true, "recenzent czeka"),
        ("wydanie", "sonnet-5.6", "low", 1, Work, "pisze", "CHANGELOG.md", 110, None, false, ""),
    ];
    let cards = rows
        .into_iter()
        .take(count)
        .map(|row| {
            let (name, model, effort, steps, state, verb, what, clock, parent, awaited, note) = row;
            Card {
                name: name.into(),
                model: model.into(),
                effort: effort.into(),
                steps: Some(steps),
                state,
                verb: verb.into(),
                what: what.into(),
                note: note.into(),
                alarm: false,
                extra: String::new(),
                clock: Some(clock),
                parent,
                depth: usize::from(parent.is_some()),
                awaited,
                chart: Chart::Blank,
                rested: None,
            }
        })
        .collect();
    let meters = [
        ("claude", [0.38, 0.69], [0.43, 0.5], "2h 10m", "", false),
        ("codex", [0.62, 0.26], [0.1, 0.6], "30m", "", false),
        (
            "agy",
            [0.0, 0.43],
            [0.37, 1.0],
            "1h 52m",
            "wraca za 1h 52m",
            true,
        ),
    ]
    .into_iter()
    .map(|(name, left, time_left, renewal, note, spent)| Meter {
        name: name.into(),
        gauges: (0..2)
            .map(|i| Gauge {
                label: ["5h", "7d"][i].into(),
                left: Some(left[i]),
                time_left: Some(time_left[i]),
                renewal: format!("odnowa za {renewal}"),
            })
            .collect(),
        note: note.into(),
        spent,
    })
    .collect();
    Scene {
        cards,
        meters,
        message: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::canvas::{Cell, Depth, Theme, locale};
    use super::*;

    fn text(cells: &[Cell]) -> String {
        let cells = cells.iter().filter(|c| c.ch != '\0');
        cells.flat_map(|c| [Some(c.ch), c.mark]).flatten().collect()
    }

    fn rows(canvas: &Canvas) -> Vec<String> {
        (0..canvas.height()).map(|y| text(canvas.row(y))).collect()
    }

    fn picture(scene: &Scene, w: usize, h: usize) -> Picture {
        locale();
        draw(scene, &Look::default(), w, h)
    }

    #[rustfmt::skip]
    const GOLDEN: [(usize, usize, usize, &str); 5] = [
        (80, 24, 5, "
╭─   api-fix ────────────────────────────────────── gpt-6.3-astra high ▁▂▃▄▅ ──╮
│ szuka                23m                                                     │
│ w quota.rs                                                                   │
╰─┬────────────────────────────────────────────────────────────────────────────╯
  │ ╭─   testy ────────────────────────────────────── haiku-5.5 medium ▁▂▃▄▅ ──╮
  ╰─┤ czyta             4m                                                     │
    │ limits.rs                                                                │
    ╰──────────────────────────────────────────────────────────────────────────╯
╭─   integracja ──────────────────────────────────── sonnet-5.6 medium ▁▂▃▄▅ ──╮
│ testuje              11m                                                     │
│ cargo test                                                                   │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ ? migracja ───────────────────────────────────────── opus-5.6 xhigh ▁▂▃▄▅ ──╮
│ Usunąć tabelę        16m                                                     │
│ users_old?                                                                   │
╰─ czeka na Ciebie 36s ────────────────────────────────────────────────────────╯
╭─ × docs-api ────────────────────────────────────── gemini-4-neon max ▁▂▃▄▅ ──╮
│ stoi                 34m                                                     │
│ limit agy                                                                    │
╰─ wraca za 1h 52m ───── aktywność 1 min  5 min  30 min  całość [t] mięta [k] ─╯
╭─ limit claude ──────────┬─ limit codex ────────────┬─ limit agy ─────────────╮
│ 5h ▬▬▬▬▬▬┃▬▬▬▬▬▬▬▬  38% │ 5h ▬┃▬▬▬▬▬▬▬▬▬▬▬▬▬▬  62% │ 5h ▬▬▬▬▬┃▬▬▬▬▬▬▬▬▬   0% │
│ 7d ▬▬▬▬▬▬▬┃▬▬▬▬▬▬▬  69% │ 7d ▬▬▬▬▬▬▬▬▬┃▬▬▬▬▬▬  26% │ 7d ▬▬▬▬▬▬▬▬▬▬▬▬▬┃▬  43% │
╰─────────────────────────┴──────────────────────────┴─ wraca za 1h 52m ───────╯
"),
        (80, 24, 8, "
╭─   api-fix ────────────────────────────────────── gpt-6.3-astra high ▁▂▃▄▅ ──╮
│ szuka   w quota.rs       23m                                                 │
│ ╰───   testy ────────────────────────────────────── haiku-5.5 medium ▁▂▃▄▅ ──┤
│     czyta   limits.rs     4m                                                 │
├─   integracja ──────────────────────────────────── sonnet-5.6 medium ▁▂▃▄▅ ──┤
│ testuje cargo test       11m                                                 │
├─ ? migracja ───────────────────────────────────────── opus-5.6 xhigh ▁▂▃▄▅ ──┤
│ Usunąć tabelę users_old?                                 czeka na Ciebie 36s │
├─ × docs-api ────────────────────────────────────── gemini-4-neon max ▁▂▃▄▅ ──┤
│ stoi    limit agy        34m                                                 │
├─ … recenzent ───────────────────────────────────────── opus-5.6 high ▁▂▃▄▅ ──┤
│ czeka   na audyt         12m                                                 │
│ ╰───   audyt ─────────────────────────────────── gpt-6.3-astra xhigh ▁▂▃▄▅ ──┤
│     czyta   team/mcp.rs   7m                                                 │
├─   wydanie ────────────────────────────────────────── sonnet-5.6 low ▁▂▃▄▅ ──┤
│ pisze   CHANGELOG.md      1m                                                 │
╰─────────────────────── aktywność 1 min  5 min  30 min  całość [t] mięta [k] ─╯
╭─ limit claude ──────────┬─ limit codex ────────────┬─ limit agy ─────────────╮
│ 5h ▬▬▬▬▬▬┃▬▬▬▬▬▬▬▬  38% │ 5h ▬┃▬▬▬▬▬▬▬▬▬▬▬▬▬▬  62% │ 5h ▬▬▬▬▬┃▬▬▬▬▬▬▬▬▬   0% │
│ 7d ▬▬▬▬▬▬▬┃▬▬▬▬▬▬▬  69% │ 7d ▬▬▬▬▬▬▬▬▬┃▬▬▬▬▬▬  26% │ 7d ▬▬▬▬▬▬▬▬▬▬▬▬▬┃▬  43% │
╰─────────────────────────┴──────────────────────────┴─ wraca za 1h 52m ───────╯
"),
        (60, 20, 8, "
╭─   api-fix ─────────────────────── gpt-6.3-astra ▁▂▃▄▅ ──╮
│ w quota.rs       23m                                     │
│ ╰───   testy ───────────────────────── haiku-5.5 ▁▂▃▄▅ ──┤
│     limits.rs     4m                                     │
├─   integracja ─────────────────────── sonnet-5.6 ▁▂▃▄▅ ──┤
│ cargo test       11m                                     │
├─ ? migracja ─────────────────────────── opus-5.6 ▁▂▃▄▅ ──┤
│ Usunąć tabelę users_old?             czeka na Ciebie 36s │
├─ × docs-api ────────────────────── gemini-4-neon ▁▂▃▄▅ ──┤
│ limit agy        34m                                     │
├─ … recenzent ────────────────────────── opus-5.6 ▁▂▃▄▅ ──┤
│ czeka na audyt   12m                                     │
│ ╰───   audyt ───────────────────── gpt-6.3-astra ▁▂▃▄▅ ──┤
│     team/mcp.rs   7m                                     │
├─   wydanie ────────────────────────── sonnet-5.6 ▁▂▃▄▅ ──┤
│ CHANGELOG.md      1m                                     │
╰─────────────────────── 1 min  5 min  30 min  całość [t] ─╯
╭─ limit claude ────┬─ limit codex ────┬─ limit agy ───────╮
│ 5h ▬▬▬┃▬▬▬▬▬  38% │ 5h ▬┃▬▬▬▬▬▬  62% │ 5h ▬▬▬┃▬▬▬▬▬   0% │
╰───────────────────┴──────────────────┴─ wraca za 1h 52m ─╯
"),
        (50, 14, 8, "
╭────────────────────────────────────────────────╮
│   api-fix    w quot…   23m      gpt-6.3… ▁▂▃▄▅ │
│ ╰   testy    limits…    4m      haiku-5… ▁▂▃▄▅ │
│   integracja cargo …   11m      sonnet-… ▁▂▃▄▅ │
│ ? migracja   Usunąć tabelę use… opus-5.6 ▁▂▃▄▅ │
│ × docs-api   limit …   34m      gemini-… ▁▂▃▄▅ │
│ … recenzent  czeka …   12m      opus-5.6 ▁▂▃▄▅ │
│ ╰   audyt    team/m…    7m      gpt-6.3… ▁▂▃▄▅ │
│   wydanie    CHANGE…    1m      sonnet-… ▁▂▃▄▅ │
╰─────────────────────────────────── 1 min  [t] ─╯
╭─ claude ──────┬─ limit codex ──┬─ limit agy ───╮
│ 5h ▬▬┃▬▬  38% │ 5h ▬┃▬▬▬▬  62% │ 5h ▬┃▬▬▬   0% │
│ 7d ▬▬┃▬▬  69% │ 7d ▬▬▬┃▬▬  26% │ 7d ▬▬▬┃▬  43% │
╰───────────────┴────────────────┴─ za 1h 52m ───╯
"),
        (44, 8, 5, "
╭──────────────────────────────────────────╮
│   api-fix    w qu…   23m      gpt-6.3… ▃ │
│ ? migracja   Usunąć tabelę u… opus-5.6 ▄ │
│ × docs-api   limi…   34m      gemini-… ▅ │
╰─ +2 ↑↓ ───────────────────── 1 min  [t] ─╯
╭─ claude ────┬─ codex ──────┬─ limit agy ─╮
│ 5h ▬▬▬  38% │ 5h ▬▬▬▬  62% │ 5h ▬▬▬   0% │
╰─ za 2h 10m ─┴─ za 30m ─────┴─ za 1h 52m ─╯
"),
    ];

    #[test]
    fn golden_frames() {
        for (w, h, count, golden) in GOLDEN {
            let mut picture = picture(&fixture(count), w, h);
            for spot in &picture.spinners {
                picture.canvas.put(spot.x, spot.y, " ", Ink::Text);
            }
            let rows = rows(&picture.canvas);
            let golden: Vec<_> = golden.trim().lines().collect();
            for (y, row) in rows.iter().enumerate() {
                let want = golden.get(y).copied().unwrap_or_default();
                assert_eq!(row.trim_end(), want, "{w}×{h}, row {y}");
            }
        }
    }

    #[test]
    fn inks_follow_the_state() {
        let picture = picture(&fixture(8), 120, 55);
        let canvas = &picture.canvas;
        let all = rows(canvas);
        let title = |name: &str| {
            let name = format!(" {name} ─");
            all.iter().position(|row| row.contains(&name)).unwrap()
        };
        let ink = |x: usize, y: usize| canvas.row(y)[x].ink;
        assert_eq!(ink(0, title("api-fix")), Ink::Frame);
        assert_eq!(ink(0, title("migracja")), Ink::AskFrame);
        assert_eq!(ink(0, title("docs-api")), Ink::FaultFrame);

        // xhigh: four steps of five.
        let y = title("migracja");
        let first = canvas.row(y).iter().position(|c| c.ch == '▁').unwrap();
        assert_eq!(ink(first + 3, y), Ink::Step);
        assert_eq!(ink(first + 4, y), Ink::Empty);

        let child = title("audyt");
        let joint = child + 2;
        assert_eq!(canvas.row(child - 1)[2].ch, '┬');
        for y in child - 1..=joint {
            assert_eq!(ink(2, y), Ink::Glow);
        }
        assert_eq!(ink(4, joint), Ink::Glow);
        assert_eq!(ink(4, child), Ink::Frame);
        let plain = title("testy") + 2;
        assert_eq!((canvas.row(plain)[2].ch, ink(2, plain)), ('╰', Ink::Frame));
    }

    #[test]
    fn narrow_meters_keep_exhausted_windows_and_missing_data_visible() {
        let mut scene = fixture(5);
        let mut spent = scene.meters.pop().unwrap();
        spent.name = "agy max".into();
        spent.gauges.swap(0, 1);
        let mut unknown = scene.meters[0].clone();
        unknown.name = "agy".into();
        unknown.note = "brak pomiaru".into();
        for g in &mut unknown.gauges {
            g.left = None;
        }
        scene.meters.insert(0, unknown);
        scene.meters.push(spent);
        for w in 44..=56 {
            let lines = rows(&picture(&scene, w, 8).canvas);
            assert!(lines[5].find("agy max").unwrap() < lines[5].find("claude").unwrap());
            assert!(lines[5].contains("+1"));
            assert!(lines[6].contains(" 0%"));
            assert!(lines[7].contains("brak pom"));
        }
        let lines = rows(&picture(&scene, 57, 8).canvas);
        assert!(lines[5].contains("codex") && !lines[5].contains("+1"));
    }

    /// Rows of one meter of this width and the picture.
    fn one_meter(w: usize, left: f64, time_left: Option<f64>) -> (Picture, Vec<String>) {
        let mut scene = fixture(0);
        let gauge = Gauge {
            label: "5h".into(),
            left: Some(left),
            time_left,
            renewal: "odnowa za 2h 10m".into(),
        };
        scene.meters.truncate(1);
        scene.meters[0].gauges = vec![gauge];
        let picture = picture(&scene, w, 8);
        let rows = rows(&picture.canvas);
        (picture, rows)
    }

    #[test]
    fn bars_show_what_is_left_of_the_limit_and_of_the_time() {
        const WEEK: f64 = 7.0 * 24.0;
        for (left, time, bar, want) in [
            // 4h 24m of 5 h, 6d 22h and 2d 3h of 7 days.
            (0.96, 264.0 / 300.0, 15, (14, 13)),
            (0.96, 264.0 / 300.0, 35, (33, 30)),
            (0.98, 166.0 / WEEK, 15, (14, 13)),
            (0.98, 166.0 / WEEK, 35, (34, 33)),
            (0.46, 51.0 / WEEK, 15, (6, 4)),
            (0.46, 51.0 / WEEK, 35, (16, 10)),
            // The start and the end of the window.
            (1.0, 1.0, 15, (15, 13)),
            (0.99, 1.0, 15, (14, 13)),
            (0.5, 1.0, 15, (7, 13)),
            (0.5, 1e-9, 15, (7, 1)),
            (0.0, 1.0, 15, (0, 13)),
            (0.0, 1e-9, 15, (0, 1)),
            (1.0, 1e-9, 15, (15, 1)),
            // Within a cell it looks even, further the side is visible.
            (0.57, 0.6, 15, (8, 9)),
            (0.63, 0.6, 15, (9, 9)),
            (0.74, 0.6, 15, (11, 9)),
            (0.46, 0.6, 15, (6, 9)),
            // A small rest is visible and never looks like enough.
            (0.001, 0.5, 15, (1, 7)),
            (0.01, 0.018, 15, (1, 1)),
            (0.01, 0.06, 15, (1, 1)),
            (0.02, 0.001, 15, (1, 1)),
            (0.97, 0.999, 5, (4, 3)),
        ] {
            let (fill, mark) = bar_parts(Some(left), Some(time), bar);
            assert_eq!((fill, mark.unwrap()), want, "{left} {time} {bar}");
        }
        assert_eq!(bar_parts(None, Some(0.5), 15), (0, Some(7)));
        assert_eq!(bar_parts(Some(0.999), None, 15), (14, None));
        for (bar, want) in [(0, 0), (1, 1), (2, 1), (4, 2)] {
            assert_eq!(bar_parts(Some(0.5), Some(0.5), bar), (want, None));
        }
    }

    #[test]
    fn fill_knows_only_the_limit_and_the_mark_only_the_time() {
        for bar in 5..=70 {
            for l in 0..=200 {
                let left = l as f64 / 200.0;
                let (own, _) = bar_parts(Some(left), None, bar);
                for t in 0..=200 {
                    let time = t as f64 / 200.0;
                    let (fill, mark) = bar_parts(Some(left), Some(time), bar);
                    let at = mark.unwrap();
                    let case = format!("{left} {time} {bar}: {fill} {at}");
                    assert_eq!(fill, own, "{case}");
                    assert_eq!(at, (t * bar / 200).clamp(1, bar - 2), "{case}");
                    // Both ends are free of the mark and tell nothing and everything.
                    assert_eq!(fill == 0, l == 0, "{case}");
                    assert_eq!(fill == bar, l == 200, "{case}");
                    // Never on the wrong side of the mark.
                    assert!(l >= t || fill <= at + 1, "{case}");
                    assert!(l <= t || fill >= at, "{case}");
                    // Three cells of difference always show.
                    if l > 0 && t * bar >= l * bar + 3 * 200 {
                        assert!(fill < at, "{case}");
                    }
                    if l * bar >= t * bar + 3 * 200 {
                        assert!(fill >= at + 2, "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn bars_only_shrink_while_the_limit_and_the_time_run_out() {
        const N: i32 = 1000;
        // The cells that show the fill and the place of the mark.
        let look = |left: f64, time: f64, bar| {
            let (fill, mark) = bar_parts(Some(left), Some(time), bar);
            let at = mark.unwrap();
            (fill - usize::from(at < fill), at)
        };
        let shrinks = |all: &[(usize, usize)]| {
            all.is_sorted_by(|a, b| a.0 >= b.0 && a.1 >= b.1 && a.1 - b.1 <= 1)
        };
        // The readings of the review.
        let all = [(50.2, 52.0), (50.0, 50.0), (49.8, 48.0), (49.6, 46.0)]
            .map(|(left, time)| look(left / 100.0, time / 100.0, 15));
        assert!(shrinks(&all), "{all:?}");
        for bar in 5..=70 {
            let of = |l: i32, t: i32| {
                let part = |n: i32| n.clamp(0, N) as f64 / N as f64;
                look(part(l), part(t), bar)
            };
            for fixed in (0..=N).step_by(50) {
                let all: Vec<_> = (0..=N).rev().map(|t| of(fixed, t)).collect();
                assert!(shrinks(&all), "time, {fixed} {bar}");
                assert_eq!((all[0].1, all[N as usize].1), (bar - 2, 1));
                let all: Vec<_> = (0..=N).rev().map(|l| of(l, fixed)).collect();
                assert!(shrinks(&all), "limit, {fixed} {bar}");
            }
            // Both, at the same and at different speeds.
            for (limit, time) in [(1, 1), (1, 2), (2, 1), (3, 2), (2, 3), (1, 10)] {
                for ahead in (-300..=300).step_by(20) {
                    let both = |n: i32| of(N + ahead - n * limit, N - n * time);
                    let all: Vec<_> = (0..=N).map(both).collect();
                    assert!(shrinks(&all), "both, {limit}:{time} {ahead} {bar}");
                }
            }
        }
    }

    #[test]
    fn alarm_follows_the_pace_and_without_it_the_rest() {
        use Alarm::{Calm, High, Warn};
        for (left, time, want) in [
            (96, 88, Calm),
            (46, 30, Calm),
            (12, 5, Calm),
            (1, 0, Calm),
            (88, 95, Warn),
            (57, 62, Warn),
            (15, 20, Warn),
            (3, 5, Warn),
            (12, 40, High),
            (40, 95, High),
            // One point, then half of the time.
            (59, 60, Calm),
            (58, 60, Warn),
            (30, 60, Warn),
            (29, 60, High),
            (1, 2, Calm),
            (1, 3, High),
            (0, 0, High),
            (0, 1, High),
            (0, 50, High),
        ] {
            let (left, time) = (left as f64 / 100.0, time as f64 / 100.0);
            assert_eq!(alarm(left, Some(time)), want, "{left} {time}");
        }
        assert_eq!(alarm(0.5899, Some(0.6)), Warn);
        assert_eq!(alarm(0.2999, Some(0.6)), High);
        // Exactly half is not less than half.
        for n in 1..=500 {
            // A measured percentage and a part of the window, as they are computed.
            let (left, time) = (n as f64 / 10.0 / 100.0, (2 * n) as f64 / 1000.0);
            assert_ne!(alarm(left, Some(time)), High, "{left} {time}");
        }
        // Without the time the number never reaches a limit before the rest does.
        for (left, number, want) in [
            (1.0, "100%", Calm),
            (0.999, "99%", Calm),
            (0.956, "96%", Calm),
            (0.5, "50%", Calm),
            (0.499, "49%", Warn),
            (0.206, "21%", Warn),
            (0.2, "20%", Warn),
            (0.199, "19%", High),
            (0.004, "1%", High),
            (0.0, "0%", High),
        ] {
            assert_eq!(alarm(left, None), want, "{left}");
            let (_, rows) = one_meter(47, left, None);
            assert!(rows[4].contains(&format!(" {number} │")), "{rows:?}");
        }
        // With it the number is only rounded.
        let (_, rows) = one_meter(47, 0.499, Some(0.3));
        assert!(rows[4].contains(" 50% │"), "{rows:?}");
        // With an unchanged limit time only calms it down.
        for l in 0..=200 {
            let all = (0..=2000).rev().map(|t| t as f64 / 2000.0);
            let all: Vec<_> = all.map(|t| alarm(l as f64 / 200.0, Some(t))).collect();
            assert!(all.is_sorted_by(|a, b| a >= b), "{l}");
        }
    }

    #[test]
    fn time_mark_leaves_the_rest_of_the_meter_alone() {
        // The fill and the percentage stay where they were.
        let (marked, text) = one_meter(47, 0.5, Some(0.2));
        let (plain, _) = one_meter(47, 0.5, None);
        assert!(text.iter().all(|row| !row.contains("odnowa")), "{text:?}");
        for x in (0..47).filter(|&x| x != 12) {
            assert_eq!(marked.canvas.row(4)[x], plain.canvas.row(4)[x], "{x}");
        }
        assert_eq!(marked.canvas.row(4)[12].ink, Ink::Mark);
        assert!(text[4].contains(" 50%"));
    }

    #[test]
    fn bar_without_a_time_mark_keeps_the_text_in_the_same_layout() {
        let (marked, a) = one_meter(47, 0.5, Some(0.5));
        let (plain, b) = one_meter(47, 0.5, None);
        assert!(!b[4].contains('┃') && b[6].contains("odnowa za 2h 10m"));
        assert_eq!(a.len(), b.len());
        for y in [0, 1, 2, 3, 5, 7] {
            assert_eq!(marked.canvas.row(y), plain.canvas.row(y));
        }
    }

    #[test]
    fn missing_measurement_is_judged_by_the_visible_bars() {
        let gauge = |label: &str, left, time_left, renewal: &str| Gauge {
            label: label.into(),
            left,
            time_left,
            renewal: renewal.into(),
        };
        let unknown = gauge("5h", None, None, "");
        let timed = gauge("7d", None, Some(0.5), "odnowa za 3d 12h");
        let untimed = gauge("7d", None, None, "odnowa za 3d 12h");
        let measured = gauge("7d", Some(0.5), None, "");
        // The last row of the meters in the lowest and in the usual frame.
        let notes = |gauges: [&Gauge; 2]| {
            let mut scene = fixture(5);
            scene.meters.truncate(1);
            scene.meters[0].gauges = gauges.map(Gauge::clone).into();
            [(8, 7), (24, 23)].map(|(h, y)| {
                let rows = rows(&picture(&scene, 80, h).canvas);
                // The lowest frame has only one bar.
                assert_eq!(rows[y - 2].contains('▬'), h == 24, "{rows:?}");
                rows[y].trim_matches(['╰', '─', '╯', ' ']).to_owned()
            })
        };
        let missing = "brak pomiaru";
        assert_eq!(notes([&unknown, &timed]), [missing, missing]);
        assert_eq!(notes([&unknown, &untimed]), [missing, "odnowa za 3d 12h"]);
        assert_eq!(notes([&unknown, &unknown]), [missing, missing]);
        assert_eq!(notes([&unknown, &measured]), [missing, ""]);
        assert_eq!(notes([&measured, &unknown]), ["", ""]);
    }

    #[test]
    fn time_mark_differs_from_both_parts_of_a_bar_in_every_palette() {
        let mut canvas = Canvas::new(3, 1);
        canvas.put(0, 0, "▬", Ink::Tone(20));
        canvas.put(1, 0, "┃", Ink::Mark);
        canvas.put(2, 0, "▬", Ink::Empty);
        for (depth, style, rail) in [
            (Depth::True, "\x1b[0;48;2;10;14;28;38;2;180;238;255m┃", '▬'),
            (Depth::Indexed, "\x1b[0;48;5;233;38;5;159m┃", '▬'),
            (Depth::Basic, "\x1b[0;1m┃", '─'),
            (Depth::Mono, "\x1b[0;1m┃", '─'),
        ] {
            let theme = Theme {
                pair: Pair::Mint,
                depth,
            };
            let out = theme.paint(None, &canvas);
            assert!(out.contains(style), "{out:?}");
            // Without colors the shape alone tells the fill from the rest.
            assert!(out.contains(&format!("m{rail}\x1b[0m")), "{out:?}");
        }
        // The high tones of this pair are as pale as the usual mark.
        for (depth, style) in [
            (Depth::True, "38;2;0;200;255m┃"),
            (Depth::Indexed, "38;5;45m┃"),
        ] {
            let pair = Pair::Ice;
            let out = Theme { pair, depth }.paint(None, &canvas);
            assert!(out.contains(style), "{out:?}");
        }
    }

    #[test]
    fn bar_and_number_show_the_alarm_in_every_palette() {
        let inks = |left: f64, time: Option<f64>| {
            let (picture, _) = one_meter(47, left, time);
            let row = picture.canvas.row(4);
            let bar: Vec<_> = (5..40).map(|x| row[x].ink).collect();
            (bar, row[44].ink)
        };
        let (full, number) = inks(1.0, None);
        assert_eq!((full[0], full[34]), (Ink::Tone(0), Ink::Tone(40)));
        assert_eq!(number, Ink::White);
        for (left, time, alarm) in [
            (0.46, 0.3, Alarm::Calm),
            (0.12, 0.05, Alarm::Calm),
            (0.01, 0.001, Alarm::Calm),
            (0.88, 0.95, Alarm::Warn),
            (0.15, 0.2, Alarm::Warn),
            (0.12, 0.4, Alarm::High),
        ] {
            let (bar, number) = inks(left, Some(time));
            let fill = bar
                .iter()
                .filter(|ink| !matches!(ink, Ink::Empty | Ink::Mark));
            assert!(fill.clone().count() > 0);
            let same = |ink: &Ink| match alarm {
                Alarm::Calm => matches!(ink, Ink::Tone(_)),
                Alarm::Warn => matches!(ink, Ink::Alert(10..=14)),
                Alarm::High => *ink == Ink::Alert(20),
            };
            assert!(fill.clone().all(same), "{left} {time}");
            assert!(same(&number) || (alarm, number) == (Alarm::Calm, Ink::White));
        }
        let (bar, number) = inks(0.0, None);
        assert!(bar.iter().all(|ink| *ink == Ink::Empty));
        assert_eq!(number, Ink::Fault);

        // The three colors differ from each other and from an empty cell.
        for pair in [Pair::Mint, Pair::Ice, Pair::Heather] {
            for depth in [Depth::True, Depth::Indexed, Depth::Basic] {
                let styles = [
                    bar_ink(Alarm::Calm, 0.0),
                    bar_ink(Alarm::Warn, 0.0),
                    bar_ink(Alarm::High, 0.0),
                    Ink::Empty,
                ]
                .map(|ink| {
                    let mut canvas = Canvas::new(1, 1);
                    canvas.put(0, 0, "▬", ink);
                    Theme { pair, depth }.paint(None, &canvas)
                });
                for (i, a) in styles.iter().enumerate() {
                    assert!(!styles[..i].contains(a), "{pair:?} {depth:?}");
                }
            }
        }
    }

    #[test]
    fn scrolling_keeps_urgent_cards_visible_while_there_is_room() {
        let mut scene = fixture(8);
        let mut look = Look::default();
        let top = picture(&scene, 44, 8);
        assert_eq!(top.max_scroll, 5);
        for scroll in 0..=top.max_scroll {
            look.scroll = scroll;
            let text = rows(&draw(&scene, &look, 44, 8).canvas).join("\n");
            assert!(text.contains("migracja") && text.contains("docs-api"));
        }
        for c in &mut scene.cards {
            c.state = State::Ask;
        }
        let end = rows(&draw(&scene, &look, 44, 8).canvas).join("\n");
        assert!(end.contains("wydanie") && end.contains("?5"));
    }

    #[test]
    fn missing_chart_says_why() {
        let mut scene = fixture(8);
        scene.cards[0].chart = Chart::Missing("narzędzia w tej turze: 28".into());
        for (w, h, shown) in [
            (203, 55, "narzędzia w tej turze: 28"),
            (80, 24, "narzędzia w tej turze: 28"),
            (60, 24, "narzędzia w tej turze: 28"),
            (50, 14, "b/d"),
            (44, 8, "b/d"),
        ] {
            let all = rows(&picture(&scene, w, h).canvas).join("\n");
            assert!(all.contains(shown), "{w}×{h}\n{all}");
        }
    }

    #[test]
    fn effort_without_a_setting_or_unknown() {
        let mut scene = fixture(1);
        scene.cards[0].steps = None;
        scene.cards[0].effort.clear();
        let top = |scene: &Scene, w| rows(&picture(scene, w, 24).canvas)[0].clone();
        assert!(top(&scene, 80).ends_with(" gpt-6.3-astra ────────╮"));
        scene.cards[0].steps = Some(0);
        scene.cards[0].effort = "nieustalony".into();
        assert!(top(&scene, 80).contains("gpt-6.3-astra nieustalony ▁▂▃▄▅"));
        scene.cards = vec![scene.cards[0].clone(); 8];
        let canvas = picture(&scene, 44, 12).canvas;
        assert_eq!(canvas.row(1)[41].ch, ' ');
    }

    #[test]
    fn caption_names_the_period_and_the_key() {
        locale();
        for w in [44, 59, 60, 71, 72, 79, 80, 203] {
            for (period, name) in Period::ALL {
                let look = Look {
                    period,
                    ..Look::default()
                };
                // A long note of the last card ends before the caption.
                let mut scene = fixture(1);
                scene.cards[0].note = "x".repeat(300);
                let canvas = draw(&scene, &look, w, 24).canvas;
                let y = (0..24)
                    .find(|&y| text(canvas.row(y)).contains("[t] "))
                    .unwrap();
                let row = canvas.row(y);
                let bright: String = row.iter().filter(|c| c.bold).map(|c| c.ch).collect();
                assert_eq!(bright.trim(), name.replace(' ', ""), "{w}");
                let line = text(row);
                assert_eq!(line.contains(" aktywność "), w >= 72);
                assert_eq!(line.contains(" mięta [k] ─╯"), w >= 80);
                let all = Period::ALL.iter().all(|(_, name)| line.contains(name));
                assert_eq!(all, w >= 60);
                assert!(line.contains("…  ") && line.ends_with(" ─╯"), "{line}");
            }
        }
    }

    fn full_chart(live: bool) -> Chart {
        Chart::Trail {
            trail: Trail {
                first: 0,
                step_ms: 500,
                levels: vec![[255; 2]; 200],
            },
            now: [255; 3],
            at_ms: 100_000,
            span_ms: 60_000,
            live,
        }
    }

    #[test]
    fn charts_start_in_one_column_and_stay_in_their_cards() {
        let mut scene = fixture(8);
        for card in &mut scene.cards {
            card.chart = full_chart(card.state == State::Work);
        }
        for (w, h) in [(203, 55), (120, 40), (80, 24), (60, 24), (50, 14), (44, 14)] {
            let canvas = picture(&scene, w, h).canvas;
            let mut starts = Vec::new();
            for y in 0..h {
                let full = |c: &Cell| c.ch == '⣿';
                let row = canvas.row(y);
                let Some(start) = row.iter().position(full) else {
                    continue;
                };
                let end = row.iter().rposition(full).unwrap();
                assert!(row[start..=end].iter().all(full), "{w}×{h}, row {y}");
                assert!(end - start >= 3 && end < w - 2);
                starts.push(start);
            }
            assert!(starts.len() >= 7 && starts.iter().all(|&x| x == starts[0]));
        }
    }

    /// Half of the team finished. The names are unique and short enough for every layout.
    fn crowd(count: usize) -> Scene {
        let rows = fixture(8).cards;
        let mut scene = fixture(0);
        for i in 0..count {
            let mut card = rows[i % 8].clone();
            card.name = format!("#{i:02}");
            card.parent = card.parent.map(|_| i - 1);
            if i % 8 < 3 || i % 8 == 7 {
                card.state = State::Done;
                card.verb = "gotowe".into();
                card.rested = Some(200 + 60 * i as u64);
                card.what = format!("{} temu", span(card.rested));
            }
            scene.cards.push(card);
        }
        scene
    }

    fn shown(scene: &Scene, picture: &Picture) -> Vec<usize> {
        let all = rows(&picture.canvas).join("\n");
        let cards = 0..scene.cards.len();
        cards
            .filter(|i| all.contains(&format!("#{i:02}")))
            .collect()
    }

    /// Everything that does not belong to a card or a chart.
    fn skeleton(canvas: &Canvas) -> String {
        let line = |c: char| ('─'..='╿').contains(&c) || c == '\n';
        let all = rows(canvas).join("\n");
        all.chars().map(|c| if line(c) { c } else { ' ' }).collect()
    }

    #[test]
    fn two_columns_never_tear_a_tree() {
        for count in 2..=40 {
            let scene = crowd(count);
            for h in [24, 40, 55] {
                let picture = picture(&scene, 203, h);
                let all = rows(&picture.canvas);
                let place = |i: usize| {
                    let name = format!(" #{i:02} ");
                    let find = |row: &String| row.find(&name).map(|at| cells(&row[..at]));
                    let y = all.iter().position(|row| find(row).is_some())?;
                    Some((find(&all[y])? >= 102, y))
                };
                let drawn = shown(&scene, &picture);
                let right = drawn.iter().any(|&i| place(i).unwrap().0);
                for &i in &drawn {
                    let Some(parent) = scene.cards[i].parent else {
                        continue;
                    };
                    let (side, y) = place(i).unwrap();
                    let (parent_side, parent_y) = place(parent).unwrap();
                    assert_eq!(side, parent_side, "{count}, {h}");
                    assert!(y > parent_y);
                }
                if h == 55 {
                    assert_eq!(right, count > 12, "{count}");
                    assert!(!right || drawn.len() > 30 || all[54].starts_with(['╰', ' ']));
                }
                let keys = all.iter().filter(|row| row.contains("[t]")).count();
                assert_eq!(keys, 1);
            }
        }
    }

    #[test]
    fn old_finished_trees_fold_when_the_room_is_short() {
        locale();
        let mut scene = crowd(12);
        let hidden = |scene: &Scene, w, h| {
            let picture = draw(scene, &Look::default(), w, h);
            let drawn = shown(scene, &picture);
            let hidden: Vec<_> = (0..12).filter(|i| !drawn.contains(i)).collect();
            let hint = format!("  +{} gotowe  [a]", hidden.len());
            let all = rows(&picture.canvas);
            let found = all.iter().any(|row| row.starts_with(&hint));
            assert_eq!(picture.folds, !hidden.is_empty());
            assert_eq!(found, picture.folds);
            hidden
        };
        assert_eq!(hidden(&scene, 203, 55), [0; 0]);
        // The tree of 0 and 1 finished 260 s ago.
        assert_eq!(hidden(&scene, 80, 24), [2, 7, 8, 9, 10]);
        // The oldest first, and no more than the cards need.
        assert_eq!(hidden(&scene, 120, 32), [8, 9, 10]);
        scene.cards[9].state = State::Work;
        scene.cards[9].rested = None;
        assert_eq!(hidden(&scene, 80, 24), [2, 7, 10]);
        // A question after the end of the turn.
        scene.cards[7].state = State::Ask;
        assert_eq!(hidden(&scene, 80, 24), [2, 10]);

        for card in &mut scene.cards {
            card.state = State::Done;
            card.rested = Some(1000);
        }
        scene.cards[3].rested = Some(400);
        for h in [12, 24] {
            let left = draw(&scene, &Look::default(), 80, h);
            assert!(shown(&scene, &left).contains(&3));
        }
        let look = Look {
            all: true,
            ..Look::default()
        };
        let all = draw(&scene, &look, 80, 24);
        assert!(all.folds && shown(&scene, &all).len() == 12);
        assert!(
            rows(&all.canvas)
                .iter()
                .any(|r| r.starts_with("  ukryj gotowe  [a]"))
        );
    }

    #[test]
    fn a_finished_agent_moves_the_layout_at_most_once() {
        locale();
        for count in [2, 5, 8, 12, 30] {
            for (w, h) in [(203, 55), (120, 40), (80, 24), (60, 20), (44, 24)] {
                for i in 0..count {
                    let mut scene = crowd(count);
                    for card in &mut scene.cards {
                        card.rested = card.rested.map(|_| 1_000_000);
                    }
                    let mut last = None;
                    let mut moves = 0;
                    for seconds in [0, 59, 60, 299, 300, 301, 600, 3600, 360_000] {
                        let card = &mut scene.cards[i];
                        card.state = State::Done;
                        card.note.clear();
                        card.rested = Some(seconds);
                        let canvas = draw(&scene, &Look::default(), w, h).canvas;
                        let next = Some(skeleton(&canvas));
                        moves += usize::from(last.is_some() && last != next);
                        assert!(moves == 0 || seconds >= OLD);
                        last = next;
                    }
                    assert!(moves <= 1, "{count} agents, {w}×{h}");
                }
            }
        }
    }

    #[test]
    fn work_never_moves_a_frame() {
        locale();
        for count in [1, 5, 8, 12, 30] {
            let old = crowd(count);
            let mut new = old.clone();
            for (i, card) in new.cards.iter_mut().enumerate() {
                if card.state == State::Work {
                    card.verb = ["pisze", "uruchamia", "przegląda", ""][i % 4].into();
                    card.what = ["", "bardzo długa ścieżka do pliku.rs", "x"][i % 3].into();
                }
                card.clock = [None, Some(3), Some(359_999)][i % 3];
                card.chart = Chart::Missing("wczytuję wykres".into());
            }
            for w in [44, 50, 60, 72, 80, 120, 150, 203] {
                for h in [8, 12, 20, 24, 40, 55] {
                    for all in [false, true] {
                        let look = Look {
                            all,
                            ..Look::default()
                        };
                        let [old, new] =
                            [&old, &new].map(|s| skeleton(&draw(s, &look, w, h).canvas));
                        assert!(old == new, "{count} agents, {w}×{h}\n{old}\n{new}");
                    }
                }
            }
        }
    }

    #[test]
    fn every_agent_can_be_reached() {
        locale();
        for count in [1, 5, 8, 12, 30] {
            for meters in [true, false] {
                let mut scene = crowd(count);
                if !meters {
                    scene.meters.clear();
                }
                for w in [44, 60, 80, 149, 150, 203] {
                    for h in [8, 11, 12, 24, 40, 55] {
                        for all in [false, true] {
                            let mut look = Look {
                                all,
                                ..Look::default()
                            };
                            let mut seen = Vec::new();
                            loop {
                                let picture = draw(&scene, &look, w, h);
                                seen.extend(shown(&scene, &picture));
                                if look.scroll == picture.max_scroll {
                                    break;
                                }
                                look.scroll += 1;
                            }
                            for (i, card) in scene.cards.iter().enumerate() {
                                let may_hide = !all && h >= 12 && card.rested >= Some(OLD);
                                assert!(
                                    seen.contains(&i) || may_hide,
                                    "{i} of {count}, {w}×{h}, all: {all}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn more_questions_than_rows_scroll_and_are_counted() {
        locale();
        let mut scene = crowd(30);
        for (i, card) in scene.cards.iter_mut().enumerate() {
            let ask = i % 4 == 1 && i < 32;
            card.state = if ask { State::Ask } else { State::Work };
            card.rested = None;
        }
        let mut look = Look::default();
        let top = draw(&scene, &look, 80, 12);
        assert_eq!((top.max_scroll, shown(&scene, &top).len()), (23, 7));
        assert!(rows(&top.canvas)[8].contains(" +23 ?1 ↑↓ "));
        assert_eq!(shown(&scene, &top), [1, 5, 9, 13, 17, 21, 25]);
        look.scroll = 1;
        let next = draw(&scene, &look, 80, 12);
        assert_eq!(shown(&scene, &next), [5, 9, 13, 17, 21, 25, 29]);
    }

    #[test]
    fn times_and_wrapping() {
        for (seconds, want) in [
            (0, "0s"),
            (59, "59s"),
            (60, "1m"),
            (3599, "59m"),
            (3600, "1h00"),
            (359_999, "99h59"),
            (360_000, "4d"),
            (999 * 86_400 + 86_399, "999d"),
            (1000 * 86_400, "999d+"),
            (u64::MAX, "999d+"),
        ] {
            let out = span(Some(seconds));
            assert_eq!(out, want);
            assert!(cells(&out) <= 5, "{seconds}: {out}");
        }
        assert_eq!(span(None), "—");
        assert_eq!(wrap("a b c", 3, 3, 2), ["a b", "c"]);
        assert_eq!(wrap("raz dwa trzy", 5, 5, 2), ["raz", "dwa …"]);
        assert_eq!(wrap("", 5, 5, 2), [""]);
    }

    #[test]
    fn long_question_words_move_or_split_by_cell() {
        locale();
        assert_eq!(
            wrap("Zaakceptować zmianę?", 6, 30, 2),
            ["", "Zaakceptować zmianę?"]
        );
        let path = "src/team/monitor/ui/cards.rs";
        assert_eq!(wrap(path, 6, 40, 2), ["", path]);
        assert_eq!(wrap(path, 6, 12, 3).concat(), path);
        assert_eq!(
            wrap("日本語の質問です", 5, 6, 3),
            ["日本", "語の質", "問です"]
        );
        assert_eq!(wrap("az\u{307}bcdef", 2, 3, 3), ["az\u{307}", "bcd", "ef"]);
        assert_eq!(wrap("abcdefgh", 3, 4, 2), ["abc", "def…"]);
    }

    #[test]
    fn question_keeps_a_gap_before_a_five_cell_clock() {
        let mut scene = fixture(5);
        scene.cards[3].what = "Czy zmienić nazwę h".into();
        scene.cards[3].clock = Some(36_000);
        let lines = rows(&picture(&scene, 80, 24).canvas);
        assert!(
            lines[13].contains("Czy zmienić nazwę  10h00"),
            "{}",
            lines[13]
        );
        assert!(lines[14].starts_with("│ h "));
    }

    #[test]
    fn chart_uses_every_row_above_the_first_wide_question_line() {
        let mut scene = fixture(1);
        let card = &mut scene.cards[0];
        card.state = State::Ask;
        card.chart = full_chart(false);
        let path = "a".repeat(70);
        card.what = format!("Czy zaakceptować zmianę w pliku {path}?");
        let lines = rows(&picture(&scene, 80, 24).canvas);
        assert!(lines[1].contains('⣿') && lines[2].contains('⣿'));
        assert!(lines[2].contains("zmianę w pliku"));
        assert!(lines[3].contains(&path) && !lines[3].contains('⣿'));
    }

    #[test]
    fn question_continues_below_the_clock_and_chart() {
        let mut scene = fixture(5);
        let question = "Czy zmienić nazwę modul3.md na modul3_poprawiony.md?";
        scene.cards[3].what = question.into();
        scene.cards[3].chart = full_chart(false);
        let lines = rows(&picture(&scene, 80, 24).canvas);
        assert!(lines[13].contains("16m  ⣿"), "{}", lines[13]);
        assert!(lines[13].contains("Czy zmienić nazwę"));
        assert!(
            lines[14].contains("modul3.md na modul3_poprawiony.md?"),
            "{}",
            lines[14]
        );
        assert!(
            rows(&picture(&scene, 60, 20).canvas)
                .join("\n")
                .contains(question)
        );
    }

    #[test]
    fn extreme_clock_never_overwrites_activity_text() {
        let mut scene = fixture(5);
        scene.cards[0].clock = Some(u64::MAX);
        scene.cards[0].verb = "szuka".into();
        scene.cards[0].what = "w quota.rs".into();
        for (w, h, snippet) in [(80, 24, "szuka"), (60, 20, "w quota.rs"), (44, 8, "w qu…")] {
            let lines = rows(&picture(&scene, w, h).canvas);
            assert!(
                lines[1].contains(snippet) && lines[1].contains("999d+"),
                "{w}×{h}: {}",
                lines[1]
            );
        }
    }

    #[test]
    fn narrow_all_view_keeps_deep_agent_names_distinct() {
        let mut scene = fixture(0);
        let template = fixture(1).cards.remove(0);
        for (name, parent, depth) in [
            ("#abcd root", None, 0),
            ("#abcd mid", Some(0), 1),
            ("#abcd alpha", Some(1), 2),
            ("#abcd beta", Some(1), 2),
            ("#abcd gamma", Some(1), 2),
        ] {
            scene.cards.push(Card {
                name: name.into(),
                parent,
                depth,
                ..template.clone()
            });
        }
        let mut look = Look::default();
        let mut seen = Vec::new();
        loop {
            let pic = draw(&scene, &look, 44, 8);
            let lines = rows(&pic.canvas);
            for line in &lines {
                assert_eq!(cells(line), 44, "{line}");
            }
            seen.extend(lines);
            if look.scroll == pic.max_scroll {
                break;
            }
            look.scroll += 1;
        }
        let joined = seen.join("\n");
        assert!(joined.contains("#abcd root"), "{joined}");
        for distinct in ["mid", "alpha", "beta", "gamma"] {
            assert!(joined.contains(distinct), "missing {distinct}:\n{joined}");
        }
    }

    #[test]
    fn nothing_leaves_the_window() {
        let names = [
            "agent",
            "bardzo-długa-nazwa-agenta-która-nigdzie-się-nie-mieści",
            "日本語のエージェント名前",
            "z\u{307}o\u{301}łw",
            "\x1b[2J\u{202e}zły",
        ];
        let states = [
            State::Work,
            State::Wait,
            State::Ask,
            State::Fault,
            State::Done,
            State::Rest,
        ];
        locale();
        let theme = Theme {
            pair: Pair::Mint,
            depth: Depth::True,
        };
        for count in [0, 1, 2, 5, 8, 13, 30] {
            let mut scene = fixture(0);
            scene.message = names[2].repeat(20);
            for i in 0..count {
                let name = names[i % names.len()];
                let depth = i % 6;
                scene.cards.push(Card {
                    name: name.into(),
                    model: names[(i + 1) % names.len()].into(),
                    effort: ["high", "", "nieustalony"][i % 3].into(),
                    steps: [Some(3), None, Some(0), Some(9)][i % 4],
                    state: states[i % states.len()],
                    what: name.repeat(i % 4),
                    note: names[(i + 2) % names.len()].into(),
                    extra: name.into(),
                    clock: [None, Some(359_999), Some(5)][i % 3],
                    parent: (depth > 0).then(|| i - 1),
                    depth,
                    awaited: i % 4 == 1,
                    chart: Chart::Missing(name.into()),
                    rested: (i % 12 > 5).then_some(1000),
                    ..fixture(1).cards[0].clone()
                });
            }
            let known = fixture(0).meters;
            for meters in [0, 1, 3, 6] {
                scene.meters = known.iter().cycle().take(meters).cloned().collect();
                if let Some(meter) = scene.meters.last_mut() {
                    meter.name = names[2].into();
                    meter.gauges[0].left = None;
                    meter.gauges.truncate(1);
                }
                let widths = [59, 60, 65, 66, 71, 72, 79, 80, 120, 149, 150, 203];
                for w in (44..=50).chain(widths) {
                    for h in [8, 9, 12, 14, 24, 55] {
                        for (all, scroll) in [(false, 0), (true, 7)] {
                            let look = Look {
                                all,
                                scroll,
                                ..Look::default()
                            };
                            let picture = draw(&scene, &look, w, h);
                            for (y, row) in rows(&picture.canvas).iter().enumerate() {
                                assert_eq!(cells(row), w, "{count} × {meters}, {w}×{h}, row {y}");
                            }
                            let out = theme.paint(None, &picture.canvas);
                            assert!(!out.contains('\0') && !out.contains('\u{202e}'));
                        }
                    }
                }
            }
        }
        for (w, h) in [(0, 0), (1, 1), (43, 24), (80, 7)] {
            picture(&fixture(3), w, h);
        }
    }
}
