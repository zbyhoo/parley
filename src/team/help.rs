//! One description of every command for people and agents. Answering never
//! touches the project, HOME, PATH or another process.
mod entries;
use anyhow::{Result, bail};
use entries::{COMMANDS, TOPICS};
use serde_json::{Value, json};
use std::io::Write;

/// Bump only when a field changes its meaning or disappears.
const FORMAT: u64 = 1;

/// Who may run a command.
#[derive(Clone, Copy, PartialEq)]
enum Caller {
    /// Set on every top-level command. A subcommand can inherit it.
    Inherit,
    Anyone,
    /// An agent needs a direct request from the user.
    OnRequest,
    /// Only the user, in their own terminal.
    User,
}

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Inherit,
    None,
    Project,
    User,
    Session,
}

/// A command or, with a space in its name, a subcommand. An empty field of
/// a subcommand means the same as in its command.
struct Entry {
    name: &'static str,
    summary: &'static str,
    usage: &'static [&'static str],
    details: &'static str,
    options: &'static [(&'static str, &'static str)],
    defaults: &'static str,
    scope: (Scope, &'static str),
    effect: &'static str,
    caller: (Caller, &'static str),
    output: &'static str,
    examples: &'static [(&'static str, &'static str)],
    errors: &'static [(&'static str, &'static str)],
    see: &'static [&'static str],
}

const ENTRY: Entry = Entry {
    name: "",
    summary: "",
    usage: &[],
    details: "",
    options: &[],
    defaults: "",
    scope: (Scope::Inherit, ""),
    effect: "",
    caller: (Caller::Inherit, ""),
    output: "",
    examples: &[],
    errors: &[],
    see: &[],
};

struct Topic {
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    details: &'static str,
    examples: &'static [(&'static str, &'static str)],
    see: &'static [&'static str],
}

/// Commands that Parley runs itself through `parley team`.
const INTERNAL: [&str; 6] = [
    "hook",
    "refresh-agy",
    "refresh-quota",
    "request-start",
    "serve",
    "wake-grok",
];
/// They explain in their own words that they are not commands.
const OTHER_CLI: [&str; 2] = ["agy", "antigravity"];
/// Without a subcommand these show their description.
const GROUPS: [&str; 2] = ["memory", "requests"];
/// The only answer to commands and options that Parley used to have.
pub(super) const REMOVED: &str = "Ta funkcja została usunięta z Parley.";

fn find(name: &str) -> Option<&'static Entry> {
    COMMANDS.iter().find(|e| e.name == name)
}

fn find_topic(name: &str) -> Option<&'static Topic> {
    TOPICS
        .iter()
        .find(|t| t.name == name || t.aliases.contains(&name))
}

fn children(name: &str) -> impl Iterator<Item = &'static Entry> {
    COMMANDS
        .iter()
        .filter(move |e| e.name.split_once(' ').is_some_and(|(p, _)| p == name))
}

fn is_flag(arg: &str) -> bool {
    matches!(arg, "--help" | "-h")
}

