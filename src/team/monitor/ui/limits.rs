//! Provider limits read by the core. The monitor only draws the shared record
//! and never asks a provider. A missing reading is not a measured zero.
use super::cards::{distinct, renewal};
use super::line::{Line, WARN, len};
use super::{BOLD, DIM, Lines, NORMAL, clock, label};
use crate::team::quota::{Provider, Status, Window, split};
use std::cmp::Reverse;

/// Below this height the compact line shares an existing row.
pub(super) const TALL: usize = 28;

/// The percentage of a window that has not ended yet.
pub(in crate::team::monitor) fn left(w: &Window, now: u64) -> Option<f64> {
    w.remaining_percent
        .filter(|n| n.is_finite() && w.resets_at_ms.is_none_or(|t| t > now))
        .map(|n| n.clamp(0.0, 100.0))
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

fn reset(w: &Window, now: u64) -> Option<String> {
    w.resets_at_ms
        .filter(|&t| t > now)
        .map(|t| renewal((t - now).div_ceil(60_000)))
}

/// The window that limits the work most: an exhausted one, of these the one that comes
/// back last, then a low one, then the one with the least left. A window without a valid
/// reading comes last. Equal ones are told apart by name, so that neither the order of a
/// reading nor its time changes the choice.
fn tightest_of<'a>(
    p: &Provider,
    windows: impl Iterator<Item = &'a Window>,
    now: u64,
) -> Option<&'a Window> {
    windows.min_by_key(|w| {
        let rest = left(w, now);
        let spent = rest == Some(0.0);
        let end = w.resets_at_ms.filter(|_| spent).map(|t| t / 60_000);
        (
            rest.is_none(),
            !spent,
            !p.low_window(w, now),
            // Exact enough for any reading, and it can be ordered.
            rest.map(|n| (n * 1e6) as u64),
            Reverse(end),
            (w.period(), &w.scope, &w.label),
        )
    })
}

/// The tightest window longer than a day, or the tightest other one.
pub(in crate::team::monitor) fn tight(p: &Provider, long: bool, now: u64) -> Option<&Window> {
    let windows = p.windows.iter().filter(|w| w.is_long() == long);
    tightest_of(p, windows, now)
}

/// The tightest of the windows that the cards show, with its percentage.
fn tightest(p: &Provider, now: u64) -> Option<(f64, &Window)> {
    let windows = [false, true].into_iter().filter_map(|l| tight(p, l, now));
    let w = tightest_of(p, windows, now)?;
    Some((left(w, now)?, w))
}

/// A short name of a window with a known length or kind.
pub(in crate::team::monitor) fn period(w: &Window) -> Option<&'static str> {
    Some(match w.period() {
        "60 min" => "60m",
        "5 h" => "5h",
        "10 h" => "10h",
        "7 dni" => "7d",
        "miesiąc" => "mies.",
        "plan" => "plan",
        _ => return None,
    })
}

fn age(p: &Provider, now: u64) -> Option<String> {
    p.read_at_ms.map(|t| clock(now.saturating_sub(t) / 1000))
}

/// Shorten an AGY pool name such as "A and B models" to "A/B".
fn family(scope: &str) -> String {
    let words: Vec<_> = scope
        .split_whitespace()
        .filter(|w| !w.eq_ignore_ascii_case("models"))
        .collect();
    words.join(" ").replace(" and ", "/")
}

// AGY pools are separate limits. Name them when there is more than one.
pub(in crate::team::monitor) fn name(p: &Provider, all: &[Provider]) -> String {
    let backend = label(&p.backend, 20);
    let Some(scope) = p.scope() else {
        return backend;
    };
    let mut scopes: Vec<_> = all.iter().filter_map(Provider::scope).collect();
    scopes.sort_unstable();
    scopes.dedup();
    if scopes.iter().all(|s| *s == scope) {
        return backend;
    }
    let names: [fn(&str) -> String; 2] = [|s| label(&family(s), 20), |s| label(s, 40)];
    for name in names {
        let own = name(scope);
        if !own.is_empty() && scopes.iter().all(|s| *s == scope || name(s) != own) {
            return format!("{backend} {own}");
        }
    }
    let number = scopes.iter().position(|s| *s == scope).unwrap_or(0) + 1;
    format!("{backend} {number} {}", label(&family(scope), 20))
}

