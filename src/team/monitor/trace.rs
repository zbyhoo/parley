use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) fn strip(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(mut c) = chars.next() {
        if c == '\x1b' {
            let Some(next) = chars.next() else { break };
            c = match next {
                '[' => '\u{9b}',
                ']' | 'P' | 'X' | '^' | '_' => '\u{9d}',
                _ => continue,
            };
        }
        match c {
            '\u{9b}' => {
                chars.by_ref().find(|c| ('@'..='~').contains(c));
            }
            '\u{9d}' | '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => {
                while let Some(ch) = chars.next() {
                    if matches!(ch, '\x07' | '\u{9c}')
                        || (ch == '\x1b' && chars.next() == Some('\\'))
                    {
                        break;
                    }
                }
            }
            '\n' => out.push('\n'),
            '\t' => out.push(' '),
            '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => {}
            c if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}

/// True for something that looks like a secret value, not for a sentence about
/// tokens or passwords. Checks also the parts that a terminal would hide.
pub(in crate::team) fn contains_secret(text: &str) -> bool {
    !secrets(text).is_empty() || !secrets(&strip(text)).is_empty()
}

/// First word of a value.
struct Word<'a> {
    text: &'a str,
    end: usize,
    quoted: bool,
}

impl<'a> Word<'a> {
    fn first(rest: &'a str) -> Self {
        let value =
            rest.trim_start_matches(|c: char| c.is_whitespace() || "\"'`\\*|>=".contains(c));
        let start = rest.len() - value.len();
        let mut text = value
            .split(|c: char| c.is_whitespace() || "\"'`\\,;".contains(c))
            .next()
            .unwrap_or_default();
        // A value below its name stands alone. Otherwise it is the next sentence.
        if rest[..start].contains('\n') {
            let line = value.lines().next().unwrap_or_default();
            let tail = |c: char| c.is_whitespace() || "\"'`\\,;}".contains(c);
            if text.ends_with(':') || !line[text.len()..].trim_matches(tail).is_empty() {
                text = "";
            }
        }
        Self {
            text,
            end: start + text.len(),
            quoted: rest[..start].ends_with(['"', '\'', '`']),
        }
    }

    /// Code that gives a value, a placeholder or a path.
    fn code(&self) -> bool {
        let s = self.text;
        s.starts_with(['{', '<'])
            || s.strip_prefix('$')
                .is_some_and(|s| !s.starts_with(|c: char| c.is_ascii_digit()))
            || (s.contains('/') && (s.contains('.') || s.starts_with(['/', '~'])))
            || (!self.quoted
                && (s.starts_with('&') || s.contains("::") || s.contains(['(', '[', '<', '{'])))
    }

    /// Letters with digits. Also capitals, but only if they are not in a sentence.
    fn secret(&self, tight: bool) -> bool {
        let s = self.text;
        s.chars().count() >= 6
            && !self.code()
            && ((s.contains(char::is_alphabetic) && s.contains(|c: char| c.is_ascii_digit()))
                || ((tight || self.quoted) && s.chars().all(|c| c.is_ascii_uppercase())))
    }

    /// Long and not a plain word, enough after `Bearer`.
    fn long(&self) -> bool {
        let s = self.text.trim_matches(|c: char| !c.is_alphanumeric());
        !self.code() && s.len() >= 12 && s.chars().skip(1).any(|c| !c.is_lowercase())
    }

    /// `user:password`
    fn login(&self) -> bool {
        !self.code()
            && self
                .text
                .split_once(':')
                .is_some_and(|(_, s)| !s.is_empty() && !s.starts_with(['$', '{', '<']))
    }
}

/// Places of secret values, each with its name. The look of the value decides.
fn secrets(s: &str) -> Vec<Range<usize>> {
    const NAMES: [&str; 27] = [
        // A bare "key" is too common. In a URL query it carries an API key.
        "?key",
        "&key",
        "token",
        "password",
        "passwd",
        "pwd",
        "pass",
        "secret",
        "api_key",
        "api-key",
        "apikey",
        "api key",
        "access_key",
        "access-key",
        "secret_key",
        "secret-key",
        "private_key",
        "private-key",
        "--key",
        "credential",
        "credentials",
        "cookie",
        "x-auth",
        "authorization",
        "hasło",
        "sekret",
        "klucz api",
    ];
    const FLAGS: [&str; 6] = [
        "bearer",
        "--token",
        "--password",
        "--pass",
        "--api-key",
        "--key",
    ];
    const PREFIXES: [&str; 21] = [
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "AGE-SECRET-KEY-",
        "sk-",
        "ghp_",
        "gho_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxs-",
        "xoxa-",
        "npm_",
        "hf_",
        "AKIA",
        "ASIA",
        "AIza",
        "eyJ",
    ];

    // Both forms of each letter take the same bytes, so positions stay valid.
    let lower = s.to_ascii_lowercase().replace('Ł', "ł");
    let offset = |part: &str| part.as_ptr() as usize - s.as_ptr() as usize;
    let line = |at: usize| s[at..].lines().next().unwrap_or_default();
    let mut found = Vec::new();

    // `name = value` or `name: value`, but not `token::new` or `token == x`.
    for (i, sep) in s.match_indices(['=', ':']) {
        let mut at = i + 1;
        let name = lower[..i].trim_end_matches([' ', '\t', '"', '\'', '`', '\\', '*']);
        let known = NAMES.iter().filter(|n| name.ends_with(**n));
        let Some(len) = known.map(|n| n.len()).max() else {
            continue;
        };
        if s[at..].starts_with(sep) {
            continue;
        }
        let tight = !s[at..].starts_with(char::is_whitespace);
        // `API_KEY=value`, as in a shell or an .env file.
        let env = sep == "=" && tight && s[..i].ends_with(char::is_uppercase);
        // Only YAML and JSON put a value below its name.
        let value = |at: usize| Word::first(if sep == ":" { &s[at..] } else { line(at) });
        let mut word = value(at);
        let scheme = name.ends_with("authorization")
            && ["basic", "bearer", "digest", "token"]
                .contains(&word.text.to_ascii_lowercase().as_str());
        if scheme {
            at += word.end;
            word = value(at);
        }
        if word.secret(tight || scheme)
            || (scheme && word.long())
            || (env && word.text.len() >= 12 && !word.code())
        {
            found.push(name.len() - len..at + word.end);
        }
    }

    let mut curl = false;
    for word in s.split_whitespace() {
        curl |= word.ends_with("curl");
        let end = offset(word) + word.len();
        let marker = &lower[end - word.len()..end];
        let flag = FLAGS.iter().find(|f| marker.ends_with(**f));
        let user = curl && matches!(word, "-u" | "--user");
        if flag.is_none() && !user {
            continue;
        }
        let value = Word::first(line(end));
        if value.secret(true)
            || (flag == Some(&"bearer") && value.long())
            || (user && value.login())
        {
            let start = end - flag.map_or(word.len(), |f| f.len());
            found.push(start..end + value.end);
        }
    }

    for word in s.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_')) {
        let mut known = PREFIXES.iter().filter_map(|p| word.strip_prefix(*p));
        if word.len() >= 12
            && known
                .any(|rest| rest.contains(|c: char| c.is_ascii_digit() || c.is_ascii_uppercase()))
        {
            found.push(offset(word)..offset(word) + word.len());
        }
    }

    for (i, _) in s.match_indices("://") {
        let host = s[i + 3..].split(['/', '?', '#', ' ', '\n']).next();
        if let Some((text, _)) = host.and_then(|host| host.rsplit_once('@')) {
            let user = Word {
                text,
                end: text.len(),
                quoted: false,
            };
            if user.login() {
                found.push(i + 3..i + 3 + user.end);
            }
        }
    }

    for (i, _) in lower.match_indices("-----begin") {
        let title = lower[i..].lines().next().unwrap_or_default();
        if title.contains("private key") {
            found.push(i..s.len());
            break;
        }
    }
    found
}

