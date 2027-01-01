//! Provider limits read by the core. The monitor only draws the shared record
//! and never asks a provider. A missing reading is not a measured zero.
use super::line::{Line, WARN, len};
use super::{BOLD, DIM, Lines, NORMAL, clock, fit, label};
use crate::team::quota::{Provider, Status, Window, split};

/// Below this height the compact line shares an existing row.
pub(super) const TALL: usize = 28;

fn left(w: &Window) -> Option<f64> {
    w.remaining_percent.filter(|n| n.is_finite())
}

// Round up, so that a value just above the low threshold never looks low.
// Only a full limit may read 100%.
fn percent(n: f64) -> String {
    if n > 0.0 && n < 1.0 {
        "<1%".into()
    } else if n > 99.0 && n < 100.0 {
        "99%".into()
    } else {
        format!("{}%", n.clamp(0.0, 100.0).ceil() as u8)
    }
}

fn tightest(p: &Provider, now: u64) -> Option<(f64, &Window)> {
    let w = p.tightest(now)?;
    Some((left(w)?, w))
}

fn reset(w: &Window, now: u64) -> Option<String> {
    w.resets_at_ms
        .filter(|&t| t > now)
        .map(|t| clock((t - now) / 1000))
}

fn age(p: &Provider, now: u64) -> Option<String> {
    p.read_at_ms.map(|t| clock(now.saturating_sub(t) / 1000))
}

// AGY pools are separate limits. Name them when there is more than one.
pub(in crate::team::monitor) fn name(p: &Provider, all: &[Provider]) -> String {
    let backend = label(&p.backend, 20);
    let Some(scope) = p.scope() else {
        return backend;
    };
    let word = |s: &str| s.split(' ').next().unwrap_or_default().to_owned();
    let others: Vec<_> = all
        .iter()
        .filter_map(Provider::scope)
        .filter(|s| *s != scope)
        .collect();
    if others.is_empty() {
        backend
    } else if others.iter().any(|s| word(s) == word(scope)) {
        format!("{backend} {}", label(scope, 20))
    } else {
        format!("{backend} {}", label(&word(scope), 20))
    }
}

fn short(p: &Provider, name: &str, now: u64, full: bool) -> Line {
    let mut line = Line::new(NORMAL, format!("{name} "));
    let Some((n, window)) = tightest(p, now) else {
        let state = if matches!(p.status, Status::Local) {
            "lokalny"
        } else {
            "nieznany"
        };
        line.put(DIM, state);
        return line;
    };
    if p.low_window(window, now) {
        line.put(WARN, format!("{} mało", percent(n)));
    } else if p.is_behind(now) {
        line.put(WARN, format!("{} za szybko", percent(n)));
    } else {
        line.put(BOLD, percent(n));
    }
    if full && let Some(time) = reset(window, now) {
        line.put(DIM, format!(" ↻{time}"));
    }
    if matches!(p.status, Status::Stale) {
        let text = match age(p, now) {
            Some(age) if full => format!(" sprzed {age}"),
            _ => " stare".to_owned(),
        };
        line.put(DIM, text);
    }
    line
}

/// The most detailed variant that fits in `w` cells, or an empty line.
pub(super) fn compact(limits: &[Provider], now: u64, w: usize) -> Line {
    let limits = split(limits);
    let all: Vec<&Provider> = limits.iter().collect();
    let known: Vec<&Provider> = limits
        .iter()
        .filter(|p| tightest(p, now).is_some())
        .collect();
    let rest = |p: &Provider| tightest(p, now).map_or(f64::INFINITY, |(n, _)| n);
    let first: Vec<&Provider> = known
        .iter()
        .copied()
        .min_by(|a, b| rest(a).total_cmp(&rest(b)))
        .into_iter()
        .collect();
    for (title, list, full) in [
        ("Limity, zostało  ", &all, true),
        ("Zostało  ", &all, false),
        ("Zostało  ", &known, false),
        ("Zostało ", &first, false),
        ("", &first, false),
    ] {
        if list.is_empty() {
            continue;
        }
        let mut line = Line::new(DIM, title);
        for (i, p) in list.iter().enumerate() {
            if i > 0 {
                line.put(DIM, " · ");
            }
            line.append(short(p, &name(p, &limits), now, full));
        }
        if line.cells <= w {
            return line;
        }
    }
    let line = Line::new(DIM, "Limity nieznane");
    if !limits.is_empty() && known.is_empty() && line.cells <= w {
        line
    } else {
        Line::default()
    }
}