fn stale_reading(p: &Provider, now: u64) -> bool {
    matches!(p.status, Status::Stale) || (p.status == Status::Ok && !p.grok_eligible(now))
}

/// How much the compact line says about a provider.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Detail {
    Value,
    /// Also which window it is.
    Window,
    /// Also its reset or the age of the reading.
    Time,
    /// Also the reset of the other window.
    Both,
}

fn short(p: &Provider, name: &str, now: u64, detail: Detail) -> Line {
    let full = detail >= Detail::Time;
    let mut line = Line::new(NORMAL, format!("{name} "));
    let stale = stale_reading(p, now);
    let named = |line: &mut Line, w: &Window| {
        if detail >= Detail::Window
            && let Some(period) = period(w)
        {
            line.put(NORMAL, format!("{period} "));
        }
    };
    let Some((n, window)) = tightest(p, now) else {
        if matches!(p.status, Status::Local) {
            line.put(DIM, "lokalny");
            return line;
        }
        if stale {
            line.put(
                DIM,
                match age(p, now) {
                    Some(age) if full => format!("sprzed {age}"),
                    _ => "stare".to_owned(),
                },
            );
            return line;
        }
        line.put(DIM, "nieznany");
        return line;
    };
    named(&mut line, window);
    if !p.grok_eligible(now) {
        line.put(DIM, percent(n));
    } else if p.low_window(window, now) {
        line.put(WARN, format!("{} mało", percent(n)));
    } else if p.is_behind(now) {
        line.put(WARN, format!("{} za szybko", percent(n)));
    } else {
        line.put(BOLD, percent(n));
    }
    if full && let Some(time) = reset(window, now) {
        line.put(DIM, format!(" ↻{time}"));
    }
    if detail == Detail::Both
        && let Some(other) = tight(p, !window.is_long(), now)
        && let (Some(period), Some(time)) = (period(other), reset(other, now))
    {
        line.put(DIM, format!(", {period} ↻{time}"));
    }
    if stale {
        let text = match age(p, now) {
            Some(age) if full => format!(" sprzed {age}"),
            _ => " stare".to_owned(),
        };
        line.put(DIM, text);
    }
    line
}

// The quota cache has a placeholder for Grok even without an installation.
fn visible(p: &Provider) -> bool {
    p.backend != crate::team::grok::BACKEND || p.read_at_ms.is_some() || !p.windows.is_empty()
}

