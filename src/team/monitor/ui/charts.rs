//! Three aligned traces. A gap in CLI usage reports is not a measured zero.
use super::super::{SAMPLE_SECONDS, Sample};
use super::line::{ACCENT, Line, OK, WARN, panel};
use super::{BOLD, DIM, Entry, fit};
use crate::team::journal::TurnStats;

impl TurnStats {
    fn rate(self) -> Option<f64> {
        self.output
            .filter(|_| self.ms > 0)
            .map(|n| n as f64 * 1000.0 / self.ms as f64)
    }
}

fn intervals(j: &Entry, t: u64, n: usize) -> Vec<TurnStats> {
    let a = &j.activity;
    let end = a.end.unwrap_or(t) / SAMPLE_SECONDS;
    let mut points = vec![TurnStats::default(); n];
    let mut prev = Sample::default();
    for &s in &a.samples {
        if let Some(age) = end.checked_sub(s.bucket).filter(|age| *age < n as u64) {
            let p = &mut points[n - 1 - age as usize];
            p.tools = Some(s.tools.saturating_sub(prev.tools) as u64);
            // CLI summaries may revise partial counts downwards.
            if s.report_ms != prev.report_ms || s.total != prev.total || s.output != prev.output {
                p.total = s.total.checked_sub(prev.total);
                p.output = s.output.checked_sub(prev.output);
                p.ms = s.report_ms.saturating_sub(prev.report_ms);
            }
        }
        prev = s;
    }
    points
}

fn compact(value: Option<f64>, rate: bool) -> String {
    match value {
        None => "—".into(),
        Some(v) if v >= 1e9 => format!("{:.1}G", v / 1e9),
        Some(v) if v >= 1e6 => format!("{:.1}M", v / 1e6),
        Some(v) if v >= 1e5 => format!("{}k", v as u64 / 1000),
        Some(v) if rate => format!("{v:.1}"),
        Some(v) => format!("{v:.0}"),
    }
}

fn bars(values: &[Option<f64>], width: usize, height: usize, turns: bool) -> Vec<String> {
    // A single report occupies a single bar even in a very wide terminal.
    let occupied = if turns {
        (width / values.len()).min(5) * values.len()
    } else {
        width
    };
    let peak = values.iter().flatten().copied().fold(0.0, f64::max);
    let mut rows = vec![" ".repeat(width - occupied); height];
    let levels = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    for (i, &v) in values.iter().enumerate() {
        let units = match v {
            Some(x) if x > 0.0 => ((x / peak * (height * 8) as f64).round() as usize).max(1),
            _ => 0,
        };
        let span = (i + 1) * occupied / values.len() - i * occupied / values.len();
        let gap = usize::from(turns && span >= 2);
        for (r, row) in rows.iter_mut().rev().enumerate() {
            let ch = match v {
                None if r == 0 && turns => '×',
                None if r == 0 && (values.len() - 1 - i).is_multiple_of(6) => '·',
                Some(0.0) if r == 0 => '─',
                _ => levels[units.saturating_sub(8 * r).min(8)],
            };
            if ch == '×' {
                row.extend(std::iter::repeat_n(' ', span - gap - 1));
                row.push(ch);
            } else {
                row.extend(std::iter::repeat_n(ch, span - gap));
            }
            if gap > 0 {
                row.push(' ');
            }
        }
    }
    rows
}

fn has_clock(j: &Entry) -> bool {
    let a = &j.activity;
    !a.samples.is_empty() || (j.running() && a.usage.is_none() && a.tools == 0)
}

fn latest(j: &Entry, t: u64) -> TurnStats {
    let a = &j.activity;
    TurnStats {
        ms: j.info["duration_ms"]
            .as_u64()
            .filter(|_| !j.running())
            .or_else(|| a.samples.back().map(|s| s.report_ms))
            .unwrap_or_else(|| a.end.unwrap_or(t).saturating_sub(a.start) * 1000),
        total: a.usage.map(|u| u.total),
        output: a.usage.map(|u| u.output),
        tools: Some(a.tools.into()),
    }
}

fn series(j: &Entry, t: u64, width: usize, turns: bool) -> Vec<TurnStats> {
    if !turns {
        return intervals(j, t, width.min(60));
    }
    let history = &j.activity.turns;
    let append = j.running() || history.is_empty();
    let skip = (history.len() + usize::from(append)).saturating_sub(width);
    history
        .iter()
        .skip(skip)
        .copied()
        .chain(append.then(|| latest(j, t)))
        .collect()
}

pub(super) fn actions(j: &Entry, t: u64, by_turn: bool) -> String {
    if j.activity.turns.is_empty() && j.activity.samples.is_empty() && j.activity.tools == 0 {
        return "          ".to_owned();
    }
    let turns = by_turn || !has_clock(j);
    let points = series(j, t, 10, turns);
    let tools = points
        .iter()
        .map(|p| p.tools.map(|n| n as f64))
        .collect::<Vec<_>>();
    let strip = bars(&tools, tools.len(), 1, false).pop().unwrap();
    format!("{strip:>10}")
}