/// Blocks with private reasoning. Not secrets, but nobody should read them.
fn reasoning(s: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    for tag in ["analysis", "think", "reasoning"] {
        for (i, _) in s.match_indices(&format!("<{tag}")) {
            let end = s[i..].find(&format!("</{tag}"));
            found.push(i..end.map_or(s.len(), |n| i + n));
            if end.is_none() {
                break;
            }
        }
    }
    for field in ["\"thinking\"", "\"reasoning\"", "\"encrypted_content\""] {
        found.extend(s.match_indices(field).map(|(i, _)| i..i + field.len()));
    }
    found
}

// Hide a secret with its name up to the end of the line. Text before it and the
// next lines stay readable. Never try to reconstruct hidden text.
pub(in crate::team) fn clean(text: &str) -> String {
    let capped = &text[..text.floor_char_boundary(text.len().min(32768))];
    let full = strip(capped);
    let mut hidden = secrets(&full);
    hidden.extend(reasoning(&full));
    hidden.sort_by_key(|range| range.start);
    let mut s = String::new();
    let mut at = 0;
    for range in hidden {
        if range.end <= at {
            continue;
        }
        if range.start >= at {
            s.push_str(&full[at..range.start]);
            s.push_str("[ukryto]");
        }
        at = full[range.end..]
            .find('\n')
            .map_or(full.len(), |n| range.end + n);
    }
    s.push_str(&full[at..]);
    if s.len() > 4096 || capped.len() != text.len() {
        s.truncate(s.floor_char_boundary(s.len().min(4096)));
        s.push_str("… [ucięto]");
    }
    s
}

#[derive(Default, Serialize, Deserialize)]
pub(in crate::team) struct Operation {
    pub ms: u64,
    /// With arguments, only for the owner's terminal.
    pub what: String,
    pub end: Option<u64>,
    pub result: String,
    /// Safe for a model: the kind of work and a file, program or tool name.
    #[serde(skip)]
    pub brief: String,
    #[serde(skip)]
    pub failed: bool,
    #[serde(skip)]
    id: Option<u64>,
    #[serde(skip)]
    call: bool,
    #[serde(skip)]
    signature: Option<u64>,
    /// Becomes the signature if the call ends without any arguments.
    #[serde(skip)]
    bare: Option<u64>,
}

/// Time since the last CLI event and the moment of the last look at it.
struct Silence(Cell<Duration>, Cell<Instant>);

impl Default for Silence {
    fn default() -> Self {
        Self(Cell::default(), Cell::new(Instant::now()))
    }
}

impl Silence {
    // The team looks many times per second. After a longer gap the computer was
    // probably asleep, so nobody can blame the CLI for it.
    fn until(&self, now: Instant) -> Duration {
        let gap = now.saturating_duration_since(self.1.replace(now));
        if gap <= Duration::from_secs(10) {
            self.0.set(self.0.get() + gap);
        }
        self.0.get()
    }
}

#[derive(Default)]
pub(in crate::team) struct Trace {
    pub(in crate::team) ops: VecDeque<Operation>,
    silence: Silence,
    pub total: u32,
    recent: VecDeque<u64>,
    pub(super) clipped: bool,
}

fn hash<T: Hash>(data: T) -> u64 {
    let mut h = DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

fn output(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return clean(s);
    }
    let mut text = String::new();
    for block in v
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "text")
    {
        if let Some(t) = block["text"].as_str() {
            if !text.is_empty() {
                text.push('\n')
            }
            text.push_str(&t[..t.floor_char_boundary(t.len().min(8192))]);
            if text.len() > 4096 {
                break;
            }
        }
    }
    clean(&text)
}

fn describe(name: &str, args: &Value) -> String {
    let mut fields = vec![clean(name)];
    if let Some(s) = args.as_str() {
        fields.push(clean(s))
    }
    for key in [
        "command",
        "cmd",
        "file_path",
        "path",
        "file",
        "target_file",
        "TargetFile",
        "AbsolutePath",
        "Path",
        "CommandLine",
        "pattern",
        "query",
        "url",
        "offset",
        "limit",
        "start_line",
        "end_line",
        "line",
        "glob",
        "cwd",
        "server",
        "tool",
        "name",
        "agent",
        "changes",
    ] {
        match &args[key] {
            Value::String(s) => fields.push(format!("{key}={}", clean(s))),
            Value::Number(n) => fields.push(format!("{key}={n}")),
            Value::Array(a) if key == "changes" => {
                for change in a.iter().take(32) {
                    if let Some(path) = change["path"].as_str() {
                        fields.push(clean(path))
                    }
                }
            }
            _ => (),
        }
    }
    if name == "MCP" && args["arguments"].is_object() {
        fields.push(describe("args", &args["arguments"]));
    }
    clean(&fields.join(" "))
}