/// Answer a request for help or reject a command without a description.
/// Returns false when the command should run.
pub(super) fn handle(args: &[String], alias: bool) -> Result<bool> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let start = args.iter().take_while(|a| **a == "--no-monitor").count();
    let args = &args[start..];
    let Some((&action, rest)) = args.split_first() else {
        return Ok(false);
    };
    if action == "help" || is_flag(action) {
        let json = rest.contains(&"--json");
        let words: Vec<_> = rest
            .iter()
            .copied()
            .filter(|a| *a != "--json" && !is_flag(a))
            .collect();
        show(&words.join(" "), json)?;
        return Ok(true);
    }
    if OTHER_CLI.contains(&action) || (alias && INTERNAL.contains(&action)) {
        return Ok(false);
    }
    let Some(entry) = find(action).filter(|e| !e.name.contains(' ')) else {
        // An installed 1.x unit restarts the service after a failure. A clean
        // exit ends that loop.
        if action == "service" && rest.first() == Some(&"run") {
            eprintln!("{REMOVED}");
            return Ok(true);
        }
        bail!(unknown(action));
    };
    if super::launcher::HOSTS.contains(&action) {
        // Everything after the first argument of the CLI belongs to it.
        let own = |a: &&&str| matches!(**a, "--no-monitor" | "--private" | "--team-write");
        let first = rest.iter().find(|a| !own(a));
        if first.is_some_and(|a| is_flag(a)) {
            show(action, false)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let name = match rest.first() {
        Some(op) if find(&format!("{action} {op}")).is_some() => format!("{action} {op}"),
        Some(op) if children(action).next().is_some() && !op.starts_with('-') => {
            bail!(unknown(&format!("{action} {op}")));
        }
        _ => entry.name.to_owned(),
    };
    // A search phrase can contain the flag, so only the first word counts.
    let limit = if name == "memory search" {
        2
    } else {
        rest.len()
    };
    let asked = rest
        .iter()
        .take(limit)
        .take_while(|a| **a != "--")
        .any(|a| is_flag(a));
    if asked || (rest.is_empty() && GROUPS.contains(&action)) {
        show(&name, false)?;
        return Ok(true);
    }
    Ok(false)
}

fn unknown(name: &str) -> String {
    if matches!(
        name.split_whitespace().next(),
        Some(
            "service" | "wait" | "schedule" | "ps" | "attach" | "detach" | "stop" | "--background"
        )
    ) {
        return REMOVED.into();
    }
    let near = COMMANDS
        .iter()
        .map(|e| e.name)
        .chain(TOPICS.iter().map(|t| t.name))
        .map(|known| (distance(name, known), known))
        .filter(|(n, known)| *n <= 2 && *n < known.chars().count())
        .min_by_key(|(n, _)| *n);
    let hint = match near {
        Some((_, known)) => format!(" Czy chodziło o „{known}”?"),
        None => String::new(),
    };
    let list = match name.split_once(' ') {
        Some((parent, _)) if find(parent).is_some() => format!("parley help {parent}"),
        _ => "parley --help".into(),
    };
    let name: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
    format!("Nieznana komenda „{name}”.{hint} Listę pokaże {list}")
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<_> = b.chars().collect();
    let mut row: Vec<_> = (0..=b.len()).collect();
    for (i, x) in a.chars().take(80).enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let change = corner + usize::from(x != *y);
            corner = row[j + 1];
            row[j + 1] = change.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

fn show(name: &str, json: bool) -> Result<()> {
    let text = if json {
        document(name)?.to_string()
    } else if name.is_empty() {
        overview()
    } else if let Some(entry) = find(name) {
        describe(entry)
    } else if let Some(topic) = find_topic(name) {
        explain(topic)
    } else {
        bail!(unknown(name))
    };
    match writeln!(std::io::stdout().lock(), "{text}") {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}

fn overview() -> String {
    let mut out = String::from("parley  ·  jeden czat i zespół agentów\n");
    for e in COMMANDS.iter().filter(|e| !e.name.contains(' ')) {
        let mut name = String::from("parley");
        if !e.name.is_empty() {
            name.push(' ');
            name.push_str(e.name);
        }
        out.push_str(&format!("\n  {name:<18} {}", e.summary));
        let ops: Vec<_> = children(e.name)
            .filter_map(|c| c.name.split_once(' '))
            .map(|(_, op)| op)
            .collect();
        if !ops.is_empty() {
            out.push_str(&format!("\n{:21}{}", "", ops.join(" | ")));
        }
    }
    out.push_str("\n\nTematy\n");
    for t in TOPICS {
        out.push_str(&format!("\n  {:<18} {}", t.name, t.summary));
    }
    out.push_str(
        "\n
Składnia, przykłady i błędy    parley help KOMENDA lub parley KOMENDA --help
Opis tematu                    parley help TEMAT
Wszystko dla agentów           parley help --json

Podagenci: agy (Antigravity), claude, codex, grok, pi (LM Studio) i własne adaptery.
Treść zadań i wyniki mogą trafiać do dostawców wybranych CLI.",
    );
    out
}

fn parent(e: &Entry) -> Option<&'static Entry> {
    e.name.split_once(' ').and_then(|(p, _)| find(p))
}

impl Entry {
    fn text(&self, field: impl Fn(&Entry) -> &'static str) -> &'static str {
        match parent(self) {
            Some(p) if field(self).is_empty() => field(p),
            _ => field(self),
        }
    }

    fn scope(&self) -> (Scope, &'static str) {
        match parent(self) {
            Some(p) if self.scope.0 == Scope::Inherit => p.scope,
            _ => self.scope,
        }
    }

    fn caller(&self) -> (Caller, &'static str) {
        match parent(self) {
            Some(p) if self.caller.0 == Caller::Inherit => p.caller,
            _ => self.caller,
        }
    }
}

fn scope_label(scope: Scope) -> (&'static str, &'static str) {
    match scope {
        Scope::Project => ("project", "bieżący katalog projektu"),
        Scope::User => ("user", "wszystkie projekty użytkownika na tym komputerze"),
        Scope::Session => ("session", "jedna sesja"),
        Scope::None | Scope::Inherit => ("none", "nie dotyczy"),
    }
}

fn caller_label(caller: Caller) -> (&'static str, &'static str) {
    match caller {
        Caller::Anyone | Caller::Inherit => ("anyone", "agent lub użytkownik"),
        Caller::OnRequest => (
            "on_user_request",
            "użytkownik, a agent tylko na jego wyraźne polecenie",
        ),
        Caller::User => ("user_terminal", "tylko użytkownik w swoim terminalu"),
    }
}

/// Subcommands of a group by who may run them. Reading is open to everyone,
/// everything else changes data or starts work.
fn access(e: &Entry) -> Vec<(Caller, Vec<&'static str>)> {
    let mut out = Vec::new();
    for kind in [Caller::Anyone, Caller::OnRequest, Caller::User] {
        let ops: Vec<_> = children(e.name)
            .filter(|c| c.caller().0 == kind)
            .filter_map(|c| c.name.split_once(' '))
            .map(|(_, op)| op)
            .collect();
        if !ops.is_empty() {
            out.push((kind, ops));
        }
    }
    out
}

fn callers(e: &Entry) -> String {
    let (caller, more) = e.caller();
    let rows: Vec<_> = access(e)
        .iter()
        .map(|(kind, ops)| {
            let what = if *kind == Caller::Anyone {
                "Odczyt"
            } else {
                "Zmiany i uruchamianie"
            };
            format!("{what} ({}): {}", ops.join(", "), caller_label(*kind).1)
        })
        .collect();
    if rows.is_empty() {
        note(caller_label(caller).1, more)
    } else {
        note(&rows.join("\n"), more)
    }
}

fn section(out: &mut String, title: &str, body: &str) {
    if !body.is_empty() {
        out.push_str(&format!("\n\n{title}"));
        for line in body.lines() {
            out.push_str(&format!("\n  {line}"));
        }
    }
}

fn pairs(rows: &[(&str, &str)]) -> String {
    rows.iter()
        .map(|(a, b)| format!("{a}\n    {}", b.replace('\n', "\n    ")))
        .collect::<Vec<_>>()
        .join("\n")
}

fn note(label: &str, note: &str) -> String {
    if note.is_empty() {
        label.to_owned()
    } else {
        format!("{label}\n{note}")
    }
}

fn describe(e: &Entry) -> String {
    let title = if e.name.is_empty() {
        "parley".into()
    } else {
        format!("parley {}", e.name)
    };
    let mut out = format!("{title}  ·  {}", e.summary);
    if !e.details.is_empty() {
        out.push_str(&format!("\n\n{}", e.details));
    }
    section(&mut out, "Składnia", &e.usage.join("\n"));
    let ops: Vec<_> = children(e.name)
        .filter(|_| !e.name.is_empty())
        .map(|c| (c.name, c.summary))
        .collect();
    section(&mut out, "Podkomendy", &pairs(&ops));
    section(&mut out, "Opcje i argumenty", &pairs(e.options));
    section(&mut out, "Domyślnie", e.defaults);
    let (scope, more) = e.scope();
    section(&mut out, "Zasięg", &note(scope_label(scope).1, more));
    section(&mut out, "Kiedy działa", e.text(|e| e.effect));
    section(&mut out, "Kto może wykonać", &callers(e));
    section(&mut out, "Wynik", e.text(|e| e.output));
    section(&mut out, "Przykłady", &pairs(e.examples));
    section(&mut out, "Typowe błędy", &pairs(e.errors));
    section(&mut out, "Zobacz też", &related(e.see));
    out
}

fn explain(t: &Topic) -> String {
    let mut out = format!("{}  ·  {}\n\n{}", t.name, t.summary, t.details);
    section(&mut out, "Przykłady", &pairs(t.examples));
    section(&mut out, "Zobacz też", &related(t.see));
    out
}

fn related(names: &[&str]) -> String {
    names
        .iter()
        .map(|n| format!("parley help {n}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Always the same shape, also for a single command or topic.
fn document(name: &str) -> Result<Value> {
    let commands: Vec<_> = COMMANDS
        .iter()
        .filter(|e| name.is_empty() || e.name == name || e.name.starts_with(&format!("{name} ")))
        .map(command)
        .collect();
    let topics: Vec<_> = TOPICS
        .iter()
        .filter(|t| {
            name.is_empty()
                || (commands.is_empty() && find_topic(name).is_some_and(|x| x.name == t.name))
        })
        .map(|t| {
            json!({"name":t.name, "aliases":t.aliases, "summary":t.summary,
                "description":t.details, "examples":examples(t.examples), "see_also":t.see})
        })
        .collect();
    if commands.is_empty() && topics.is_empty() {
        bail!(unknown(name));
    }
    Ok(json!({"schema":"parley-help", "version":FORMAT,
        "parley_version":env!("CARGO_PKG_VERSION"), "commands":commands, "topics":topics}))
}

fn examples(rows: &[(&str, &str)]) -> Vec<Value> {
    rows.iter()
        .map(|(a, b)| json!({"command":a, "description":b}))
        .collect()
}

fn command(e: &Entry) -> Value {
    let options: Vec<_> = e
        .options
        .iter()
        .map(|(a, b)| json!({"name":a, "description":b}))
        .collect();
    let errors: Vec<_> = e
        .errors
        .iter()
        .map(|(a, b)| json!({"message":a, "fix":b}))
        .collect();
    let (scope, scope_note) = e.scope();
    let (caller, caller_note) = e.caller();
    // Empty for a command without subcommands.
    let subcommands: Vec<_> = access(e)
        .iter()
        .map(|(kind, ops)| {
            json!({"access":if *kind == Caller::Anyone { "read" } else { "change" },
                "kind":caller_label(*kind).0, "names":ops})
        })
        .collect();
    json!({"name":e.name, "parent":parent(e).map(|p| p.name), "summary":e.summary,
        "usage":e.usage, "description":e.details, "options":options, "defaults":e.defaults,
        "scope":{"kind":scope_label(scope).0, "note":scope_note},
        "takes_effect":e.text(|e| e.effect),
        "caller":{"kind":caller_label(caller).0, "note":caller_note,
            "subcommands":subcommands},
        "output":e.text(|e| e.output), "examples":examples(e.examples), "errors":errors,
        "see_also":e.see})
}

#[cfg(test)]
mod tests {
    use super::*;

    // The patterns of the dispatcher, read from its source.
    fn dispatched() -> Vec<&'static str> {
        let source = include_str!("launcher.rs");
        let body = source.split_once("pub(crate) fn run(").unwrap().1;
        let body = body.split_once("match action.as_str() {").unwrap().1;
        let body = body.split_once("\n    }\n}").unwrap().0;
        body.lines()
            .filter_map(|line| line.strip_prefix("        \""))
            .filter_map(|line| line.split_once("=>"))
            .flat_map(|(arm, _)| {
                let names = arm.split(" if ").next().unwrap();
                names.split('|').map(|s| s.trim().trim_matches('"'))
            })
            .collect()
    }

    #[test]
    fn every_dispatched_command_has_a_description() {
        let names = dispatched();
        assert!(names.contains(&"notify") && names.contains(&"resume"));
        for name in &names {
            assert!(
                find(name).is_some() || INTERNAL.contains(name) || OTHER_CLI.contains(name),
                "no description of {name}"
            );
        }
        for host in crate::team::launcher::HOSTS {
            assert!(find(host).is_some());
        }
        for e in COMMANDS.iter().filter(|e| !e.name.contains(' ')) {
            assert!(
                names.contains(&e.name)
                    || crate::team::launcher::HOSTS.contains(&e.name)
                    // The menu and what is answered before the dispatcher.
                    || ["", "help", "quota", "--version"].contains(&e.name),
                "{} is described but not dispatched",
                e.name
            );
        }
    }

    #[test]
    fn descriptions_are_complete_and_refer_to_known_entries() {
        for e in COMMANDS {
            let name = e.name;
            assert_eq!(COMMANDS.iter().filter(|x| x.name == name).count(), 1);
            assert!(!e.summary.is_empty() && !e.usage.is_empty(), "{name}");
            assert!(!e.examples.is_empty(), "{name}: examples");
            assert!(!e.text(|e| e.output).is_empty(), "{name}: output");
            assert!(!e.text(|e| e.effect).is_empty(), "{name}: effect");
            assert!(e.scope().0 != Scope::Inherit, "{name}: scope");
            assert!(e.caller().0 != Caller::Inherit, "{name}: caller");
            assert!(name.is_empty() || !name.contains(' ') || parent(e).is_some());
            for used in e.usage {
                assert!(used.starts_with("parley"), "{name}: {used}");
            }
            for see in e.see {
                assert!(
                    find(see).or(None).is_some() || find_topic(see).is_some(),
                    "{see}"
                );
            }
        }
        for t in TOPICS {
            assert!(find(t.name).is_none() && !t.details.is_empty());
            for see in t.see {
                assert!(find(see).is_some() || find_topic(see).is_some(), "{see}");
            }
        }
    }

    #[test]
    fn unknown_names_suggest_the_nearest_one() {
        assert!(unknown("quta").contains("„quota”"));
        assert!(unknown("requests lnk").contains("„requests link”"));
        assert!(unknown("requests lnk").ends_with("parley help requests"));
        let far = unknown("frobnicate");
        assert!(!far.contains("Czy chodziło") && far.ends_with("parley --help"));
    }
}