pub(super) fn draw(j: &Entry, w: usize, h: usize, t: u64, by_turn: bool) -> Vec<Line> {
    let width = w - 4 - 12 - 8;
    let rows = (h - 2) / 3;
    let turns = by_turn || !has_clock(j);
    let points = series(j, t, width, turns);
    let (title, tag, summary) = if turns {
        let tag = if !has_clock(j) {
            "ostatnia"
        } else if w < 48 {
            "w czas"
        } else {
            "w czas    ostatnia"
        };
        (
            format!("Tury · {}", points.len()),
            tag,
            *points.last().unwrap(),
        )
    } else {
        let tag = if w < 44 {
            "w tury"
        } else {
            "w tury    cała tura"
        };
        (
            format!(
                "Co {SAMPLE_SECONDS} s · {} s",
                points.len() as u64 * SAMPLE_SECONDS
            ),
            tag,
            latest(j, t),
        )
    };
    let mut body = Vec::new();
    let metrics = |p: &TurnStats| {
        [
            p.total.map(|v| v as f64),
            p.rate(),
            p.tools.map(|v| v as f64),
        ]
    };
    for (i, (name, style)) in [("Tokeny", ACCENT), ("Wyj. tok/s", OK), ("Narzędzia", WARN)]
        .into_iter()
        .enumerate()
    {
        let values = points.iter().map(|p| metrics(p)[i]).collect::<Vec<_>>();
        let value = compact(metrics(&summary)[i], i == 1);
        let empty = !turns && i != 2 && values.iter().all(Option::is_none);
        for (r, graph) in bars(&values, width, rows, turns).into_iter().enumerate() {
            let base = r == rows - 1;
            let mut line = Line::new(DIM, fit(if base { name } else { "" }, 11));
            line.put(DIM, "│");
            if base && empty {
                let reason = if j.running() && j.activity.usage.is_none() {
                    "czekam na CLI"
                } else {
                    "brak w oknie"
                };
                line.put(DIM, fit(reason, width));
            } else {
                line.put(style, graph);
            }
            if base {
                line.right(w - 4, BOLD, &value);
            } else if r == 0 {
                let peak = values.iter().flatten().copied().reduce(f64::max);
                if peak.is_some() {
                    line.right(w - 4, DIM, &format!("↑{}", compact(peak, i == 1)));
                }
            }
            body.push(line);
        }
    }
    panel(w, h, &title, (DIM, tag), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::{Usage, monitor::Activity};
    use serde_json::json;

    fn worker() -> Entry {
        let mut activity = Activity::new("test");
        activity.started_ms = 100_000;
        activity.start = 100;
        Entry {
            info: json!({"status":"running"}),
            activity,
            usage: None,
        }
    }

    fn report(j: &mut Entry, at: u64, total: u64, output: u64) {
        j.activity.usage = Some(Usage {
            total,
            output,
            ..Usage::default()
        });
        j.activity.sample_at(at * 1000, true);
    }

    #[test]
    fn intervals_merge_snapshots_and_measure_speed_between_usage_reports() {
        let mut j = worker();
        report(&mut j, 101, 80, 10);
        report(&mut j, 104, 100, 20);
        j.activity.tools = 2;
        j.activity.sample_at(109000, false);
        report(&mut j, 119, 190, 50);
        j.activity = serde_json::from_value(serde_json::to_value(&j.activity).unwrap()).unwrap();
        let data = intervals(&j, 119, 4);
        assert_eq!(data[0].total, Some(100));
        assert_eq!(data[0].rate(), Some(5.0));
        assert_eq!(data[1].total, None);
        assert_eq!(data[1].tools, Some(2));
        assert_eq!(data[2].rate(), None);
        assert_eq!(data[3].rate(), Some(2.0));
        assert_eq!(data[3].total, Some(90));
        assert_eq!(data[3].tools, Some(0));
        j.activity.end = Some(119);
        assert_eq!(intervals(&j, 9999, 1)[0].total, Some(90));
    }

    #[test]
    fn rolling_window_keeps_a_baseline_and_handles_revised_cli_totals() {
        let mut j = worker();
        for n in 1..=90 {
            report(&mut j, 100 + 5 * n, n * 10, n);
        }
        assert_eq!(j.activity.samples.len(), 61);
        assert_eq!(intervals(&j, 550, 60)[0].total, Some(10));
        report(&mut j, 555, 750, 81);
        let last = intervals(&j, 555, 1)[0];
        assert_eq!(last.total, None);
        assert_eq!(last.rate(), None);
        assert_eq!(latest(&j, 555).total, Some(750));
        assert!(intervals(&j, 1000, 60).iter().all(|p| p.total.is_none()));
    }

    #[test]
    fn chart_scales_show_gaps_zeroes_and_the_active_turn_only_once() {
        let mut j = worker();
        j.activity.turns.push_back(TurnStats {
            ms: 5000,
            tools: Some(0),
            ..Default::default()
        });
        report(&mut j, 110, 50, 20);
        let render = |j: &Entry, turns| {
            draw(j, 54, 8, 110, turns)
                .iter()
                .map(Line::plain)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let live = render(&j, false);
        assert!(live.contains("Co 5 s") && live.contains("2.0") && live.contains('█'));
        let history = render(&j, true);
        assert!(history.contains("Tury · 2") && history.contains('×') && history.contains("────"));
        j.info["status"] = json!("done");
        j.activity.turns.push_back(latest(&j, 110));
        assert!(render(&j, true).contains("Tury · 2"));
        j.activity.samples.clear();
        assert!(render(&j, false).contains("Tury · 2"));
        assert_eq!(bars(&[Some(2.0)], 40, 1, true)[0].trim(), "████");
    }
}