/// All windows of one provider. The value comes first, so that a narrow
/// panel never cuts the percentage.
pub(super) fn provider(p: &Provider, now: u64, w: usize) -> Lines {
    // A window without a percentage may still know its reset time.
    let known = !matches!(p.status, Status::Unknown | Status::Local) && !p.windows.is_empty();
    let state = match p.status {
        Status::Local => " · lokalny".to_owned(),
        _ if !known => " · nieznany".to_owned(),
        Status::Stale => match age(p, now) {
            Some(age) => format!(" · nieaktualny, sprzed {age}"),
            None => " · nieaktualny".to_owned(),
        },
        Status::Ok if p.scope().is_none() && p.is_behind(now) => match p.headroom(now) {
            Some(h) => format!(" · za szybko (zapas {h})"),
            None => " · za szybko".to_owned(),
        },
        _ => String::new(),
    };
    let mut lines = vec![(BOLD, format!("Limit {}{state}", label(&p.backend, 20)))];
    if !known {
        return lines;
    }
    let (remains, renews) = if w < 48 {
        ("", "za")
    } else {
        ("zostało ", "odnowa za")
    };
    for window in &p.windows {
        let mut text = match left(window) {
            Some(n) => format!("  {remains}{}", percent(n)),
            None => "  nieznany".to_owned(),
        };
        let mut style = if p.low_window(window, now) {
            text.push_str(" mało");
            WARN
        } else {
            NORMAL
        };
        text.push_str(&format!("  {}", label(&window.label, 40)));
        let mut renewal = reset(window, now)
            .map(|time| format!(" · {renews} {time}"))
            .unwrap_or_default();
        // A scope is worth the space only when the label alone is ambiguous.
        // AGY scopes are separate pools, so any second one makes it ambiguous.
        let ambiguous = p.windows.iter().any(|other| {
            other.scope != window.scope && (other.label == window.label || p.backend == "agy")
        });
        if ambiguous {
            // One cell of indent in rows() and three for the separator.
            let room = w.saturating_sub(len(&text) + 4);
            if room < len(&renewal) + 6 {
                renewal.clear();
            }
            if room > 0 {
                let scope = fit(&label(&window.scope, 80), room - len(&renewal));
                text.push_str(&format!(" · {}", scope.trim_end()));
            }
        }
        text.push_str(&renewal);
        if p.scope().is_some()
            && !p.low_window(window, now)
            && window.is_long()
            && p.pool_behind(&window.scope, now).is_some()
        {
            style = WARN;
            if len(&text) + 13 <= w {
                text.push_str(" · za szybko");
            }
        }
        lines.push((style, text));
    }
    lines
}

fn rows(limits: &[Provider], now: u64, w: usize) -> Lines {
    limits
        .iter()
        .flat_map(|p| provider(p, now, w))
        .map(|(style, text)| (style, format!(" {text}")))
        .collect()
}

/// Plain text for --once. Without a single reading one line says it all.
pub(super) fn snapshot(limits: &[Provider], now: u64) -> Vec<String> {
    if limits.iter().all(|p| p.windows.is_empty()) {
        return vec![" Limity dostawców · nieznane".into()];
    }
    rows(limits, now, 168)
        .into_iter()
        .map(|(_, text)| text)
        .collect()
}

#[cfg(test)]
fn window(label: &str, left: Option<f64>, reset: Option<u64>) -> Window {
    Window {
        scope: "test".into(),
        label: label.into(),
        remaining_percent: left,
        resets_at_ms: reset,
    }
}