fn program_name(token: &str) -> Option<&str> {
    let plain = |c: u8| c.is_ascii_alphanumeric() || b"-_.+".contains(&c);
    let dir_ok = |c: u8| plain(c) || b"/@~".contains(&c);
    let name = match token.rsplit_once('/') {
        Some((dir, name)) if dir.bytes().all(dir_ok) && name.bytes().all(plain) => name,
        None if token.bytes().all(plain) => token,
        _ => return None,
    };
    (!name.is_empty()).then_some(name)
}

pub(in crate::team) fn terminal_brief(cmd: &str) -> String {
    let trimmed = cmd.trim();
    let body = trimmed
        .split_once(char::is_whitespace)
        .and_then(|(head, rest)| {
            let shell = program_name(head)?;
            if !matches!(
                shell,
                "sh" | "bash"
                    | "zsh"
                    | "dash"
                    | "fish"
                    | "ksh"
                    | "ash"
                    | "csh"
                    | "tcsh"
                    | "mksh"
                    | "rbash"
            ) {
                return None;
            }
            let (flag, after) = rest.trim_start().split_once(char::is_whitespace)?;
            let script = if matches!(flag, "-c" | "-lc" | "-cl" | "-ic" | "-lic") {
                after
            } else if flag == "-l" {
                let (next, script) = after.trim_start().split_once(char::is_whitespace)?;
                if next == "-c" { script } else { return None }
            } else {
                return None;
            };
            let s = script.trim();
            Some(
                s.strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
                    .or_else(|| s.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
                    .or_else(|| s.strip_prefix(['\'', '"']))
                    .unwrap_or(s),
            )
        })
        .unwrap_or(trimmed);
    let token = body.split_whitespace().next().unwrap_or_default();
    if let Some(program) = program_name(token) {
        format!("terminal · {program}")
    } else {
        "terminal".into()
    }
}

fn brief(name: &str, args: &Value) -> String {
    let first = |keys: &[&str]| keys.iter().find_map(|k| args[*k].as_str());
    let path = first(&[
        "file_path",
        "path",
        "file",
        "target_file",
        "TargetFile",
        "AbsolutePath",
        "Path",
    ])
    .or(args["changes"][0]["path"].as_str())
    .unwrap_or_default();
    let path = std::env::current_dir()
        .ok()
        .and_then(|dir| Path::new(path).strip_prefix(dir).ok()?.to_str())
        .unwrap_or(path);
    let what = match name.to_lowercase().as_str() {
        "read" | "read_file" | "view_file" => format!("czyta {path}"),
        "write" | "write_file" | "write_to_file" => format!("zapisuje {path}"),
        "edit" | "multiedit" | "edit_file" | "replace_file_content" | "edycja" => {
            format!("edytuje {path}")
        }
        "ls" | "list_dir" | "find" | "find_by_name" | "glob" | "grep" | "grep_search" => {
            format!("przeszukuje {path}")
        }
        "szukanie" | "websearch" | "web_search" | "webfetch" => "korzysta z sieci".into(),
        "terminal" | "bash" | "run_command" | "run_terminal_command" => {
            terminal_brief(first(&["command", "cmd", "CommandLine"]).unwrap_or_default())
        }
        "search_tool" => "szuka narzędzia".into(),
        "use_tool" => "używa narzędzia".into(),
        "mcp" => format!("MCP · {}", args["tool"].as_str().unwrap_or("narzędzie")),
        "?" => "wywołuje narzędzie".into(),
        "wynik bez wywołania" => "wynik narzędzia".into(),
        _ => format!("wywołuje {name}"),
    };
    clean(what.trim()).replace('\n', " ")
}

pub(in crate::team) fn repeats(times: &[u64], now: u64) -> usize {
    let count = times
        .iter()
        .filter(|&&ms| now.checked_sub(ms).is_some_and(|age| age <= 60000))
        .count();
    if count >= 4 { count } else { 0 }
}

// Asking for news again and again is how an agent waits, not a loop.
fn waits(name: &str, args: &Value) -> bool {
    let tool = match name {
        "MCP" => args["tool"].as_str().unwrap_or_default(),
        _ => name,
    };
    tool == "wait" || tool.ends_with("_wait") || tool.ends_with("wait_agent")
}

fn meaningful(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => a.iter().any(meaningful),
        Value::Object(o) => o.values().any(meaningful),
        _ => true,
    }
}

impl Trace {
    pub(in crate::team) fn silent(&self) -> Duration {
        self.silence.until(Instant::now())
    }

    /// Whether an operation has started and not reported its end.
    pub(in crate::team) fn open(&self) -> bool {
        self.ops.iter().any(|op| op.end.is_none())
    }

    /// The newest open operation, or the last one that ended within 3 s.
    pub(super) fn doing(&self, now: u64) -> Option<&str> {
        let calls = || self.ops.iter().filter(|op| op.call);
        let age = |op: &Operation| now.checked_sub(op.end?);
        let recent = |op: &&Operation| age(op).is_some_and(|ms| ms <= 3000);
        calls()
            .rfind(|op| op.end.is_none())
            .or_else(|| calls().filter(recent).max_by_key(|op| op.end))
            .map(|op| op.brief.as_str())
            .filter(|brief| !brief.is_empty())
    }

    pub(in crate::team) fn repeated_at(&self) -> Vec<u64> {
        let mut calls = self.ops.iter().rev().filter(|o| o.call).peekable();
        let Some(last) = calls.peek().and_then(|op| op.signature.or(op.bare)) else {
            return Vec::new();
        };
        calls
            .take_while(|op| op.signature.or(op.bare) == Some(last))
            // Without arguments only a finished call counts.
            .filter(|op| op.signature.is_some())
            .map(|op| op.ms)
            .collect()
    }

