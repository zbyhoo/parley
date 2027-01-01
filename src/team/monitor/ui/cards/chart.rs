//! Activity in braille dots. Height: how much the agent does. Right edge: now.
use super::canvas::{Canvas, Ink};
use super::{Area, Trail};

/// The level of a turn in which nothing happens: one dot.
const FLOOR: f64 = 0.05;
/// Bits of the left and right dots, from the bottom.
const DOTS: [[u32; 4]; 2] = [[0x40, 0x04, 0x02, 0x01], [0x80, 0x20, 0x10, 0x08]];

fn dots(level: f64, top: usize) -> usize {
    if level.is_nan() || level < 0.04 {
        return 0;
    }
    let share = ((level - FLOOR) / (1.0 - FLOOR)).max(0.0);
    (1 + (share * (top - 1) as f64 + 0.5) as usize).min(top)
}

/// The level between two times. Peaks count as much as the mean, so short bursts stay visible.
fn value(trail: &Trail, at: f64, from: f64, to: f64) -> f64 {
    let (first, step) = (trail.first as f64, trail.step_ms as f64);
    let count = trail.levels.len() as f64;
    let bin = |i: f64| {
        // A bin that has not begun yet is unknown, not empty.
        let early = i == count && (first + i) * step >= at;
        let i = if early { i - 1.0 } else { i };
        let known = i >= 0.0 && i < count;
        let [mean, peak] = if known {
            trail.levels[i as usize]
        } else {
            [0, 0]
        };
        (f64::from(mean), f64::from(peak))
    };
    if to - from < step {
        let x = (from + to) / 2.0 / step - first - 0.5;
        let (i, share) = (x.floor(), x - x.floor());
        let level = |i| (bin(i).0 + bin(i).1) / 2.0 / 255.0;
        return level(i) * (1.0 - share) + level(i + 1.0) * share;
    }
    // With a huge `first` the difference after the subtraction would be zero.
    let bins = (to - from) / step;
    let (from, to) = (from / step - first, to / step - first);
    let (mut sum, mut peak) = (0.0, 0.0_f64);
    let mut i = from.floor().max(0.0);
    while i < to.min(count) {
        let (mean, high) = bin(i);
        let part = to.min(i + 1.0) - from.max(i);
        sum += mean * part;
        if part > 0.01 {
            peak = peak.max(high);
        }
        i += 1.0;
    }
    (sum / bins + peak) / 2.0 / 255.0
}

/// `n` levels that end now. Their limits are fixed in time, so the picture only moves left.
pub(super) fn series(trail: &Trail, now: [u8; 3], at_ms: u64, span_ms: u64, n: usize) -> Vec<f64> {
    if trail.step_ms == 0 || trail.levels.is_empty() || span_ms == 0 || n < 2 {
        return Vec::new();
    }
    let (at, step) = (at_ms as f64, span_ms as f64 / n as f64);
    let first = (at / step).floor() - n as f64 + 1.0;
    let raw: Vec<_> = (0..n)
        .map(|i| first + i as f64)
        .map(|i| value(trail, at, i * step, at.min((i + 1.0) * step)))
        .collect();
    let smooth = raw.windows(3).map(|v| (v[0] + 2.0 * v[1] + v[2]) / 4.0);
    let edge = now.iter().map(|&v| f64::from(v) / 255.0).sum::<f64>() / 3.0;
    let past = raw[..1].iter().copied().chain(smooth).take(n - 2);
    past.chain([edge; 2]).collect()
}