/// One provider in every state, relative to `now` in milliseconds.
#[cfg(test)]
pub(super) fn sample(now: u64) -> Vec<Provider> {
    let provider = |backend: &str, status, read_at_ms, windows| Provider {
        backend: backend.into(),
        status,
        windows,
        read_at_ms,
        source: "test".into(),
        observed: Default::default(),
        history: Default::default(),
        expired_short: Default::default(),
        behind_latch: Default::default(),
    };
    vec![
        provider(
            "claude",
            Status::Ok,
            Some(now),
            vec![
                window("7 dni", Some(80.0), None),
                window("5 h", Some(42.0), Some(now + 7_800_000)),
            ],
        ),
        provider(
            "codex",
            Status::Ok,
            Some(now),
            vec![window("7 dni", Some(3.0), Some(now + 273_600_000))],
        ),
        provider(
            "agy",
            Status::Stale,
            Some(now - 18_000_000),
            vec![window("limit 1.1", Some(60.0), Some(now - 1))],
        ),
        provider("inny", Status::Unknown, None, vec![]),
        provider("pi", Status::Local, None, vec![]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000_000_000;

    fn text(p: &Provider, w: usize) -> String {
        provider(p, NOW, w)
            .into_iter()
            .map(|(_, s)| s)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn compact_line_drops_details_before_the_tightest_limit() {
        let all = sample(NOW);
        for (w, expected) in [
            (
                109,
                "Limity, zostało  claude 42% ↻02h10 · codex 3% mało ↻3d04h · agy 60% sprzed 05h00 · inny nieznany · pi lokalny",
            ),
            (
                108,
                "Zostało  claude 42% · codex 3% mało · agy 60% stare · inny nieznany · pi lokalny",
            ),
            (79, "Zostało  claude 42% · codex 3% mało · agy 60% stare"),
            (50, "Zostało codex 3% mało"),
            (20, "codex 3% mało"),
            (12, ""),
        ] {
            let line = compact(&all, NOW, w);
            assert_eq!(line.plain(), expected, "{w}");
            assert!(line.cells <= w);
        }
        assert_eq!(compact(&[], NOW, 200).cells, 0);
    }

    #[test]
    fn current_and_stale_windows_show_reset_or_age() {
        let all = sample(NOW);
        assert_eq!(
            text(&all[0], 80),
            "Limit claude\n  zostało 80%  7 dni\n  zostało 42%  5 h · odnowa za 02h10"
        );
        assert_eq!(
            text(&all[2], 80),
            "Limit agy · nieaktualny, sprzed 05h00\n  zostało 60%  limit 1.1"
        );
    }

    #[test]
    fn unknown_and_local_never_look_like_a_measurement() {
        let mut all = sample(NOW).split_off(3);
        assert_eq!(text(&all[0], 80), "Limit inny · nieznany");
        assert_eq!(text(&all[1], 80), "Limit pi · lokalny");
        assert_eq!(
            compact(&all, NOW, 80).plain(),
            "Limity, zostało  inny nieznany · pi lokalny"
        );
        assert_eq!(compact(&all, NOW, 15).plain(), "Limity nieznane");
        assert_eq!(snapshot(&all, NOW), [" Limity dostawców · nieznane"]);
        // A successful reading may still lack the percentage.
        all[0].status = Status::Ok;
        all[0].windows = vec![window("5 h", None, Some(NOW + 7_800_000))];
        assert_eq!(
            text(&all[0], 80),
            "Limit inny\n  nieznany  5 h · odnowa za 02h10"
        );
        assert_eq!(short(&all[0], "inny", NOW, true).plain(), "inny nieznany");
        all[0].windows.push(window("7 dni", Some(0.4), None));
        let mixed = text(&all[0], 80);
        assert!(
            mixed.contains("  nieznany  5 h") && mixed.contains("<1%"),
            "{mixed}"
        );
    }

    #[test]
    fn scope_is_shown_only_for_repeated_labels_and_shortened_when_narrow() {
        let mut p = sample(NOW).remove(0);
        p.windows = ["Gemini\u{1b} Models", "Claude and GPT models"]
            .into_iter()
            .flat_map(|scope| {
                [("7 dni", 96.0, 273_600_000), ("5 h", 100.0, 7_800_000)].map(
                    |(label, left, reset)| Window {
                        scope: scope.into(),
                        ..window(label, Some(left), Some(NOW + reset))
                    },
                )
            })
            .collect();
        assert_eq!(
            text(&p, 80),
            "Limit claude\n  zostało 96%  7 dni · Gemini  Models · odnowa za 3d04h\n  zostało 100%  5 h · Gemini  Models · odnowa za 02h10\n  zostało 96%  7 dni · Claude and GPT models · odnowa za 3d04h\n  zostało 100%  5 h · Claude and GPT models · odnowa za 02h10"
        );
        let narrow = provider(&p, NOW, 34);
        assert_eq!(narrow[1].1, "  96%  7 dni · Gemini… · za 3d04h");
        assert_eq!(narrow[3].1, "  96%  7 dni · Claude… · za 3d04h");
        assert!(narrow.iter().all(|(_, s)| len(s) < 34));
        // The scope outlives the reset time when both cannot fit.
        p.windows[2].remaining_percent = Some(3.0);
        assert_eq!(
            provider(&p, NOW, 34)[3].1,
            "  3% mało  7 dni · Claude and GP…"
        );
        // Distinct labels need no scope, whatever its name is.
        p.windows.remove(1);
        p.windows.remove(1);
        assert!(!text(&p, 80).contains("GPT") && !text(&p, 80).contains("Gemini"));
    }

    #[test]
    fn agy_pools_are_shown_separately() {
        let mut p = sample(NOW).remove(2);
        p.status = Status::Ok;
        p.read_at_ms = Some(NOW);
        let pool = |scope: &str, label, left| Window {
            scope: scope.into(),
            ..window(label, Some(left), None)
        };
        p.windows = vec![
            pool("Gemini Models", "5 h", 3.),
            pool("Claude and GPT models", "7 dni", 62.),
        ];
        assert_eq!(
            compact(&[p.clone()], NOW, 80).plain(),
            "Limity, zostało  agy Claude 62% · agy Gemini 3% mało"
        );
        assert_eq!(
            text(&p, 80),
            "Limit agy\n  zostało 3% mało  5 h · Gemini Models\n  zostało 62%  7 dni · Claude and GPT models"
        );
        p.windows[0].scope = "grupa 1".into();
        p.windows[1].scope = "grupa 2".into();
        assert_eq!(
            compact(&[p], NOW, 80).plain(),
            "Limity, zostało  agy grupa 1 3% mało · agy grupa 2 62%"
        );
    }

    #[test]
    fn rounded_percentage_agrees_with_the_low_mark() {
        let mut p = sample(NOW).remove(0);
        for (left, expected) in [
            (0.0, "0% mało"),
            (0.4, "<1% mało"),
            (9.5, "10% mało"),
            (10.0, "10% mało"),
            (10.01, "11%"),
            (10.5, "11%"),
            (99.5, "99%"),
            (100.0, "100%"),
        ] {
            p.windows = vec![window("5 h", Some(left), None)];
            assert_eq!(
                short(&p, "claude", NOW, true).plain(),
                format!("claude {expected}")
            );
            assert_eq!(
                text(&p, 80),
                format!("Limit claude\n  zostało {expected}  5 h")
            );
        }
        // Every low window is marked, not only the lowest one.
        p.windows = [9.0, 5.0, 11.0]
            .map(|left| window("5 h", Some(left), None))
            .into();
        assert_eq!(
            text(&p, 80),
            "Limit claude\n  zostało 9% mało  5 h\n  zostało 5% mało  5 h\n  zostało 11%  5 h"
        );
    }

    #[test]
    fn low_limit_is_marked_with_color_and_text_even_when_narrow() {
        let all = sample(NOW);
        let lines = provider(&all[1], NOW, 34);
        assert_eq!(lines[1], (WARN, "  3% mało  7 dni · za 3d04h".to_owned()));
        assert!(compact(&all, NOW, 21).render(true).contains("\x1b[0;33m"));
        assert!(!text(&all[0], 80).contains("mało"));
        let once = snapshot(&all, NOW).join("\n");
        for part in ["3% mało", "nieznany", "lokalny", "sprzed 05h00"] {
            assert!(once.contains(part), "{once}");
        }
    }

    #[test]
    fn behind_state_shows_in_compact_and_detail_per_pool() {
        const WEEK_MS: u64 = 7 * 24 * 3_600_000;
        let reset_87 = NOW + (WEEK_MS as f64 * 0.87).round() as u64;
        let reset_50 = NOW + (WEEK_MS as f64 * 0.50).round() as u64;
        let codex = Provider {
            backend: "codex".into(),
            status: Status::Ok,
            windows: vec![window("7 dni", Some(75.0), Some(reset_87))],
            read_at_ms: Some(NOW),
            source: "test".into(),
            observed: Default::default(),
            history: Default::default(),
            expired_short: Default::default(),
            behind_latch: Default::default(),
        };
        assert_eq!(
            short(&codex, "codex", NOW, false).plain(),
            "codex 75% za szybko"
        );
        assert!(text(&codex, 80).contains("Limit codex · za szybko (zapas -12)"));

        let agy = Provider {
            backend: "agy".into(),
            status: Status::Ok,
            windows: vec![
                Window {
                    scope: "Gemini Models".into(),
                    label: "7 dni".into(),
                    remaining_percent: Some(75.0),
                    resets_at_ms: Some(reset_87),
                },
                Window {
                    scope: "Claude and GPT models".into(),
                    label: "7 dni".into(),
                    remaining_percent: Some(90.0),
                    resets_at_ms: Some(reset_50),
                },
            ],
            read_at_ms: Some(NOW),
            source: "test".into(),
            observed: Default::default(),
            history: Default::default(),
            expired_short: Default::default(),
            behind_latch: Default::default(),
        };
        let line = compact(std::slice::from_ref(&agy), NOW, 120).plain();
        assert!(line.contains("agy Gemini 75% za szybko"), "{line}");
        assert!(
            line.contains("agy Claude 90%") && !line.contains("agy Claude 90% za szybko"),
            "{line}"
        );
        let detail = text(&agy, 100);
        assert!(
            detail.contains("Gemini Models") && detail.contains("za szybko"),
            "{detail}"
        );
        for row in detail.lines() {
            if row.contains("Claude and GPT models") {
                assert!(!row.contains("za szybko"), "{row}");
            }
        }
    }
}
