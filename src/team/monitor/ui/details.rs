//! Selected agent and charts.
use super::line::{ACCENT, ERROR, Line, OK, WARN, len, panel};
use super::{BOLD, DIM, Entry, NORMAL, clock, fit, tokens, width};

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

fn field(name: &str, value: &str) -> Line {
    let mut row = Line::new(DIM, fit(name, 11));
    row.put(NORMAL, value);
    row
}

fn summary(j: &Entry, w: usize, t: u64) -> Line {
    let mut line = Line::new(DIM, "Tura ");
    line.put(BOLD, j.turn_time(t));
    line.put(
        DIM,
        if w >= 43 {
            "   Narzędzia "
        } else {
            "   Akcje "
        },
    );
    line.put(BOLD, j.activity.tools.to_string());
    let used = format!("{} tok.", tokens(j.usage));
    if line.cells + len(&used) < w {
        line.right(w, ACCENT, &used);
    }
    line
}

fn usage(j: &Entry, w: usize, h: usize) -> Vec<Line> {
    let u = j.usage.unwrap();
    let mut body = vec![];
    let inner = w - 4;
    let input = format!("↓ Wejście  {}", u.input);
    let output = format!("↑ Wyjście  {}", u.output);
    let (input, output) = if len(&input) + len(&output) + 2 > inner {
        (format!("↓ {}", u.input), format!("↑ {}", u.output))
    } else {
        (input, output)
    };
    let mut labels = Line::new(ACCENT, input);
    labels.right(inner, OK, &output);
    // The segments compare input and output, not progress towards a quota.
    let total = u.input as u128 + u.output as u128;
    let mut bar = Line::default();
    if let Some(n) = (u.input as u128 * inner as u128 + total / 2).checked_div(total) {
        let n = (n as usize).clamp(usize::from(u.input > 0), inner - usize::from(u.output > 0));
        bar.put(ACCENT, "━".repeat(n));
        bar.put(OK, "┄".repeat(inner - n));
    } else {
        bar.put(DIM, "─".repeat(inner));
    }
    body.push(bar);
    body.push(labels);
    if h >= 5 {
        let mut line = Line::new(DIM, format!("Cache  {}", u.cached));
        line.right(
            inner,
            NORMAL,
            &format!("Tura  {}", tokens(j.activity.usage)),
        );
        body.push(line);
    }
    panel(
        w,
        h,
        "Tokeny",
        (BOLD, &format!("{} łącznie", u.total)),
        body,
    )
}