/// The most detailed variant that fits in `w` cells, or an empty line.
pub(super) fn compact(limits: &[Provider], now: u64, w: usize) -> Line {
    let mut limits = split(limits);
    limits.retain(visible);
    let all: Vec<&Provider> = limits.iter().collect();
    let known: Vec<&Provider> = limits
        .iter()
        .filter(|p| {
            tightest(p, now).is_some()
                || (stale_reading(p, now) && (p.read_at_ms.is_some() || !p.windows.is_empty()))
        })
        .collect();
    let rest = |p: &Provider| tightest(p, now).map_or(f64::INFINITY, |(n, _)| n);
    let first: Vec<&Provider> = known
        .iter()
        .copied()
        .filter(|p| tightest(p, now).is_some() && p.grok_eligible(now))
        .min_by(|a, b| rest(a).total_cmp(&rest(b)))
        .or_else(|| known.first().copied())
        .into_iter()
        .collect();
    for (title, list, detail) in [
        ("Limity, zostało  ", &all, Detail::Both),
        ("Limity, zostało  ", &all, Detail::Time),
        ("Zostało  ", &all, Detail::Window),
        ("Zostało  ", &all, Detail::Value),
        ("Zostało  ", &known, Detail::Value),
        ("Zostało ", &first, Detail::Value),
        ("", &first, Detail::Value),
    ] {
        if list.is_empty() {
            continue;
        }
        let mut line = Line::new(DIM, title);
        for (i, p) in list.iter().enumerate() {
            if i > 0 {
                line.put(DIM, " · ");
            }
            line.append(short(p, &name(p, &limits), now, detail));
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
    let stale = stale_reading(p, now);
    let grok_stale = p.backend == crate::team::grok::BACKEND && stale;
    let known = !matches!(p.status, Status::Unknown | Status::Local) && !p.windows.is_empty();
    let state = match p.status {
        Status::Local => " · lokalny".to_owned(),
        _ if !known => " · nieznany".to_owned(),
        _ if stale => match age(p, now) {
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
    let scopes: Vec<_> = p.windows.iter().map(|w| label(&w.scope, 80)).collect();
    for window in &p.windows {
        let mut text = match left(window, now) {
            Some(n) => format!("  {remains}{}", percent(n)),
            None => "  nieznany".to_owned(),
        };
        let mut style = if p.low_window(window, now) {
            text.push_str(" mało");
            WARN
        } else if grok_stale {
            DIM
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
                let scope = label(&window.scope, 80);
                let scope = distinct(&scope, &scopes, room - len(&renewal));
                text.push_str(&format!(" · {scope}"));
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
        .filter(|p| visible(p))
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
                110,
                "Limity, zostało  claude 5h 42% ↻2h10 · codex 7d 3% mało ↻3d04h · agy sprzed 05h00 · inny nieznany · pi lokalny",
            ),
            (
                109,
                "Zostało  claude 5h 42% · codex 7d 3% mało · agy stare · inny nieznany · pi lokalny",
            ),
            (
                81,
                "Zostało  claude 42% · codex 3% mało · agy stare · inny nieznany · pi lokalny",
            ),
            (75, "Zostało  claude 42% · codex 3% mało · agy stare"),
            (46, "Zostało codex 3% mało"),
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
    fn both_windows_show_their_resets() {
        let mut p = sample(NOW).remove(0);
        p.windows[0].remaining_percent = Some(97.0);
        p.windows[0].resets_at_ms = Some(NOW + 158 * 3_600_000);
        let line = |p: &Provider, w| compact(std::slice::from_ref(p), NOW, w).plain();
        assert_eq!(
            line(&p, 80),
            "Limity, zostało  claude 5h 42% ↻2h10, 7d ↻6d14h"
        );
        assert_eq!(line(&p, 46), "Limity, zostało  claude 5h 42% ↻2h10");
        assert_eq!(line(&p, 30), "Zostało  claude 5h 42%");
        assert_eq!(line(&p, 20), "Zostało  claude 42%");
        let once = snapshot(std::slice::from_ref(&p), NOW).join("\n");
        assert!(once.contains("7 dni · odnowa za 6d14h"), "{once}");
        assert!(once.contains("5 h · odnowa za 2h10"), "{once}");
        // Less than an hour never looks like a clock, and no seconds tick.
        p.windows[1].resets_at_ms = Some(NOW + 44 * 60_000 + 1);
        assert_eq!(
            line(&p, 80),
            "Limity, zostało  claude 5h 42% ↻45m, 7d ↻6d14h"
        );
        // A missing or passed reset is not guessed.
        p.windows[1].resets_at_ms = None;
        assert_eq!(line(&p, 80), "Limity, zostało  claude 5h 42%, 7d ↻6d14h");
        p.windows[1].resets_at_ms = Some(NOW - 1);
        let once = snapshot(std::slice::from_ref(&p), NOW).join("\n");
        assert_eq!(once.matches("odnowa").count(), 1, "{once}");
    }

    #[test]
    fn one_choice_of_windows_skips_expired_ones_and_waits_for_the_last_reset() {
        let hour = |n: u64| Some(NOW + n * 3_600_000);
        let mut p = sample(NOW).remove(0);
        let mut line = |windows: Vec<Window>| {
            p.windows = windows;
            compact(std::slice::from_ref(&p), NOW, 80).plain()
        };
        let week = window("7 dni", Some(97.0), hour(160));
        // The zero of a window that is over says nothing.
        let over = window("5 h", Some(0.0), Some(NOW));
        assert_eq!(
            line(vec![over.clone(), week.clone()]),
            "Limity, zostało  claude 7d 97% ↻6d16h"
        );
        assert_eq!(line(vec![over]), "Limity, zostało  claude nieznany");
        // Of exhausted windows the last one to come back holds the work.
        let spent = [("10 h", 2), ("5 h", 4), ("60 min", 1)];
        let mut all: Vec<_> = spent
            .map(|(label, n)| window(label, Some(0.0), hour(n)))
            .into();
        all.push(week);
        for _ in 0..all.len() {
            all.rotate_left(1);
            assert_eq!(
                line(all.clone()),
                "Limity, zostało  claude 5h 0% mało ↻4h00, 7d ↻6d16h"
            );
        }
    }

    #[test]
    fn narrow_details_keep_two_pools_apart() {
        let mut p = sample(NOW).remove(2);
        p.status = Status::Ok;
        p.windows = ["Gemini Pro 2 models", "Gemini Pro 3 models"]
            .map(|scope| Window {
                scope: scope.into(),
                ..window("7 dni", Some(3.0), Some(NOW + 273_600_000))
            })
            .into();
        for w in 30..=80 {
            let lines = provider(&p, NOW, w);
            assert_ne!(lines[1].1, lines[2].1, "{w}");
            assert!(lines.iter().all(|(_, s)| len(s) < w.max(36)), "{lines:?}");
        }
    }

    #[test]
    fn current_and_stale_windows_show_reset_or_age() {
        let all = sample(NOW);
        assert_eq!(
            text(&all[0], 80),
            "Limit claude\n  zostało 80%  7 dni\n  zostało 42%  5 h · odnowa za 2h10"
        );
        assert_eq!(
            text(&all[2], 80),
            "Limit agy · nieaktualny, sprzed 05h00\n  nieznany  limit 1.1"
        );
    }

    #[test]
    fn grok_placeholder_takes_no_space_until_a_reading_arrives() {
        let mut all = sample(NOW);
        all[3].backend = "grok".into();
        let lines = |all: &[Provider]| {
            (
                compact(all, NOW, 160).plain(),
                snapshot(all, NOW).join("\n"),
            )
        };
        let (compact, once) = lines(&all);
        assert!(!compact.contains("grok") && !once.contains("grok"));
        all[3] = Provider {
            backend: "grok".into(),
            ..all[0].clone()
        };
        let (compact, once) = lines(&all);
        assert!(compact.contains("grok 5h 42%") && once.contains("Limit grok"));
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
            "Limit inny\n  nieznany  5 h · odnowa za 2h10"
        );
        assert_eq!(
            short(&all[0], "inny", NOW, Detail::Time).plain(),
            "inny nieznany"
        );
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
            "Limit claude\n  zostało 96%  7 dni · Gemini  Models · odnowa za 3d04h\n  zostało 100%  5 h · Gemini  Models · odnowa za 2h10\n  zostało 96%  7 dni · Claude and GPT models · odnowa za 3d04h\n  zostało 100%  5 h · Claude and GPT models · odnowa za 2h10"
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
            "Limity, zostało  agy Claude/GPT 7d 62% · agy Gemini 5h 3% mało"
        );
        assert_eq!(
            text(&p, 80),
            "Limit agy\n  zostało 3% mało  5 h · Gemini Models\n  zostało 62%  7 dni · Claude and GPT models"
        );
        // Only the full names tell these two apart.
        p.windows[0].scope = "Gemini".into();
        p.windows[1].scope = "Gemini Models".into();
        let pools = split(&[p.clone()]);
        let names = [&pools[0], &pools[1]].map(|p| name(p, &pools));
        assert_eq!(names, ["agy Gemini", "agy Gemini Models"]);
        // And these only a number.
        for (w, end) in p.windows.iter_mut().zip(["a", "b"]) {
            w.scope = format!("{}{end}", "x".repeat(60));
        }
        let pools = split(&[p.clone()]);
        assert_ne!(name(&pools[0], &pools), name(&pools[1], &pools));
        p.windows[0].scope = "grupa 1".into();
        p.windows[1].scope = "grupa 2".into();
        assert_eq!(
            compact(&[p], NOW, 80).plain(),
            "Limity, zostało  agy grupa 1 5h 3% mało · agy grupa 2 7d 62%"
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
                short(&p, "claude", NOW, Detail::Time).plain(),
                format!("claude 5h {expected}")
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
            short(&codex, "codex", NOW, Detail::Value).plain(),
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
        assert!(line.contains("agy Gemini 7d 75% za szybko"), "{line}");
        assert!(
            line.contains("agy Claude/GPT 7d 90%")
                && !line.contains("agy Claude/GPT 7d 90% za szybko"),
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