    #[cfg(test)]
    fn repeats(&self, now: u64) -> usize {
        repeats(&self.repeated_at(), now)
    }

    fn call(
        &mut self,
        ms: u64,
        id: Option<u64>,
        name: &str,
        args: &Value,
        // Whether it failed and the text of the result.
        done: Option<(bool, String)>,
        count: bool,
    ) {
        self.call_with(ms, id, name, args, done, count, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn call_with(
        &mut self,
        ms: u64,
        id: Option<u64>,
        name: &str,
        args: &Value,
        // Whether it failed and the text of the result.
        done: Option<(bool, String)>,
        count: bool,
        track_repeats: bool,
    ) {
        let existing = id.and_then(|id| self.ops.iter_mut().find(|op| op.id == Some(id)));
        let complete = match name {
            "terminal" => meaningful(&args["command"]),
            "MCP" => meaningful(&args["tool"]) && meaningful(&args["arguments"]),
            "?" => false,
            _ => meaningful(args),
        };
        // Codex lists edited files, but not the changes, so edits of one file
        // look the same. Sanitized Grok frames carry no distinguishing arguments.
        let key =
            (track_repeats && name != "edycja" && !waits(name, args)).then(|| hash((name, args)));
        let signature = key.filter(|_| complete);
        let bare = key.filter(|_| {
            !complete
                && match name {
                    "terminal"
                    | "run_terminal_command"
                    | "search_tool"
                    | "use_tool"
                    | "szukanie"
                    | "?"
                    | "wynik bez wywołania" => false,
                    "MCP" => meaningful(&args["tool"]),
                    _ => true,
                }
        });
        let op = if let Some(op) = existing {
            if op.end.is_some() {
                return;
            }
            if complete && (op.signature.is_none() || done.is_none()) {
                op.signature = signature;
                op.what = describe(name, args);
                op.brief = brief(name, args);
            }
            op
        } else {
            if !count && done.is_none() {
                return;
            }
            if let Some(id) = id {
                if self.recent.contains(&id) {
                    return;
                }
                if self.recent.len() == 1024 {
                    self.recent.pop_front();
                }
                self.recent.push_back(id);
            }
            if self.ops.len() == 48 {
                self.ops.pop_front();
                self.clipped = true;
            }
            if count {
                self.total = self.total.saturating_add(1)
            }
            self.ops.push_back(Operation {
                ms,
                id,
                what: describe(name, args),
                brief: brief(name, args),
                call: count,
                signature,
                bare,
                ..Default::default()
            });
            self.ops.back_mut().unwrap()
        };
        if let Some((failed, result)) = done {
            op.signature = op.signature.or(op.bare);
            op.end = Some(ms);
            op.failed = failed;
            op.result = clean(&result);
        }
    }

    pub fn observe(&mut self, v: &Value, ms: u64) {
        // Any CLI event is progress, also private reasoning. Its text stays here.
        if v["type"].is_string() || v["event"].is_string() {
            self.silence = Silence::default();
        }
        let key = |cli: &str, id: &Value| match id {
            Value::String(s) if !s.is_empty() => Some(hash((cli, s))),
            Value::Number(n) => Some(hash((cli, n))),
            _ => None,
        };
        let result = |bad: bool, data: &Value| {
            let word = if bad { "błąd" } else { "koniec" };
            (bad, format!("{word} {}", output(data)))
        };
        let content = || v["message"]["content"].as_array().into_iter().flatten();
        match v["type"].as_str().unwrap_or("") {
            kind @ ("item.started" | "item.updated" | "item.completed") => {
                let i = &v["item"];
                let done = kind == "item.completed";
                let (name, args) = match i["type"].as_str() {
                    Some("command_execution") => {
                        ("terminal", json!({"command":i["command"],"cwd":i["cwd"]}))
                    }
                    Some("file_change") => ("edycja", json!({"changes":i["changes"]})),
                    Some("web_search") => ("szukanie", i["query"].clone()),
                    Some("mcp_tool_call") => (
                        "MCP",
                        json!({"tool":i["tool"],"server":i["server"],"arguments":i["arguments"]}),
                    ),
                    _ => return,
                };
                let id = key("codex", &i["id"]);
                let end = done.then(|| {
                    let mut r = i["status"].as_str().unwrap_or("koniec").to_owned();
                    if let Some(code) = i["exit_code"].as_i64() {
                        r.push_str(&format!(" exit={code}"))
                    }
                    for field in [
                        &i["aggregated_output"],
                        &i["result"]["content"],
                        &i["error"]["message"],
                    ] {
                        let s = output(field);
                        if !s.is_empty() {
                            r.push(' ');
                            r.push_str(&s)
                        }
                    }
                    let failed = matches!(i["status"].as_str(), Some("failed" | "declined"))
                        || i["exit_code"].as_i64().is_some_and(|code| code != 0)
                        || !i["error"].is_null();
                    (failed, r)
                });
                self.call(
                    ms,
                    id,
                    name,
                    &args,
                    end,
                    kind == "item.started" || (done && id.is_some()),
                );
            }
            "assistant" => {
                for b in content().filter(|b| b["type"] == "tool_use") {
                    self.call(
                        ms,
                        key("claude", &b["id"]),
                        b["name"].as_str().unwrap_or("?"),
                        &b["input"],
                        None,
                        true,
                    );
                }
            }
            "user" => {
                for b in content().filter(|b| b["type"] == "tool_result") {
                    self.call(
                        ms,
                        key("claude", &b["tool_use_id"]),
                        "wynik bez wywołania",
                        &Value::Null,
                        Some(result(b["is_error"] == true, &b["content"])),
                        false,
                    );
                }
            }
            "tool_execution_start" => self.call(
                ms,
                key("pi", &v["toolCallId"]),
                v["toolName"].as_str().unwrap_or("?"),
                &v["args"],
                None,
                true,
            ),
            "tool_execution_end" => self.call(
                ms,
                key("pi", &v["toolCallId"]),
                "wynik bez wywołania",
                &Value::Null,
                Some(result(
                    v["isError"] == true,
                    v["result"].get("content").unwrap_or(&v["result"]),
                )),
                false,
            ),
            "tool_call" | "tool_call_update" => {
                let Some(id) = key("grok", &v["toolCallId"]) else {
                    return;
                };
                let is_start = v["type"] == "tool_call";
                let done = match v["status"].as_str() {
                    Some("completed") => Some((false, "koniec".to_owned())),
                    Some("failed" | "error" | "rejected" | "denied") => {
                        Some((true, "błąd".to_owned()))
                    }
                    Some("cancelled" | "canceled") => Some((true, "anulowano".to_owned())),
                    // pending, running, in_progress or missing status keep the span open.
                    _ => None,
                };
                let raw_name = v["toolName"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        is_start
                            .then(|| grok_kind_name(v["kind"].as_str()))
                            .flatten()
                    });
                let sanitized_name = raw_name
                    .map(|s| super::label(&clean(s), 48))
                    .filter(|s| !s.is_empty());
                let name = sanitized_name.as_deref().unwrap_or("?");
                let mut args = json!({});
                if let Some(loc) = first_location(&v["locations"]) {
                    let safe = super::label(&clean(loc), 120);
                    if !safe.is_empty() {
                        args["path"] = json!(safe);
                    }
                }
                self.call_with(ms, Some(id), name, &args, done, is_start, false);
            }
            _ if v["event"] == "step_update" && v["step_update"]["step_type"] == "tool" => {
                let s = &v["step_update"];
                let id = key("agy", &s["step_index"]);
                let info = &s["tool_info"];
                let done = matches!(
                    s["state"].as_str(),
                    Some(
                        "DONE" | "FAILED" | "ERROR" | "PERMISSION_DENIED" | "CANCELLED" | "SKIPPED"
                    )
                );
                let end = done.then(|| {
                    result(
                        s["state"] != "DONE",
                        info.get("result")
                            .or(info.get("output"))
                            .unwrap_or(&s["result"]),
                    )
                });
                self.call(
                    ms,
                    id,
                    s["tool_name"].as_str().unwrap_or("?"),
                    &info["parameters"],
                    end,
                    id.is_some() || s["state"] == "STARTED",
                );
            }
            _ => (),
        }
    }
}
fn grok_kind_name(kind: Option<&str>) -> Option<&'static str> {
    match kind? {
        "read" => Some("read_file"),
        "edit" | "write" => Some("write"),
        "search" => Some("grep"),
        "execute" | "shell" | "terminal" => Some("run_terminal_command"),
        _ => None,
    }
}