pub(super) fn agent(
    j: &Entry,
    w: usize,
    h: usize,
    t: u64,
    closed: bool,
    expanded: bool,
    by_turn: bool,
) -> Vec<Line> {
    let inner = w - 4;
    let (_, mark, state) = j.state(closed);
    let status = j.field("status");
    let title = match status {
        "running" if !closed => "pracuje",
        "waiting" if !closed => "czeka na zespół",
        _ => state,
    };
    let asks = j.asks();
    let urgent = asks || matches!(status, "failed" | "timeout");
    let graphs = if asks || matches!(status, "idle" | "queued") {
        0
    } else {
        match h {
            28.. => 11,
            17.. => 8,
            11.. => 5,
            _ => 0,
        }
    };
    let meter = match (j.usage, h - graphs) {
        (Some(_), 16..) => 5,
        (Some(_), 13..) => 4,
        _ => 0,
    };
    let room = h - meter - graphs - 2;
    let alert = wrap(&j.alert(t, closed), inner, 2);
    let mut rows: Vec<_> = alert.into_iter().map(|s| Line::new(WARN, s)).collect();
    let msg = match status {
        _ if asks => Some(
            j.info["approval"]["question"]
                .as_str()
                .unwrap_or("Odpowiedz w czacie koordynatora"),
        ),
        "failed" | "timeout" => Some(j.activity.current()),
        "running" | "waiting" if !closed => Some(state),
        _ => None,
    };
    if let Some(text) = msg {
        let style = match status {
            _ if asks => WARN,
            "failed" | "timeout" => ERROR,
            _ => ACCENT,
        };
        let n = if urgent {
            room.min(if expanded { room } else { 5 })
        } else {
            2
        };
        for s in wrap(text, inner, n) {
            rows.push(Line::new(style, s));
        }
        if j.running() && !closed && room >= 11 {
            rows.push(Line::new(
                DIM,
                format!(
                    "Ostatni sygnał  {} temu",
                    clock(t.saturating_sub(j.activity.last))
                ),
            ));
        }
    }
    if let Some(file) = j
        .activity
        .file
        .as_deref()
        .filter(|v| !v.is_empty() && !msg.is_some_and(|s| s.contains(*v)))
    {
        rows.push(field("Plik", file.rsplit('/').next().unwrap_or(file)));
    }
    if room >= 11 && !rows.is_empty() {
        rows.push(Line::default());
    }
    if j.role() != j.field("name") && (graphs == 0 || room >= rows.len() + 4) {
        for s in wrap(j.role(), inner, if room >= 11 { 2 } else { 1 }) {
            rows.push(Line::new(BOLD, s));
        }
    }
    let cli = j.field("backend");
    let effort = j.effort();
    if expanded || room >= 13 {
        let mut line = field("CLI", cli);
        line.right(inner, ACCENT, &format!("effort  {effort}"));
        rows.push(line);
        rows.push(field("Model", j.model()));
    } else {
        let mut line = Line::new(ACCENT, format!("{cli}  "));
        line.put(
            NORMAL,
            fit(
                j.model(),
                inner.saturating_sub(line.cells + len(effort) + 1),
            ),
        );
        line.right(inner, ACCENT, effort);
        rows.push(line);
    }
    let access = match j.field("permissions") {
        "workspace-write" => "prawa zarządcy",
        _ => "tylko odczyt",
    };
    let memory = if j.info["persistent"] == true {
        "pamięć wł."
    } else {
        "pamięć wył."
    };
    let mut flags = Line::new(DIM, access);
    flags.right(inner, DIM, memory);
    rows.push(flags);
    if status != "idle" {
        if room >= 11 {
            rows.push(Line::default());
        }
        rows.push(summary(j, inner, t));
        if expanded {
            rows.push(field("Czas pracy", &j.work_time(t)));
        }
    }
    if let Some(n) = j.info["queued"].as_u64().filter(|n| *n > 0) {
        rows.push(field("W kolejce", &n.to_string()));
    }
    if let Some(phase) = j.phase() {
        rows.push(Line::new(ACCENT, phase));
    }
    if let Some(parent) = j.info["parent"].as_str() {
        rows.push(field("Podlega", parent));
    }
    if let Some(reason) = j.info["quota_reason"].as_str().filter(|s| !s.is_empty())
        && room > rows.len() + 1
    {
        if expanded && room > rows.len() + 2 {
            let max_lines = (room - rows.len()).min(2);
            for (idx, s) in wrap(reason, inner.saturating_sub(11), max_lines)
                .into_iter()
                .enumerate()
            {
                rows.push(field(if idx == 0 { "Powód" } else { "" }, &s));
            }
        } else {
            rows.push(field(
                "Powód",
                fit(reason, inner.saturating_sub(11)).trim_end(),
            ));
        }
    }
    for (key, current) in [("model", j.model()), ("effort", j.effort())] {
        if let Some(v) = j.info[key].as_str().filter(|v| *v != current) {
            rows.push(Line::new(WARN, format!("Wybrany {key}  {v}")));
        }
    }
    if let Some(next) = j.info["next"].as_object() {
        let value = |k: &str| {
            next.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or("nieustalony")
        };
        let effort = super::super::effort_label(
            value("backend"),
            value("model"),
            None,
            next.get("effort").and_then(|v| v.as_str()),
            next.get("effort_supported").and_then(|v| v.as_bool()),
        );
        rows.push(Line::new(
            WARN,
            format!("Następna tura  {} · {}", value("model"), effort),
        ));
    }
    if !matches!(status, "idle" | "queued") && !j.activity.task.is_empty() && room >= rows.len() + 2
    {
        if room >= rows.len() + 4 {
            rows.push(Line::default());
        }
        let mut rule = Line::new(DIM, "ZADANIE  ");
        rule.put(DIM, "─".repeat(inner - 9));
        rows.push(rule);
        let n = room - rows.len();
        for s in wrap(&j.activity.task, inner, if expanded { n } else { n.min(6) }) {
            rows.push(Line::new(NORMAL, s));
        }
    }
    let mut result = panel(
        w,
        h - meter - graphs,
        j.field("name"),
        (j.tone(closed), &format!("{mark} {title}")),
        rows,
    );
    if graphs > 0 {
        result.extend(super::charts::draw(j, w, graphs, t, by_turn));
    }
    if meter > 0 {
        result.extend(usage(j, w, meter));
    }
    result
}