/// `levels`: two for each column of the area. The color depends on the height, never on the age.
pub(super) fn draw(canvas: &mut Canvas, area: Area, levels: &[f64], live: bool) {
    let Area { x, y, w, h } = area;
    if h == 0 {
        return;
    }
    let top = h * 4;
    for (column, pair) in levels.as_chunks::<2>().0.iter().take(w).enumerate() {
        let heights = [dots(pair[0], top), dots(pair[1], top)];
        let high = heights[0].max(heights[1]);
        for row in 0..h {
            let base = (h - 1 - row) * 4;
            if high <= base {
                continue;
            }
            let mut bits = 0;
            for (side, height) in DOTS.iter().zip(heights) {
                for bit in side.iter().take(height.saturating_sub(base)) {
                    bits |= bit;
                }
            }
            let k = if row == 0 {
                1.1 * pair[0].max(pair[1])
            } else {
                (base as f64 + (high - base).min(4) as f64 / 2.0) / top as f64
            };
            let ink = if live {
                Ink::Tone(((k - 0.1) / 0.8 * 40.0).round().clamp(0.0, 40.0) as u8)
            } else {
                Ink::Still((k * 10.0).round().clamp(0.0, 10.0) as u8)
            };
            let glyph = char::from_u32(0x2800 + bits).unwrap_or(' ');
            canvas.put(x + column, y + row, glyph.encode_utf8(&mut [0; 4]), ink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::canvas::locale;
    use super::*;

    const START: u64 = 1_800_000_000_000;

    /// What an agent does in 100 ms: points, a running turn, an open command.
    type Tick = (f64, bool, bool);

    /// The measure of Appendix C of the plan, a level for each half second.
    fn levels(seconds: u64, act: impl Fn(u64) -> Tick) -> Vec<u8> {
        let (mut load, mut points, mut out) = (0.0, 0.0_f64, Vec::new());
        for i in 0..seconds * 10 {
            let (more, running, open) = act(i);
            points += more;
            if (i + 1) % 5 > 0 {
                continue;
            }
            load = load * if running { 0.6 } else { 0.1 } + points.min(2.5);
            points = 0.0;
            let level = 1.0 - f64::exp(-f64::powf(load, 0.6));
            let level = match (running, open) {
                (true, true) => level.max(0.27),
                (true, false) => level.max(FLOOR),
                _ if level > 0.04 => level,
                _ => 0.0,
            };
            out.push((level * 255.0 + 0.5) as u8);
        }
        out
    }

    fn trail(levels: &[u8], size: usize) -> Trail {
        let bins = levels.chunks(size).map(|bin| {
            let sum: usize = bin.iter().map(|&v| usize::from(v)).sum();
            let mean = (sum + bin.len() / 2) / bin.len();
            [mean as u8, bin.iter().copied().max().unwrap()]
        });
        Trail {
            first: (START / 500 + 1) / size as u64,
            step_ms: 500 * size as u64,
            levels: bins.collect(),
        }
    }

    fn tail(levels: &[u8]) -> [u8; 3] {
        levels[levels.len() - 3..].try_into().unwrap()
    }

    fn minute(levels: &[u8], n: usize) -> Vec<f64> {
        let at = START + levels.len() as u64 * 500;
        series(&trail(levels, 1), tail(levels), at, 60_000, n)
    }

    fn paint(levels: &[f64], h: usize, live: bool) -> Canvas {
        locale();
        let w = levels.len() / 2;
        let mut canvas = Canvas::new(w, h);
        draw(&mut canvas, Area { x: 0, y: 0, w, h }, levels, live);
        canvas
    }

    fn text(canvas: &Canvas) -> String {
        let blank = |ch| if ch == ' ' { '⠀' } else { ch };
        let row = |y| {
            canvas
                .row(y)
                .iter()
                .map(|c| blank(c.ch))
                .collect::<String>()
        };
        let rows: Vec<_> = (0..canvas.height()).map(row).collect();
        rows.join("\n")
    }

    fn every(period: u64, from: u64, points: f64) -> impl Fn(u64) -> f64 {
        move |i| {
            if i >= from && (i - from).is_multiple_of(period) {
                points
            } else {
                0.0
            }
        }
    }

    #[test]
    fn masks_of_the_plan() {
        let tool = every(100, 0, 1.0);
        let (call, message) = (every(80, 0, 1.0), every(300, 150, 800.0 / 250.0));
        let second = every(10, 0, 1.0);
        let last = |i| if i == 600 { 6.0 } else { 0.0 };
        for (levels, want) in [
            (
                levels(70, |i| (tool(i), true, false)),
                "\
⡀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀
⣿⣦⣄⣀⣀⣀⣼⣷⣦⣀⣀⣀⣠⣾⣷⣤⣀⣀⣀⣠⣿⣦⣄⣀⣀⣀⣼⣷⣦⣀⣀⣀⣠⣾⣷⣤⣀⣀⣀⣀",
            ),
            (
                levels(70, |i| (call(i) + message(i), true, false)),
                "\
⠀⠀⠀⢠⣄⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢠⡀⣀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀
⣤⣀⣠⣿⣿⣷⣤⣀⣠⣾⣷⣤⣀⣀⣼⣷⣦⣀⣀⣠⣿⣦⣤⣿⣿⣿⣷⣤⣀⣀⣼⣷⣦⣀⣀⣠⣿⣦⣄⣀",
            ),
            (
                levels(70, |i| match i {
                    0..600 => (second(i), true, false),
                    _ => (0.0, false, false),
                }),
                "\
⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⣤⠀⠀⠀⠀⠀⠀⠀
⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣧⡀⠀⠀⠀⠀⠀",
            ),
            (
                levels(70, |i| (last(i), i < 600, false)),
                "\
⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀
⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣠⣿⡄⠀⠀⠀⠀⠀",
            ),
        ] {
            let got = text(&paint(&minute(&levels, 80), 2, true));
            assert_eq!(got, want, "\n{got}");
        }
    }

    #[test]
    fn hard_work_stands_above_a_command_and_a_command_above_thinking() {
        let thinking = levels(20, |_| (0.0, true, false));
        let command = levels(20, |_| (0.0, true, true));
        let writing = levels(20, |_| (5.0 / 250.0, true, false));
        for (h, want) in [(1, [1, 2, 2]), (2, [1, 3, 3]), (5, [1, 5, 7])] {
            let last = |levels: &[u8]| dots(*minute(levels, 80).last().unwrap(), h * 4);
            let got = [&thinking, &command, &writing].map(|levels| last(levels));
            assert_eq!(got, want, "{h} rows");
        }
    }

    #[test]
    fn height_grows_without_jumps() {
        for h in 1..=5 {
            let heights: Vec<_> = (0..=255)
                .map(|v| dots(f64::from(v) / 255.0, h * 4))
                .collect();
            assert!(heights.windows(2).all(|v| v[1] == v[0] || v[1] == v[0] + 1));
            assert_eq!((heights[0], heights[255]), (0, h * 4));
        }
    }

    #[test]
    fn color_follows_the_height() {
        let wave: Vec<_> = (0..160).map(|i| f64::from(i) / 159.0).collect();
        for h in 1..=5 {
            let canvas = paint(&wave, h, true);
            let tones = |x: usize| {
                let rows = (0..h).rev().map(move |y| canvas.row(y)[x]);
                let rows = rows.filter(|c| c.ch != ' ').collect::<Vec<_>>();
                rows.into_iter().map(|c| match c.ink {
                    Ink::Tone(i) => i,
                    ink => panic!("{ink:?}"),
                })
            };
            let full: Vec<_> = tones(79).collect();
            assert!(
                full.is_sorted() && full.len() == h && full[h - 1] == 40,
                "{full:?}"
            );

            let still = paint(&wave, h, false);
            let cells = (0..h).flat_map(|y| still.row(y)).filter(|c| c.ch != ' ');
            assert!(
                cells
                    .map(|c| c.ink)
                    .all(|ink| matches!(ink, Ink::Still(0..=10)))
            );
        }
        // Equal height, equal color: age does not matter.
        let canvas = paint(&[0.5; 80], 5, true);
        for y in 0..5 {
            assert!(canvas.row(y).iter().all(|c| c == &canvas.row(y)[0]));
        }
    }

    #[test]
    fn rare_tools_stay_visible_in_half_an_hour() {
        let tool = every(100, 0, 1.0);
        let levels = levels(1800, |i| (tool(i), true, false));
        let at = START + 1_800_000;
        let line = series(&trail(&levels, 10), tail(&levels), at, 1_800_000, 90);
        assert!(line[1..88].iter().all(|&v| dots(v, 8) >= 3), "{line:?}");
    }

    #[test]
    fn nothing_after_the_end_of_work() {
        let work = levels(40, |i| (every(10, 0, 1.0)(i), true, false));
        // The server is gone or its bins say zero: blank either way.
        let (mut rest, short) = (work.clone(), trail(&work, 1));
        rest.extend([0; 40]);
        for trail in [short, trail(&rest, 1)] {
            let line = series(&trail, [0; 3], START + 60_000, 60_000, 80);
            assert!(line[56..].iter().all(|&v| v == 0.0), "{line:?}");
            assert!(line[10] > 0.4);
        }
    }

    #[test]
    fn moves_left_without_flicker() {
        let act = |i: u64| {
            let busy = i % 400 < 220;
            let points = if busy { every(7, 0, 0.3)(i) } else { 0.0 };
            (points, true, i % 400 >= 300)
        };
        let all = levels(900, act);
        for (size, span, n) in [(1, 60_000, 302), (1, 60_000, 92), (2, 300_000, 92)] {
            let step = span as f64 / n as f64;
            let mut old: Option<(u64, Vec<usize>)> = None;
            for end in 1300..1500 {
                let (levels, at) = (&all[..end], START + end as u64 * 500 + 120);
                let line = series(&trail(levels, size), tail(levels), at, span, n);
                let line: Vec<_> = line.iter().map(|&v| dots(v, 20)).collect();
                let place = (at as f64 / step) as u64;
                if let Some((was, old)) = old {
                    let moved = (place - was) as usize;
                    // The last second settles; the left end has no older neighbour.
                    let settled = n - 4 - (1000.0 / step) as usize;
                    assert_eq!(line[1..settled - moved], old[1 + moved..settled]);
                }
                old = Some((place, line));
            }
        }
    }

    #[test]
    fn even_work_is_even_up_to_the_edge() {
        let full = trail(&[200; 200], 1);
        for ms in (0..500).step_by(20) {
            let at = START + 100_000 + ms;
            let line = series(&full, [200; 3], at, 60_000, 302);
            let even = line.iter().all(|v| (v - 200.0 / 255.0).abs() < 1e-9);
            assert!(even, "{ms}: {line:?}");
        }
    }

    #[test]
    fn broken_data_draw_nothing() {
        let good = trail(&[200; 50], 1);
        let at = START + 25_000;
        let broken = Trail {
            step_ms: 0,
            ..good.clone()
        };
        for (trail, span, n) in [
            (&broken, 60_000, 80),
            (&Trail::default(), 60_000, 80),
            (&good, 0, 80),
            (&good, 60_000, 0),
        ] {
            assert!(series(trail, [200; 3], at, span, n).is_empty());
        }
        let far = Trail {
            first: u64::MAX,
            step_ms: u64::MAX,
            ..good.clone()
        };
        let late = Trail {
            first: u64::MAX,
            ..good.clone()
        };
        for (trail, at) in [(&far, at), (&late, at), (&good, 0), (&good, u64::MAX)] {
            for span in [1000, 60_000, 1_800_000] {
                let line = series(trail, [0; 3], at, span, 80);
                assert!(line.iter().all(|v| (0.0..=1.0).contains(v)), "{line:?}");
            }
        }
        assert_eq!(dots(f64::NAN, 8), 0);
        let area = |h| Area {
            x: 0,
            y: 0,
            w: 4,
            h,
        };
        let mut canvas = Canvas::new(4, 1);
        let empty = canvas.clone();
        draw(&mut canvas, area(0), &[1.0; 8], true);
        assert!(canvas == empty);
    }
}