fn first_location(v: &Value) -> Option<&str> {
    if let Some(s) = v.as_str().filter(|s| !s.trim().is_empty()) {
        return Some(s);
    }
    for item in v.as_array()? {
        if let Some(s) = item.as_str().filter(|s| !s.trim().is_empty()) {
            return Some(s);
        }
        if let Some(s) = item["path"].as_str().filter(|s| !s.trim().is_empty()) {
            return Some(s);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_distinct_calls_with_identical_full_arguments_count() {
        let mut t = Trace::default();
        for n in 1..=4 {
            let item = json!({"id":n.to_string(),"type":"command_execution","command":"ls foo"});
            for kind in [
                "item.started",
                "item.updated",
                "item.completed",
                "item.completed",
            ] {
                t.observe(&json!({"type":kind,"item":item}), n * 1000);
            }
            assert_eq!(t.total, n as u32);
        }
        assert_eq!(t.repeats(5000), 4);
        assert_eq!(t.repeats(5000), 4);
        assert_eq!(t.repeats(66000), 0);
        for n in 1..=5 {
            t.observe(&json!({"type":"tool_execution_start","toolName":"read","args":{"path":"a","offset":n}}),6000);
        }
        assert_eq!(t.repeats(6000), 0);
        for _ in 0..5 {
            t.observe(&json!({"event":"step_update","step_update":{"step_type":"tool","step_index":1,"tool_name":"read","tool_info":{"parameters":{"path":"B"}}}}),7000);
        }
        assert_eq!(t.total, 10);
        assert_eq!(t.repeats(7000), 0);
    }

    #[test]
    fn results_match_by_id_and_ignore_private_blocks() {
        let mut t = Trace::default();
        for id in ["a", "b"] {
            t.observe(&json!({"type":"assistant","message":{"content":[{"type":"thinking","text":"HIDDEN"},{"type":"tool_use","id":id,"name":"Read","input":{"file_path":id,"private":"HIDDEN"}}]}}),10);
        }
        for id in ["b", "a"] {
            t.observe(&json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":[{"type":"text","text":format!("ok-{id}")},{"type":"thinking","text":"HIDDEN"}]}]}}),20);
        }
        assert_eq!(t.ops.len(), 2);
        assert!(t.ops[0].result.contains("ok-a"));
        assert!(!serde_json::to_string(&t.ops).unwrap().contains("HIDDEN"));
    }

    #[test]
    fn delayed_parameters_do_not_turn_progress_into_repetitions() {
        let mut t = Trace::default();
        for n in 1..=4 {
            for (event, query) in [
                ("item.started", String::new()),
                ("item.completed", format!("query-{n}")),
            ] {
                t.observe(
                    &json!({"type":event,"item":{"id":n,"type":"web_search","query":query}}),
                    10,
                );
            }
        }
        assert_eq!(t.total, 4);
        assert_eq!(t.repeats(20), 0);
        assert!(t.ops.back().unwrap().what.contains("query-4"));
    }

    #[test]
    fn silence_ignores_sleep_and_ends_with_any_cli_event() {
        let s = Silence::default();
        let start = s.1.get();
        for (at, expected) in [(4, 4), (13, 13), (3600, 13), (3605, 18)] {
            let now = start + Duration::from_secs(at);
            assert_eq!(s.until(now), Duration::from_secs(expected));
        }
        let mut t = Trace::default();
        for (event, silent) in [
            (json!({"unknown":"CANARY"}), true),
            (json!(7), true),
            (
                json!({"type":"stream_event","event":{"delta":{"type":"thinking_delta"}}}),
                false,
            ),
            (json!({"event":"step_update"}), false),
        ] {
            t.silence.0.set(Duration::from_secs(400));
            t.observe(&event, 10);
            assert_eq!(t.silent() >= Duration::from_secs(400), silent, "{event}");
        }
    }

    #[test]
    fn briefs_name_the_work_without_arguments() {
        let inside = std::env::current_dir().unwrap().join("src/lib.rs");
        for (name, args, expected) in [
            ("Read", json!({"file_path":inside}), "czyta src/lib.rs"),
            (
                "read_file",
                json!({"Path":inside,"Query":"CANARY"}),
                "czyta src/lib.rs",
            ),
            (
                "write_file",
                json!({"Path":"a.rs","Content":"CANARY"}),
                "zapisuje a.rs",
            ),
            ("other", json!({"Path":"CANARY"}), "wywołuje other"),
            (
                "edycja",
                json!({"changes":[{"path":"a.rs"}]}),
                "edytuje a.rs",
            ),
            (
                "Grep",
                json!({"pattern":"CANARY","path":"src"}),
                "przeszukuje src",
            ),
            (
                "terminal",
                json!({"command":"/bin/zsh -lc 'cargo test CANARY'"}),
                "terminal · cargo",
            ),
            (
                "Bash",
                json!({"command":"KEY_FILE=CANARY make"}),
                "terminal",
            ),
            ("szukanie", json!("CANARY"), "korzysta z sieci"),
            (
                "MCP",
                json!({"tool":"list","arguments":{"q":"CANARY"}}),
                "MCP · list",
            ),
            ("Task", json!({"prompt":"CANARY"}), "wywołuje Task"),
        ] {
            assert_eq!(brief(name, &args), expected);
        }
        assert!(!brief("read", &json!({"path":"a\npassword=CANARY"})).contains("CANARY"));
    }

    #[test]
    fn a_finished_operation_is_named_for_3_s_and_not_after_a_clock_rewind() {
        let op = Operation {
            brief: "terminal · cargo".into(),
            call: true,
            end: Some(10_000),
            ..Default::default()
        };
        let mut t = Trace::default();
        t.ops.extend([op]);
        assert_eq!(t.doing(13_000), Some("terminal · cargo"));
        assert_eq!(t.doing(13_001), None);
        assert_eq!(t.doing(9_999), None);
        t.ops[0].end = None;
        assert_eq!(t.doing(9_999), Some("terminal · cargo"));
    }

    #[test]
    fn secret_value_differs_from_a_sentence_about_secrets() {
        for s in [
            "token counter shows 0",
            "Password prompt appears twice",
            "API key is not saved after restart",
            "Bearer authentication fails",
            "The secret scanner hides sk- and ghp_ prefixes",
            "npm_config_registry is ignored",
            "let next = token::read(); if token == next {}",
            r#"{"password":""}"#,
            "Clone from https://git@host/repo",
            "licznik tokenów pokazuje 0",
            "Błąd tokenu: licznik pokazuje 0",
            "Hasło znika po restarcie",
            "Klucz projektu: niepoprawny",
            "Nagłówek Authorization znika w src/team/route.rs",
            "Bearer: uwierzytelnianie nie działa",
            "pierwszy token: brak nawiasu",
            "Błędne hasło: zwróć 401",
            "Token: 0",
            "Popraw token:\nsrc/team2.rs gubi go po restarcie",
            "fn parse(token: &str)",
            "token: String",
            "let pwd = env::current_dir()?",
            "let token = read(items[0])?;",
            "f(token=access_token)",
            "max_token: 100",
            "TOKEN=$(cat file1)",
            "Authorization: Bearer ${ACCESS_TOKEN_1}",
            "deploy --token <TOKEN1234> --key KEY",
            "tests pass: 124/124",
        ] {
            assert!(!contains_secret(s), "{s}");
        }
        for s in [
            "token=CANARY",
            "TOKEN = CANARY1",
            "DB_PASS=CANARY",
            "API_KEY=hidden_test_value",
            "password:\n  hunter2\n",
            "token: |\n  abc123def",
            "{\"password\":\n  \"hunter2\"\n}",
            "secret-key: abc123def",
            "private-key = abc123def",
            "X-Auth: abc123def",
            "sk_live_CANARY012345",
            "sk_test_CANARY012345",
            "rk_live_CANARY012345",
            "AGE-SECRET-KEY-1CANARY",
            "deploy --pass hunter2",
            "deploy --key abc123def",
            "deploy --key=abc123def",
            "password: hunter2",
            r#"{"access_token": "CANARY"}"#,
            "Authorization: Basic dXNlcjpwYXNz",
            "Bearer confidential-canary",
            "parley --token abcd-1234-efgh",
            "my key is sk-CANARY-012345",
            "https://u:CANARY@host",
            "GET https://host/v1?token=abc123def failed",
            "https://host/v1?a=1&access_token=abc123def",
            "https://host/v1?key=abc123def",
            "Authorization: Bearer abc123def",
            "unknown option in --api-key abc123def",
            "TOKEN=abc123def",
            r#"{"token":"abc123def"}"#,
            "curl -u login:CANARY https://host",
            "a\n-----BEGIN PRIVATE KEY-----\nCANARY",
            "hasło: tajne123",
            "HASŁO = kanarek1",
            "Klucz API: abc123",
            "sekret=kanarek1",
            "Użyłem ghp_0123456789abcdef i nie działa",
        ] {
            assert!(contains_secret(s), "{s}");
        }
    }

    #[test]
    fn sanitize_before_truncating() {
        for s in ["task-1", "Kasia", "sort -u plik", "https://host/@scope/pkg"] {
            assert_eq!(clean(s), s);
            assert!(!contains_secret(s));
        }
        // Hidden characters neither split a marker nor hide a value.
        for s in [
            "pass\u{200b}word: hunter2",
            "a\u{1b}]52;sk-CANARY-012345\u{7}b",
        ] {
            assert!(contains_secret(s), "{s:?}");
        }
        for s in [
            r#"{"access_token":"CANARY"}"#,
            "DB_PASS=CANARY",
            "TOKEN = CANARY1",
            "curl -u login:CANARY",
        ] {
            assert!(!clean(s).contains("CANARY"))
        }
        for s in [
            "--token CANARY",
            "x\u{1b}]52;c;CANARY\u{7}",
            "api_key='CANARY'",
            "https://u:CANARY@host",
            "Authorization: Bearer CANARY",
            r#"{"password":"CANARY"}"#,
            "sk-CANARY-012345",
            "<think>CANARY</think>",
            "a\n-----BEGIN PRIVATE KEY-----\nCANARY",
        ] {
            assert!(!clean(s).contains("CANARY"), "{s}");
        }
        for s in [
            "Łódź hasło: CANARY1",
            "Łódź HASŁO=CANARY",
            "Łódź Sekret = CANARY1",
            "Łódź SEKRET=CANARY",
            "Łódź klucz API: CANARY1",
            "Łódź KLUCZ API=CANARY",
            r#"Łódź "hasło": "CANARY""#,
        ] {
            let shown = clean(s);
            assert!(shown.starts_with("Łódź "), "{s}");
            assert!(shown.ends_with("[ukryto]"), "{s}");
            assert!(!shown.contains("CANARY"), "{s}");
        }
        for s in [
            "Hasło znika po restarcie",
            "Sekret nie jest zapisany",
            "Klucz API nie działa",
        ] {
            assert_eq!(clean(s), s);
        }
        assert_eq!(clean("\x1b[31mhello\x1b[0m\u{202e}"), "hello");
    }

    #[test]
    fn only_the_line_with_a_secret_is_hidden() {
        for (s, expected) in [
            (
                "Pierwszy token jest pusty.\npassword nie działa\nThe secret is out\nAsia/Warsaw 12:00",
                "Pierwszy token jest pusty.\npassword nie działa\nThe secret is out\nAsia/Warsaw 12:00",
            ),
            (
                "a\ntoken=CANARY, reszta CANARY\nb\n--pass hunter2 c\nd",
                "a\n[ukryto]\nb\n[ukryto]\nd",
            ),
            ("password:\n  hunter2\nb", "[ukryto]\nb"),
            // Two secrets in one line, the second one ends in the next line.
            ("token=CANARY password:\nhunter2\nb", "[ukryto]\nb"),
            ("a <think>x\ny</think> z\nb", "a [ukryto]\nb"),
            (
                "a\n-----BEGIN RSA PRIVATE KEY-----\nx\n-----END RSA PRIVATE KEY-----\nb",
                "a\n[ukryto]",
            ),
        ] {
            assert_eq!(clean(s), expected);
        }
    }

    #[test]
    fn edits_without_content_and_waiting_are_not_a_loop() {
        let mut t = Trace::default();
        for n in 1..=4 {
            for kind in ["item.started", "item.completed"] {
                t.observe(
                    &json!({"type":kind,"item":{"id":n,"type":"file_change","status":"completed",
                    "changes":[{"path":"a.rs","kind":"update"}]}}),
                    n,
                );
            }
        }
        assert_eq!((t.total, t.repeats(5)), (4, 0));
        assert_eq!(t.ops[3].brief, "edytuje a.rs");
        for args in [json!({}), json!({"name":"A"})] {
            for n in 0..4 {
                let id = format!("{n}{args}");
                t.observe(
                    &json!({"type":"item.completed","item":{"id":id,"type":"mcp_tool_call",
                    "server":"parley_team","tool":"wait","arguments":args}}),
                    6,
                );
                t.observe(
                    &json!({"type":"assistant","message":{"content":[{"type":"tool_use",
                    "id":id,"name":"mcp__parley_team__wait_agent","input":args}]}}),
                    6,
                );
                t.observe(
                    &json!({"type":"user","message":{"content":[{"type":"tool_result",
                    "tool_use_id":id,"content":"ok"}]}}),
                    6,
                );
            }
        }
        assert_eq!(t.repeats(7), 0);
    }

    #[test]
    fn finished_calls_without_arguments_count() {
        for args in [json!({}), json!(null)] {
            let (mut codex, mut claude, mut pi) =
                (Trace::default(), Trace::default(), Trace::default());
            for n in 1..=4 {
                let item = json!({"id":n,"type":"mcp_tool_call","server":"s","tool":"list","arguments":args});
                codex.observe(&json!({"type":"item.started","item":item}), n);
                claude.observe(
                    &json!({"type":"assistant","message":{"content":[{"type":"tool_use",
                    "id":n,"name":"List","input":args}]}}),
                    n,
                );
                pi.observe(&json!({"type":"tool_execution_start","toolCallId":n,"toolName":"list","args":args}), n);
                for t in [&codex, &claude, &pi] {
                    assert_eq!(t.repeats(5), 0, "the last call still runs");
                }
                codex.observe(&json!({"type":"item.completed","item":item}), n);
                claude.observe(
                    &json!({"type":"user","message":{"content":[{"type":"tool_result",
                    "tool_use_id":n,"content":"ok"}]}}),
                    n,
                );
                pi.observe(
                    &json!({"type":"tool_execution_end","toolCallId":n,"result":"ok"}),
                    n,
                );
            }
            for t in [&codex, &claude, &pi] {
                assert_eq!(t.repeats(5), 4, "{args}");
            }
            // The next call does not hide the finished ones.
            pi.observe(&json!({"type":"tool_execution_start","toolCallId":5,"toolName":"list","args":args}), 5);
            assert_eq!(pi.repeats(6), 4);
        }
        // A search without its query says nothing.
        let mut t = Trace::default();
        for n in 1..=4 {
            t.observe(
                &json!({"type":"item.completed","item":{"id":n,"type":"web_search","query":""}}),
                n,
            );
        }
        assert_eq!(t.repeats(5), 0);
    }

    #[test]
    fn refused_and_cancelled_operations_end_with_an_error() {
        for (state, open, failed) in [
            ("STARTED", true, false),
            ("DONE", false, false),
            ("ERROR", false, true),
            ("PERMISSION_DENIED", false, true),
            ("CANCELLED", false, true),
            ("SKIPPED", false, true),
        ] {
            let mut t = Trace::default();
            for state in ["STARTED", state] {
                t.observe(&json!({"event":"step_update","step_update":{"step_type":"tool","step_index":1,
                    "state":state,"tool_name":"view_file","tool_info":{"parameters":{"AbsolutePath":"a"}}}}), 1);
            }
            assert_eq!((t.open(), t.ops[0].failed), (open, failed), "{state}");
        }
    }
}

#[cfg(test)]
mod grok_screen_trace {
    use super::*;
    use serde_json::json;

    #[test]
    fn short_labels_interleaved_ids_multiline_and_redaction() {
        let mut t = Trace::default();
        for (i, (tool_name, loc, expected)) in [
            ("read_file", Some("src/lib.rs"), "czyta src/lib.rs"),
            ("grep", Some("src"), "przeszukuje src"),
            ("glob", Some("src"), "przeszukuje src"),
            ("list_dir", Some("src"), "przeszukuje src"),
            ("write", Some("src/out.rs"), "zapisuje src/out.rs"),
            ("run_terminal_command", None, "terminal"),
            ("search_tool", None, "szuka narzędzia"),
            ("use_tool", None, "używa narzędzia"),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("id-{i}");
            let mut ev = json!({
                "type": "tool_call",
                "toolCallId": id,
                "toolName": tool_name,
                "status": "pending",
                "rawInput": {"secret": "SECRET_INPUT_CANARY"},
                "rawOutput": {"text": "SECRET_OUTPUT_CANARY"},
                "thought": "SECRET_THOUGHT_CANARY"
            });
            if let Some(path) = loc {
                ev["locations"] = json!([{"path": path}]);
            }
            t.observe(&ev, 100 + i as u64);
            assert_eq!(t.ops.back().unwrap().brief, expected, "{tool_name}");
            t.observe(
                &json!({"type":"tool_call_update","toolCallId":id,"status":"completed"}),
                200 + i as u64,
            );
        }
        assert_eq!(t.total, 8);
        assert!(!t.open());
        let dump = serde_json::to_string(&t.ops).unwrap();
        assert!(!dump.contains("SECRET_INPUT_CANARY"));
        assert!(!dump.contains("SECRET_OUTPUT_CANARY"));
        assert!(!dump.contains("SECRET_THOUGHT_CANARY"));
    }

    #[test]
    fn start_once_progress_stays_open_duplicate_terminal_ignored_and_multiline_id_internal() {
        let mut t = Trace::default();
        let multi = "call-2\nSECRET_ID_LINE";
        // Start two interleaved calls.
        t.observe(
            &json!({"type":"tool_call","toolCallId":"call-1","toolName":"read_file","status":"pending","locations":["src/a.rs"]}),
            100,
        );
        t.observe(
            &json!({"type":"tool_call","toolCallId":multi,"toolName":"run_terminal_command","status":"running"}),
            120,
        );
        // Duplicate start for call-1 must not double-count.
        t.observe(
            &json!({"type":"tool_call","toolCallId":"call-1","toolName":"read_file","status":"running"}),
            130,
        );
        assert_eq!(t.total, 2);
        assert!(t.open());

        // Missing-status progress update never closes the call.
        t.observe(
            &json!({"type":"tool_call_update","toolCallId":"call-1"}),
            150,
        );
        assert!(t.open());
        assert_eq!(t.ops[0].end, None);

        // Close multiline call as failed; duplicate terminal update must be ignored.
        t.observe(
            &json!({"type":"tool_call_update","toolCallId":multi,"status":"failed"}),
            200,
        );
        t.observe(
            &json!({"type":"tool_call_update","toolCallId":multi,"status":"completed"}),
            250,
        );
        assert!(t.open()); // call-1 still open
        assert_eq!(t.ops[1].end, Some(200));
        assert!(t.ops[1].failed);

        // Close call-1 as completed; duplicate cancelled update ignored.
        t.observe(
            &json!({"type":"tool_call_update","toolCallId":"call-1","status":"completed"}),
            300,
        );
        t.observe(
            &json!({"type":"tool_call_update","toolCallId":"call-1","status":"cancelled"}),
            350,
        );
        assert!(!t.open());
        assert_eq!(t.ops[0].end, Some(300));
        assert!(!t.ops[0].failed);

        // Multiline ID must never appear in displayed fields.
        let dump = serde_json::to_string(&t.ops).unwrap();
        assert!(!dump.contains("SECRET_ID_LINE"));
        assert!(!dump.contains("call-2"));

        // Orphan non-terminal updates do not grow state; orphan terminal updates stay bounded.
        for i in 0..200 {
            t.observe(
                &json!({"type":"tool_call_update","toolCallId":format!("orphan-run-{i}"),"status":"running"}),
                400 + i,
            );
        }
        assert_eq!(t.ops.len(), 2);
        for i in 0..100 {
            t.observe(
                &json!({"type":"tool_call_update","toolCallId":format!("orphan-end-{i}"),"status":"cancelled"}),
                700 + i,
            );
        }
        assert!(t.ops.len() <= 48);
        assert!(t.recent.len() <= 1024);
        assert!(!t.open());
        assert_eq!(t.total, 2);
    }

    #[test]
    fn repeated_grok_calls_without_distinguishing_args_never_trigger_loop_alarm() {
        for (tool_name, locations) in [
            ("run_terminal_command", Value::Null),
            ("use_tool", Value::Null),
            ("search_tool", Value::Null),
            ("read_file", json!([{"path": "src/lib.rs"}])),
        ] {
            let mut t = Trace::default();
            for i in 1..=5u64 {
                let id = format!("{tool_name}-{i}");
                let mut start = json!({
                    "type": "tool_call",
                    "toolCallId": id,
                    "toolName": tool_name,
                    "status": "running",
                });
                if !locations.is_null() {
                    start["locations"] = locations.clone();
                }
                t.observe(&start, i * 1000);
                t.observe(
                    &json!({"type": "tool_call_update", "toolCallId": id, "status": "completed"}),
                    i * 1000 + 200,
                );
            }
            assert_eq!(t.total, 5, "{tool_name}");
            assert_eq!(t.repeats(6000), 0, "{tool_name} must not false-alarm");
            assert!(!t.open(), "{tool_name}");
        }
    }
}
