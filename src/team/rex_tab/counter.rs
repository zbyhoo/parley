// An empty icon gives "(3)" and makes edited counters ambiguous.
const ICON: &str = "⅄";

pub(super) fn icon() -> Option<&'static str> {
    match ICON {
        "" => None,
        icon => Some(icon),
    }
}

pub(super) fn text(count: usize) -> String {
    match icon() {
        None => format!("({count})"),
        Some(icon) => format!("({icon} {count})"),
    }
}

pub(super) fn strip(label: &str) -> Option<&str> {
    parse(label).map(|(base, _)| base)
}

pub(super) fn parse(label: &str) -> Option<(&str, usize)> {
    let (base, tail) = label.trim_end().strip_suffix(')')?.rsplit_once('(')?;
    let digits = tail.strip_prefix(icon()?)?.strip_prefix(' ')?;
    if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let count = digits.parse().ok()?;
    let name = if base.is_empty() {
        ""
    } else {
        base.strip_suffix(' ')?.trim_end()
    };
    Some((name, count))
}
