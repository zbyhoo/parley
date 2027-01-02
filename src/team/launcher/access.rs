//! Permission options belong to one coordinator process, never to a saved
//! profile or to arguments supplied by the model.
use super::{monitor, takes_list, takes_value};
use crate::team::{grok, journal};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const KEY: &str = "PARLEY_HOOK_ACCESS";
/// Options can carry credentials. Only the team server gets them, never the
/// environment of the manager's own shell.
pub(super) const OPTIONS: &str = "PARLEY_HOOK_OPTIONS";
const BYPASS: &str = "bypassPermissions";
/// Reported by the Parley extension when Pi has no permission modes.
const NO_MODES: &str = "none";
// The local tools of a read-only Claude agent.
const READ_TOOLS: [&str; 3] = ["Read", "Grep", "Glob"];
const WEB_TOOLS: [&str; 2] = ["WebSearch", "WebFetch"];
/// The tools of a read-only Pi agent.
const PI_READ: [&str; 4] = ["read", "grep", "find", "ls"];
/// A Codex sandbox that reads everything, writes nothing and keeps the
/// network. The built-in read-only mode also blocks the network.
pub(in crate::team) const CODEX_READ: [&str; 6] = [
    "-c",
    r#"default_permissions="parley_read""#,
    "-c",
    r#"permissions.parley_read.filesystem={":root"="read"}"#,
    "-c",
    "permissions.parley_read.network={enabled=true}",
];

/// What the manager may do without asking the user, from least to most.
/// Every agent gets the same level, whichever CLI it runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::team) enum Level {
    /// Started or switched by the user to a plan or read-only mode.
    Read,
    /// Asks before edits and commands.
    Ask,
    /// Edits the project freely, asks before anything beyond it.
    Edits,
    /// The CLI reviews risky actions itself instead of asking the user.
    Auto,
    Full,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "read-only",
            Self::Ask => "ask",
            Self::Edits => "edits",
            Self::Auto => "auto",
            Self::Full => "full",
        }
    }
}

/// Launch options for agents of the same CLI, without Parley's own entries.
// A server from a newer Parley can read options of a window opened earlier.
#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Options {
    /// Denied Claude tools or disabled Codex features.
    deny: Vec<String>,
    /// The only built-in Claude tools available.
    tools: Option<Vec<String>>,
    args: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    removed: Vec<String>,
}

/// Built-in abilities the user took away from the manager as a whole.
#[derive(Default)]
struct Denied {
    read: bool,
    shell: bool,
    edit: bool,
    write: bool,
    search: bool,
    fetch: bool,
}

struct Opt<'a> {
    /// Empty for a positional argument.
    key: &'a str,
    values: Vec<&'a str>,
    /// Index of the argument that holds the last value.
    at: usize,
}

// Values can look like flags, so walk the arguments the way the CLI does.
fn options<'a>(host: &str, opts: &'a [String]) -> Vec<Opt<'a>> {
    let mut out = Vec::new();
    let mut args = opts.iter().map(String::as_str).enumerate().peekable();
    while let Some((mut at, arg)) = args.next() {
        if arg == "--" {
            break;
        }
        if !arg.starts_with('-') {
            out.push(Opt {
                key: "",
                values: vec![arg],
                at,
            });
            continue;
        }
        let (key, inline) = if !arg.starts_with("--") && arg.len() > 2 {
            let split = match host {
                "codex" => matches!(
                    arg.as_bytes().get(1),
                    Some(b's' | b'a' | b'p' | b'c' | b'i' | b'm' | b'C')
                ),
                "grok" => arg.starts_with("-m"),
                "claude" => matches!(arg.as_bytes().get(1), Some(b'n' | b'd' | b'w' | b'r')),
                "pi" => {
                    !matches!(
                        arg,
                        "-nt" | "-nbt" | "-ne" | "-ns" | "-np" | "-nc" | "-na" | "-xt"
                    ) && matches!(arg.as_bytes().get(1), Some(b'n' | b't' | b'e'))
                }
                _ => false,
            };
            if split {
                (&arg[..2], Some(arg[2..].trim_start_matches('=')))
            } else {
                arg.split_once('=')
                    .map_or((arg, None), |(k, v)| (k, Some(v)))
            }
        } else {
            arg.split_once('=')
                .map_or((arg, None), |(k, v)| (k, Some(v)))
        };
        let list = host != "grok" && takes_list(host, key);
        let takes = list
            || (host == "grok"
                && (grok_value(key)
                    || matches!(
                        key,
                        "-m" | "--rules"
                            | "--effort"
                            | "--reasoning-effort"
                            | "--debug-file"
                            | "--system-prompt-file"
                            | "--system-prompt-override"
                    )))
            || if host == "codex" {
                super::codex::takes_value(key)
            } else {
                takes_value(host, key)
            };
        let mut values: Vec<_> = inline.into_iter().collect();
        if inline.is_none()
            && takes
            && let Some((i, value)) = args.next()
        {
            at = i;
            values.push(value);
        }
        while list && let Some((i, value)) = args.next_if(|(_, v)| !v.starts_with('-')) {
            at = i;
            values.push(value);
        }
        out.push(Opt { key, values, at });
    }
    out
}

// Commas and spaces separate rules, except inside parentheses.
fn rules(values: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        let mut depth = 0usize;
        let mut rule = String::new();
        for c in value.chars() {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth == 0 && (c == ',' || c.is_whitespace()) {
                out.push(std::mem::take(&mut rule));
            } else {
                rule.push(c);
            }
        }
        out.push(rule);
    }
    out.retain(|rule| !rule.is_empty());
    out
}

fn own_rule(rule: &str) -> bool {
    rule == "mcp__parley_team" || rule.starts_with("mcp__parley_team__")
}

pub(super) fn settings(value: &str) -> Option<Value> {
    let parsed: Value = if value.trim_start().starts_with('{') {
        serde_json::from_str(value).ok()?
    } else {
        // Reading a pipe would take the settings away from the CLI.
        if !std::fs::metadata(value).ok()?.is_file() {
            return None;
        }
        serde_json::from_slice(&std::fs::read(value).ok()?).ok()?
    };
    parsed.is_object().then_some(parsed)
}

/// Argument index and byte offset of the --settings value Claude will use.
pub(super) fn settings_value(opts: &[String]) -> Option<(usize, usize)> {
    let options = options("claude", opts);
    let opt = options.iter().rev().find(|o| o.key == "--settings")?;
    let value = opt.values.last()?;
    Some((opt.at, opts[opt.at].len() - value.len()))
}

fn servers(value: &str) -> String {
    if let Ok(mut config) = serde_json::from_str::<Value>(value)
        && let Some(list) = config["mcpServers"].as_object_mut()
        && list.remove("parley_team").is_some()
    {
        return config.to_string();
    }
    value.to_owned()
}

fn config_root(key: &str) -> &str {
    key.split('.')
        .next()
        .unwrap_or(key)
        .trim_matches(['"', '\''])
}

fn permission_key(key: &str) -> bool {
    matches!(
        config_root(key),
        "sandbox_mode"
            | "sandbox_workspace_write"
            | "approval_policy"
            | "approvals_reviewer"
            | "default_permissions"
            | "permissions"
    )
}

// Agents have their own model, effort and instructions.
fn conversation_key(key: &str) -> bool {
    key.contains("parley_team")
        || key.contains("developer_instructions")
        || matches!(
            config_root(key),
            "model"
                | "review_model"
                | "model_reasoning_effort"
                | "plan_mode_reasoning_effort"
                | "model_reasoning_summary"
                | "model_verbosity"
                | "model_instructions_file"
                | "experimental_instructions_file"
                | "instructions"
                | "compact_prompt"
                | "personality"
        )
}

fn grok_value(key: &str) -> bool {
    matches!(
        key,
        "--permission-mode"
            | "--sandbox"
            | "--allow"
            | "--allowedTools"
            | "--allowed-tools"
            | "--deny"
            | "--disallowedTools"
            | "--tools"
            | "--disallowed-tools"
            | "--exclude-tools"
            | "--mode"
            | "--add-dir"
    )
}

/// Whether Grok reads every character of a pattern as Claude does.
fn plain(pattern: &str) -> bool {
    !pattern.contains(|c: char| c.is_control() || "'\"\\,()[]{}!$`?".contains(c))
}

/// One deny rule of Claude in the form that Grok enforces. None when Grok would
/// read it differently, as then no agent may start.
fn grok_rules(rule: &str) -> Option<Vec<String>> {
    let (tool, pattern) = match rule.split_once('(') {
        Some((tool, rest)) => (tool.trim(), rest.strip_suffix(')')?),
        None => (rule.trim(), ""),
    };
    let all = matches!(pattern, "" | "*" | "**" | ":*");
    let name = |c: char| c.is_ascii_alphanumeric() || "_-*".contains(c);
    Some(match tool {
        "Task" | "Agent" => vec!["Agent".into()],
        "*" | "WebSearch" => vec![tool.into()],
        // These give no access to anything. A headless Grok stops at a rule for
        // a tool it does not have.
        "Skill" | "SlashCommand" | "TodoWrite" | "AskUserQuestion" | "EnterPlanMode"
        | "ExitPlanMode" | "BashOutput" | "KillShell" | "TaskOutput" | "TaskStop" => Vec::new(),
        // Grok has other names for the servers of plugins.
        _ if tool.starts_with("mcp__") => (!tool.starts_with("mcp__plugin_")
            && tool.chars().all(name))
        .then(|| vec![tool.into()])?,
        "Bash" | "WebFetch" | "Read" | "Grep" | "Glob" | "Edit" | "Write" if all => {
            vec![tool.into()]
        }
        "NotebookEdit" if all => vec!["Edit(**/*.ipynb)".into()],
        _ if !plain(pattern) => return None,
        "Bash" => {
            // Grok reads :* as the end of plain text, not of a pattern.
            if pattern.strip_suffix(":*").is_some_and(|p| p.contains('*')) {
                return None;
            }
            // For Claude "git push *" covers the command alone, too.
            let alone = pattern.strip_suffix(" *").map(|p| format!("Bash({p})"));
            alone.into_iter().chain([rule.into()]).collect()
        }
        "WebFetch" if pattern.starts_with("domain:") && !pattern.contains('*') => {
            vec![rule.into()]
        }
        "Read" | "Grep" | "Glob" | "Edit" | "Write" => grok_paths(tool, pattern)?,
        "NotebookEdit" => grok_paths("Edit", pattern)?,
        _ => return None,
    })
}

/// Claude reads paths like .gitignore, where a folder covers its files, / is the
/// project and // the root of the disk. Any other path that it denies, such as
/// secrets/**, holds at any depth.
fn grok_paths(tool: &str, pattern: &str) -> Option<Vec<String>> {
    let path = pattern.trim_end_matches('/');
    let rest = path
        .strip_prefix("~/")
        .or(path.strip_prefix("./"))
        .unwrap_or(path.trim_start_matches('/'));
    // A search of Grok does not follow ".." in a rule.
    if rest.is_empty() || rest.starts_with('~') || rest.split('/').any(|p| matches!(p, "." | ".."))
    {
        return None;
    }
    let bases = if path.starts_with("//") {
        vec![format!("/{rest}")]
    } else if path.starts_with('/') {
        vec![path.to_owned(), format!("./{rest}")]
    } else if path.starts_with("~/") {
        let home = std::env::var("HOME").ok()?;
        if !plain(&home) || home.contains('*') {
            return None;
        }
        vec![path.to_owned(), format!("{home}/{rest}")]
    } else if path.starts_with("**/") {
        vec![path.to_owned()]
    } else {
        vec![format!("**/{rest}")]
    };
    // Nor does it follow a link.
    let mut place = match &path[..path.len() - rest.len()] {
        "~/" => PathBuf::from(std::env::var_os("HOME")?),
        root if root.starts_with("//") => PathBuf::from("/"),
        _ => std::env::current_dir().ok()?,
    };
    for part in rest.split('/').take_while(|part| !part.contains('*')) {
        place.push(part);
        if place.is_symlink() {
            return None;
        }
    }
    let rules = bases.iter().flat_map(|base| {
        let inside = (!base.ends_with("**")).then(|| format!("{tool}({base}/**)"));
        std::iter::once(format!("{tool}({base})")).chain(inside)
    });
    Some(rules.collect())
}

/// A rule of Claude that allows, when Grok does not read more into it. There a
/// command without a star is only the beginning, and a domain has subdomains.
fn grok_allowed(rule: &str) -> Option<String> {
    let (tool, pattern) = match rule.split_once('(') {
        Some((tool, rest)) => (tool.trim(), rest.strip_suffix(')')?),
        None => (rule.trim(), ""),
    };
    if pattern.contains([',', '(', ')', '[', '{', '?', '\\', '$', '\'', '"']) {
        return None;
    }
    let all = matches!(pattern, "" | "*" | "**");
    match tool {
        "Bash" if all => Some("Bash".into()),
        "Bash" => {
            let pattern = match pattern.strip_suffix(":*") {
                Some(p) if p.trim().is_empty() || p.contains('*') => return None,
                Some(p) => format!("{p} *"),
                None => pattern.to_owned(),
            };
            pattern.ends_with('*').then(|| format!("Bash({pattern})"))
        }
        "Edit" | "Write" if all => Some("Edit".into()),
        "Edit" | "Write" if pattern.split('/').any(|part| part == "..") => None,
        "Edit" | "Write" => match pattern.strip_prefix("//") {
            Some(path) => Some(format!("Edit(/{path})")),
            None if pattern.starts_with("~/") => Some(format!("Edit({pattern})")),
            None => {
                let path = pattern.strip_prefix("./").unwrap_or(pattern);
                // Claude starts at the project also with one slash.
                let path = path.strip_prefix('/').unwrap_or(path);
                path.contains('/').then(|| format!("Edit(./{path})"))
            }
        },
        "WebFetch" if all => Some("WebFetch".into()),
        "Task" | "Agent" if all => Some("Task".into()),
        _ => (tool.starts_with("mcp__") && pattern.is_empty()).then(|| tool.to_owned()),
    }
}

fn grok_argument(value: &str) -> bool {
    !value.trim().is_empty() && !value.trim_start().starts_with('-') && !value.contains('\0')
}

fn grok_tool_name(tool: &str) -> bool {
    grok_argument(tool) && !tool.contains(',')
}

fn grok_mode(mode: &str) -> bool {
    matches!(
        mode,
        "plan" | "default" | "dontAsk" | "acceptEdits" | "auto" | BYPASS
    )
}

/// Resuming accepts permission options only.
pub(super) fn resumable(host: &str, opts: &[String]) -> bool {
    !opts.iter().any(|a| a == "--")
        && options(host, opts).iter().all(|o| match host {
            "grok" => {
                grok_value(o.key)
                    || matches!(
                        o.key,
                        "--always-approve"
                            | "--yolo"
                            | "--dangerously-skip-permissions"
                            | "--auto-review"
                            | "--plan"
                            | "--no-subagents"
                            | "--disable-web-search"
                            | "--no-memory"
                    )
            }
            "claude" => matches!(
                o.key,
                "--permission-mode"
                    | "--dangerously-skip-permissions"
                    | "--allow-dangerously-skip-permissions"
                    | "--add-dir"
                    | "--allowedTools"
                    | "--allowed-tools"
                    | "--disallowedTools"
                    | "--disallowed-tools"
                    | "--tools"
                    | "--settings"
            ),
            "codex" => match o.key {
                "-c" | "--config" => o
                    .values
                    .first()
                    .and_then(|v| v.split_once('='))
                    .is_some_and(|(key, _)| permission_key(key.trim())),
                key => matches!(
                    key,
                    "--sandbox"
                        | "-s"
                        | "--ask-for-approval"
                        | "-a"
                        | "--approve-for-me"
                        | "--dangerously-bypass-approvals-and-sandbox"
                        | "--yolo"
                        | "--profile"
                        | "-p"
                        | "--add-dir"
                ),
            },
            _ => matches!(
                o.key,
                "--approve"
                    | "-a"
                    | "--no-approve"
                    | "-na"
                    | "--perm"
                    | "--tools"
                    | "-t"
                    | "--exclude-tools"
                    | "-xt"
                    | "--no-tools"
                    | "-nt"
                    | "--no-builtin-tools"
                    | "-nbt"
            ),
        })
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(in crate::team) struct Access {
    host: String,
    mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grok_sandbox: Option<String>,
    approval: Option<String>,
    reviewer: Option<String>,
    profile: Option<String>,
    dirs: Vec<PathBuf>,
    bypass: bool,
    /// The user allowed switching to a bypass during the session.
    may_bypass: bool,
    approve_for_me: bool,
    trust: Option<bool>,
    marker: Option<String>,
    has_options: bool,
    #[serde(skip)]
    options: Options,
    /// The launch options did not arrive or cannot be read.
    #[serde(skip)]
    lost: bool,
    /// Names of limits that cannot reach the agents.
    #[serde(skip)]
    pub(super) unsupported: Vec<String>,
    /// The latest mode reported by a hook of the manager.
    #[serde(skip)]
    live: Option<String>,
    /// The latest rights sent by Codex with a tool call.
    #[serde(skip)]
    codex: Option<Level>,
    /// The latest approval_policy sent by Codex with a tool call.
    #[serde(skip)]
    codex_approval: Option<String>,
    /// Codex stopped reporting rights that Parley knows.
    #[serde(skip)]
    unclear: bool,
    /// The user's --settings turn off all hooks, so no later mode arrives.
    pub(super) no_hooks: bool,
}

/// Whether a Pi tool pattern, where * stands for any text, covers the name.
fn covers(pattern: &str, name: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    name.strip_prefix(start).is_some_and(|name| {
        (0..=name.len()).any(|i| name.is_char_boundary(i) && covers(rest, &name[i..]))
    })
}

fn claude_mode(value: &str) -> Option<&str> {
    match value {
        "default" => Some("manual"),
        "manual" | "plan" | "auto" | "acceptEdits" | "dontAsk" => Some(value),
        _ => None,
    }
}

/// Pi modes are defined by the user, so accept any plain name.
fn pi_mode(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn read_mode(host: &str, path: &std::path::Path) -> Option<String> {
    let mut raw = String::new();
    journal::open(path, false)
        .ok()?
        .take(33)
        .read_to_string(&mut raw)
        .ok()?;
    if raw == BYPASS || (host == "pi" && pi_mode(&raw)) {
        return Some(raw);
    }
    claude_mode(&raw).map(str::to_owned)
}

struct AgyEnv {
    home: Option<PathBuf>,
    tmpdir: Option<std::ffi::OsString>,
    user_settings: Option<PathBuf>,
    allow_slash_tmp: bool,
    allow_tmpdir: bool,
    /// Codex has its own permission profile, which nothing else can describe.
    /// None when its configuration is unreadable.
    own_profile: Option<bool>,
}

impl AgyEnv {
    fn system_for(access: &Access) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        let user_settings = home
            .as_ref()
            .map(|h| h.join(".gemini/antigravity-cli/settings.json"));
        let ((no_slash_tmp, no_tmpdir), own_profile) = if access.host == "codex" {
            match super::super::config::local_codex_settings(access.profile()) {
                Ok(s) => (
                    access.codex_temp_exclusions((s.exclude_slash_tmp, s.exclude_tmpdir_env_var)),
                    (!s.unreadable).then(|| access.codex_own_profile(s.own_profile)),
                ),
                Err(_) => ((true, true), None),
            }
        } else {
            ((false, false), Some(false))
        };
        Self {
            home,
            tmpdir: std::env::var_os("TMPDIR"),
            user_settings,
            allow_slash_tmp: !no_slash_tmp,
            allow_tmpdir: !no_tmpdir,
            own_profile,
        }
    }
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// True only for recognized OS temporary directory hierarchies:
/// `/tmp`, `/var/tmp` (and macOS `/private/tmp`, `/private/var/tmp`),
/// and macOS per-user `/var/folders/<x>/<y>/T` (and `/private/...`).
fn is_system_temp_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let mut comps = Vec::new();
    for c in path.components() {
        match c {
            std::path::Component::RootDir => {}
            std::path::Component::Normal(s) => {
                let Some(s) = s.to_str() else {
                    return false;
                };
                comps.push(s);
            }
            _ => return false,
        }
    }
    let body = match comps.first().copied() {
        Some("private") => &comps[1..],
        _ => &comps[..],
    };
    match body {
        ["tmp", ..] => true,
        ["var", "tmp", ..] => true,
        ["var", "folders", a, b, "T", ..] if !a.is_empty() && !b.is_empty() => true,
        _ => false,
    }
}

/// System temp directories safe to allow for `write_file` (which also covers
/// `edit_file` in AGY) without adding `/tmp` as a trusted workspace root.
fn agy_temp_write_rules(env: &AgyEnv) -> Vec<String> {
    let home = env
        .home
        .as_ref()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()));
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_dir = |raw: PathBuf| {
        if !raw.is_absolute() || !raw.is_dir() {
            return;
        }
        let Ok(canon) = std::fs::canonicalize(&raw) else {
            return;
        };
        if !is_system_temp_path(&canon) {
            return;
        }
        if home
            .as_ref()
            .is_some_and(|h| h == &canon || h.starts_with(&canon) || canon.starts_with(h))
        {
            return;
        }
        let mut candidates = Vec::with_capacity(2);
        if is_system_temp_path(&raw) {
            candidates.push(raw);
        }
        candidates.push(canon);
        for path in candidates {
            let clean = path.to_string_lossy();
            let clean = clean.trim_end_matches('/');
            if !clean.is_empty()
                && !clean
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '(' | ')' | '*'))
            {
                let p = PathBuf::from(clean);
                if !dirs.contains(&p) {
                    dirs.push(p);
                }
            }
        }
    };
    if env.allow_slash_tmp {
        push_dir(PathBuf::from("/tmp"));
    }
    if env.allow_tmpdir
        && let Some(tmpdir) = &env.tmpdir
    {
        push_dir(PathBuf::from(tmpdir));
    }
    dirs.into_iter()
        .map(|p| format!("write_file({})", p.display()))
        .collect()
}

/// Read-only load of the user's `~/.gemini/antigravity-cli/settings.json`
/// permissions so passing `--settings {"permissions":...}` never drops the
/// user's saved deny/ask/allow rules. A missing file is empty; any read, size,
/// type, or parse error fails closed so user deny rules are never silently lost.
fn agy_user_permissions(
    path: Option<&Path>,
) -> anyhow::Result<(Vec<String>, Vec<String>, Vec<String>)> {
    const MAX_SETTINGS_BYTES: u64 = 256 * 1024;
    let Some(path) = path else {
        return Ok(Default::default());
    };
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(path).is_ok() {
                anyhow::bail!(
                    "Cannot read AGY settings {}: broken symbolic link. Refusing to launch AGY without preserving user permission rules.",
                    path.display()
                );
            }
            return Ok(Default::default());
        }
        Err(e) => {
            anyhow::bail!(
                "Cannot read AGY settings {}: {e}. Refusing to launch AGY without preserving user permission rules.",
                path.display()
            );
        }
    };
    if !meta.is_file() {
        anyhow::bail!(
            "AGY settings {} is not a regular file. Refusing to launch AGY without preserving user permission rules.",
            path.display()
        );
    }
    if meta.len() > MAX_SETTINGS_BYTES {
        anyhow::bail!(
            "AGY settings {} exceeds 256 KiB limit. Refusing to launch AGY without preserving user permission rules.",
            path.display()
        );
    }
    let file = std::fs::File::open(path).map_err(|e| {
        anyhow::anyhow!(
            "Cannot read AGY settings {}: {e}. Refusing to launch AGY without preserving user permission rules.",
            path.display()
        )
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            anyhow::anyhow!(
                "Cannot read AGY settings {}: {e}. Refusing to launch AGY without preserving user permission rules.",
                path.display()
            )
        })?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        anyhow::bail!(
            "AGY settings {} exceeds 256 KiB limit. Refusing to launch AGY without preserving user permission rules.",
            path.display()
        );
    }
    let raw = String::from_utf8(bytes).map_err(|e| {
        anyhow::anyhow!(
            "Cannot read AGY settings {} as UTF-8: {e}. Refusing to launch AGY without preserving user permission rules.",
            path.display()
        )
    })?;
    let parsed: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| {
        anyhow::anyhow!(
            "Cannot parse AGY settings {}: {e}. Refusing to launch AGY without preserving user permission rules.",
            path.display()
        )
    })?;
    let Some(root) = parsed.as_object() else {
        anyhow::bail!(
            "Invalid AGY settings {}: expected a JSON object. Refusing to launch AGY without preserving user permission rules.",
            path.display()
        );
    };
    let perms = match root.get("permissions") {
        None | Some(Value::Null) => return Ok(Default::default()),
        Some(Value::Object(map)) => map,
        Some(_) => {
            anyhow::bail!(
                "Invalid AGY settings {}: `permissions` must be a JSON object. Refusing to launch AGY without preserving user permission rules.",
                path.display()
            );
        }
    };
    let list = |key: &str| -> anyhow::Result<Vec<String>> {
        match perms.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| {
                    v.as_str().map(str::to_owned).ok_or_else(|| {
                        anyhow::anyhow!(
                            "Invalid AGY settings {}: `permissions.{key}` must contain strings. Refusing to launch AGY without preserving user permission rules.",
                            path.display()
                        )
                    })
                })
                .collect(),
            Some(_) => anyhow::bail!(
                "Invalid AGY settings {}: `permissions.{key}` must be a JSON array. Refusing to launch AGY without preserving user permission rules.",
                path.display()
            ),
        }
    };
    Ok((list("allow")?, list("ask")?, list("deny")?))
}

/// Whether the manager's mode allows writing temp directories without asking,
/// so AGY should allow `write_file`/`edit_file` in system temp directories too.
fn agy_allows_temp_writes(host: &str, level: Level, write: bool, denied: &Denied) -> bool {
    write
        && !denied.read
        && !denied.write
        && !denied.edit
        && (level == Level::Auto || (level == Level::Edits && host != "claude"))
}

/// Known coordinator-only conversation, model, and UI options that do not
/// restrict permissions and therefore do not need an unsupported-option warning.
fn is_known_manager_only_option(host: &str, key: &str) -> bool {
    if matches!(
        key,
        "" | "--model"
            | "-m"
            | "--effort"
            | "--name"
            | "-n"
            | "--verbose"
            | "--debug"
            | "-d"
            | "--help"
            | "-h"
            | "--version"
            | "-V"
            | "-v"
            | "--append-system-prompt"
            | "--system-prompt"
            | "--system-prompt-snapshot"
            | "--output-format"
            | "--input-format"
            | "--include-partial-messages"
            | "--json-schema"
            | "--no-session-persistence"
    ) {
        return true;
    }
    match host {
        "claude" => matches!(
            key,
            "-p" | "--print"
                | "-c"
                | "--continue"
                | "-r"
                | "--resume"
                | "--allow-account-switch"
                | "--autocompact"
                | "--ax-screen-reader"
                | "--bg"
                | "--background"
                | "--betas"
                | "--brief"
                | "--chrome"
                | "--cloud"
                | "--debug-file"
                | "--desktop"
                | "--environment"
                | "--exclude-dynamic-system-prompt-sections"
                | "--fallback-model"
                | "--file"
                | "--fork-session"
                | "--forward-subagent-text"
                | "--from-pr"
                | "--ide"
                | "--include-hook-events"
                | "--no-chrome"
                | "--permission-prompts"
                | "--prompt-suggestions"
                | "--remote-control"
                | "--remote-control-session-name-prefix"
                | "--replay-user-messages"
                | "--session-id"
                | "--teleport"
                | "--tmux"
                | "-w"
                | "--worktree"
        ),
        "codex" => matches!(
            key,
            "-C" | "--cd"
                | "-i"
                | "--image"
                | "--local-provider"
                | "--oss"
                | "--remote"
                | "--remote-auth-token-env"
                | "--strict-config"
                | "--cloud"
                | "--env"
                | "--worktree"
                | "--no-alt-screen"
                | "--color"
                | "--skip-git-repo-check"
                | "--json"
                | "--ephemeral"
                | "--no-daemon"
        ),
        "pi" => matches!(
            key,
            "-p" | "--print"
                | "-c"
                | "--continue"
                | "-r"
                | "--resume"
                | "--provider"
                | "--api-key"
                | "--session-dir"
                | "--agent-dir"
                | "--session"
                | "--session-id"
                | "--fork"
                | "--no-session"
                | "--models"
                | "--list-models"
                | "--thinking"
                | "--theme"
                | "--use-theme"
                | "--no-themes"
                | "--tui-mode"
                | "--mode"
                | "--export"
        ),
        _ => false,
    }
}

const GROK_READ: [&str; 4] = ["read_file", "grep", "list_dir", "glob"];
const GROK_POLICY: &str = "Nie można zachować ograniczeń zarządcy dla tego agenta.";

fn cannot_keep(backend: &str, name: &str) -> anyhow::Error {
    anyhow::anyhow!("Agent {backend} nie może zachować ograniczenia zarządcy: {name}.")
}

/// A queued agent must not start with the rights from before a failed save. An
/// empty record has none, and it is no longer the one from the launch.
fn forget_grok(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path);
    match file {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

impl Access {
    fn unsupported_option(&mut self, key: &str) {
        // Never leak an attached short-option value (e.g. -xPRIVATE or -x/tmp/PRIVATE).
        let label = if !key.starts_with("--") && key.len() > 2 {
            key.chars().take(2).collect::<String>()
        } else {
            key.to_owned()
        };
        let clean = super::super::diagnostics::clean(&label, 64);
        if !clean.is_empty() {
            self.unsupported.push(clean);
        }
    }

    /// False for a restriction that Parley cannot pass on. The last mode and
    /// sandbox count, while lists of tools join, as in Grok.
    fn grok_option(&mut self, opt: &Opt<'_>) -> bool {
        let key = opt.key;
        let value = opt.values.first().copied().unwrap_or_default();
        if grok_value(key) && !grok_argument(value) {
            return false;
        }
        match key {
            "--permission-mode" if grok_mode(value) => self.mode = Some(value.into()),
            // Hidden names from 2.0.31 count as well. Help does not list them all.
            "--always-approve" | "--yolo" | "--dangerously-skip-permissions"
                if opt.values.is_empty() =>
            {
                self.mode = Some(BYPASS.into())
            }
            "--auto-review" if opt.values.is_empty() => self.mode = Some("auto".into()),
            "--plan" if opt.values.is_empty() => self.mode = Some("plan".into()),
            "--mode" if value == "plan" => self.mode = Some(value.into()),
            "--sandbox"
                if matches!(
                    value,
                    "enabled"
                        | "disabled"
                        | "off"
                        | "workspace"
                        | "read-only"
                        | "strict"
                        | "minimal"
                ) =>
            {
                self.grok_sandbox = Some(value.into())
            }
            "--add-dir" => self.dirs.push(value.into()),
            "--deny" | "--disallowedTools" => self.options.deny.push(value.into()),
            "--allow" | "--allowed-tools" | "--allowedTools" => {
                if !(value.starts_with("Bash(") && value.ends_with(" team wake-grok *)")) {
                    self.options.args.extend(["--allow".into(), value.into()]);
                }
            }
            "--tools" | "--disallowed-tools" | "--exclude-tools" => {
                let tools = if key == "--tools" {
                    self.options.tools.get_or_insert_default()
                } else {
                    &mut self.options.removed
                };
                let names = value.split(',').map(str::trim).filter(|t| !t.is_empty());
                tools.extend(names.map(String::from));
                return !tools.is_empty() && tools.iter().all(|t| grok_tool_name(t));
            }
            "--no-subagents" | "--disable-web-search" | "--no-memory" if opt.values.is_empty() => {
                self.options.args.push(key.into())
            }
            "--permission-mode" | "--sandbox" | "--always-approve" | "--yolo" => return false,
            "--dangerously-skip-permissions" | "--auto-review" | "--plan" | "--mode" => {
                return false;
            }
            "--no-subagents" | "--disable-web-search" | "--no-memory" => return false,
            // Anything else changes the chat, not the rights.
            _ => {}
        }
        true
    }

    fn grok_path(&self, team: &str) -> Result<PathBuf> {
        anyhow::ensure!(
            self.host == "grok" && crate::team::session::valid_id(team),
            GROK_POLICY
        );
        let path = self
            .mode_path()?
            .ok_or_else(|| anyhow::anyhow!(GROK_POLICY))?;
        Ok(path.with_extension(format!("{team}.grok-mode")))
    }

    // Only the route's verified owner may report a mode. Hooks do not get OPTIONS.
    pub(in crate::team) fn grok_observe(team: &str, mode: &str) -> Result<()> {
        let access: Self = serde_json::from_str(&std::env::var(KEY)?)?;
        let path = access.grok_path(team)?;
        access
            .save_grok(&path, mode)
            .map_err(|e| match forget_grok(&path) {
                Ok(()) => e,
                Err(old) => e.context(format!("The previous mode may still apply: {old}")),
            })
    }

    fn read_grok(&self, path: &Path) -> Result<(String, bool)> {
        let mut raw = String::new();
        journal::open(path, false)?
            .take(64)
            .read_to_string(&mut raw)?;
        let initial = raw.strip_prefix("initial:");
        let mode = initial.unwrap_or(&raw);
        anyhow::ensure!(
            grok_mode(mode)
                && (initial.is_none()
                    || (matches!(mode, "acceptEdits" | "dontAsk")
                        && self.mode.as_deref() == Some(mode))),
            GROK_POLICY
        );
        Ok((mode.into(), initial.is_some()))
    }

    fn save_grok(&self, path: &Path, mode: &str) -> Result<()> {
        anyhow::ensure!(grok_mode(mode), GROK_POLICY);
        let old = path.try_exists()?.then(|| self.read_grok(path).ok());
        // 2.0.31 can report default for the initial grant until the first switch.
        let initial = self.mode.as_deref().filter(|m| {
            matches!(*m, "acceptEdits" | "dontAsk")
                && (mode == "default" || mode == *m)
                && old
                    .as_ref()
                    .is_none_or(|old| old.as_ref().is_some_and(|(_, initial)| *initial))
        });
        let next = initial.unwrap_or(mode);
        if old
            .flatten()
            .is_some_and(|(m, i)| m == next && i == initial.is_some())
        {
            return Ok(());
        }
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        if initial.is_some() {
            file.write_all(b"initial:")?;
        }
        file.write_all(next.as_bytes())?;
        file.persist(path)?;
        Ok(())
    }

    pub(in crate::team) fn grok_refresh(&mut self, team: &str) -> Result<()> {
        if self.host == "grok" {
            self.live = None;
            self.live = Some(self.read_grok(&self.grok_path(team)?)?.0);
            self.check()?;
        }
        Ok(())
    }

    pub(in crate::team) fn grok_shell(&self) -> bool {
        self.host == "grok"
            && self.check().is_ok()
            && !self.read_only()
            && !self.denied().shell
            && matches!(
                self.grok_sandbox.as_deref(),
                None | Some("disabled" | "off")
            )
            && !self.grok_denials().iter().any(|r| {
                let tool = r.split('(').next().unwrap_or("").trim();
                tool.contains('*')
                    || matches!(
                        tool,
                        "Bash" | "Shell" | "run_terminal_command" | "run_terminal_cmd"
                    )
            })
    }

    pub(super) fn parse(host: &str, opts: &[String]) -> Self {
        let mut out = Self {
            host: host.into(),
            ..Self::default()
        };
        let mut own_settings = None;
        let mut allow = Vec::new();
        let mut plan = false;
        for opt in options(host, opts) {
            if host == "grok" {
                plan |= opt.key == "--plan" || (opt.key == "--mode" && opt.values == ["plan"]);
                if !out.grok_option(&opt) {
                    out.lost = true;
                    out.unsupported.clear();
                    out.unsupported_option(opt.key);
                    break;
                }
                continue;
            }
            let key = opt.key;
            let flag = opt.values.is_empty();
            let value = opt.values.first().copied().unwrap_or_default();
            let mut pass = |args: &[&str]| {
                out.options.args.extend(args.iter().map(|s| s.to_string()));
            };
            match (host, key) {
                ("claude" | "codex", "--add-dir") => out.dirs.extend(
                    opt.values
                        .iter()
                        .filter(|v| !v.is_empty() && !v.starts_with('-'))
                        .map(PathBuf::from),
                ),
                ("claude", "--permission-mode") => {
                    if value == "bypassPermissions" {
                        out.bypass = true;
                    } else if let Some(m) = claude_mode(value) {
                        out.mode = Some(m.into());
                    } else {
                        out.unsupported.push(key.into());
                    }
                }
                ("claude", "--dangerously-skip-permissions")
                | ("codex", "--dangerously-bypass-approvals-and-sandbox" | "--yolo")
                    if flag =>
                {
                    out.bypass = true
                }
                ("claude", "--allow-dangerously-skip-permissions") if flag => out.may_bypass = true,
                ("claude", "--disallowedTools" | "--disallowed-tools") => {
                    out.options.deny.extend(rules(&opt.values))
                }
                ("claude", "--allowedTools" | "--allowed-tools") => {
                    allow.extend(rules(&opt.values))
                }
                ("claude", "--tools") => out
                    .options
                    .tools
                    .get_or_insert_default()
                    .extend(rules(&opt.values)),
                ("claude", "--mcp-config") => {
                    for value in &opt.values {
                        pass(&[key, &servers(value)]);
                    }
                }
                ("claude", "--settings") => own_settings = Some(value),
                ("claude", "--plugin-dir" | "--plugin-url" | "--setting-sources") => {
                    pass(&[key, value])
                }
                (
                    "claude",
                    "--strict-mcp-config"
                    | "--safe-mode"
                    | "--restricted"
                    | "--bare"
                    | "--disable-slash-commands",
                ) if flag => pass(&[key]),
                ("claude", "--max-budget-usd") | ("codex", "--ignore-user-config") => {
                    out.unsupported.push(key.into())
                }
                ("pi", "--exclude-tools" | "-xt") => {
                    out.options.deny.extend(
                        value
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                    );
                }
                ("codex", "--approve-for-me") if flag => out.approve_for_me = true,
                ("codex", "--profile" | "-p") => out.profile = Some(value.into()),
                ("codex", "--sandbox" | "-s") => {
                    out.codex_option("sandbox_mode", value);
                }
                ("codex", "--ask-for-approval" | "-a") => out.approval = Some(value.into()),
                ("codex", "--config" | "-c") => {
                    if let Some((name, setting)) = value.split_once('=') {
                        let name = name.trim();
                        let plain = setting.trim().trim_matches(['\'', '"']);
                        if let Some(feature) = name.strip_prefix("features.")
                            && plain == "false"
                        {
                            out.options.deny.push(feature.into());
                        } else if !out.codex_option(name, plain) && !conversation_key(name) {
                            out.options.args.extend(["-c".into(), value.into()]);
                        }
                    }
                }
                ("codex", "--enable") => pass(&[key, value]),
                ("codex", "--disable") => out.options.deny.push(value.into()),
                // The flag itself only reaches the interactive Codex.
                ("codex", "--search") if flag => pass(&["-c", "web_search=\"live\""]),
                ("pi", "--perm") if pi_mode(value) => out.mode = Some(value.into()),
                ("pi", "--approve" | "-a") => out.trust = Some(true),
                ("pi", "--no-approve" | "-na") => out.trust = Some(false),
                ("pi", "--tools" | "-t") => {
                    let tools: Vec<_> = value
                        .split(',')
                        .map(str::trim)
                        .filter(|t| !own_rule(t))
                        .collect();
                    pass(&["--tools", &tools.join(",")]);
                }
                (
                    "pi",
                    "--no-tools"
                    | "-nt"
                    | "--no-builtin-tools"
                    | "-nbt"
                    | "--no-extensions"
                    | "-ne"
                    | "--no-skills"
                    | "-ns"
                    | "--no-prompt-templates"
                    | "-np"
                    | "--no-context-files"
                    | "-nc",
                ) if flag => pass(&[key]),
                ("pi", "--extension" | "-e" | "--skill" | "--prompt-template") => {
                    pass(&[key, value])
                }
                _ => {
                    if key.starts_with('-') && !is_known_manager_only_option(host, key) {
                        out.unsupported_option(key);
                    }
                }
            }
        }
        if let Some(value) = own_settings {
            out.claude_settings(value, &mut allow);
        }
        if host == "grok" {
            // Grok takes --plan together with --always-approve. Plan allows less.
            if !out.lost && plan {
                out.mode = Some("plan".into());
            }
            return out;
        }
        out.options.deny.retain(|rule| !own_rule(rule));
        allow.retain(|rule| !own_rule(rule));
        if !allow.is_empty() {
            out.options.args.push("--allowedTools".into());
            out.options.args.append(&mut allow);
        }
        out.unsupported.sort();
        out.unsupported.dedup();
        out
    }

    fn claude_settings(&mut self, value: &str, allow: &mut Vec<String>) {
        let Some(settings) = settings(value) else {
            self.unsupported.push("--settings".into());
            return;
        };
        self.no_hooks = settings["disableAllHooks"] == true;
        let permissions = &settings["permissions"];
        let list = |key: &str| {
            permissions[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|rule| rule.as_str().map(str::to_owned))
        };
        // Nobody can answer an agent's prompt, so "ask" already means a refusal.
        self.options.deny.extend(list("deny").chain(list("ask")));
        allow.extend(list("allow"));
        if self.mode.is_none() && !self.bypass {
            self.mode = permissions["defaultMode"]
                .as_str()
                .and_then(claude_mode)
                .map(str::to_owned);
        }
        let value = if value.trim_start().starts_with('{') {
            value.to_owned()
        } else {
            std::path::absolute(value)
                .ok()
                .and_then(|p| p.into_os_string().into_string().ok())
                .unwrap_or_else(|| value.to_owned())
        };
        self.options.args.extend(["--settings".into(), value]);
    }

    fn codex_option(&mut self, key: &str, value: &str) -> bool {
        match (key, value) {
            ("default_permissions", ":read-only") => self.mode = Some("read-only".into()),
            ("sandbox_mode", "workspace-write" | "read-only" | "danger-full-access") => {
                self.mode = Some(value.into())
            }
            ("approval_policy", "untrusted" | "on-failure" | "on-request" | "never") => {
                self.approval = Some(value.into())
            }
            ("approvals_reviewer", "user" | "auto_review" | "guardian_subagent") => {
                self.reviewer = Some(value.into())
            }
            _ => return false,
        }
        true
    }

    /// Whether the options select a mode, instead of leaving it to the CLI.
    pub(super) fn chooses_mode(&self) -> bool {
        self.mode.is_some()
            || self.grok_sandbox.as_deref() == Some("read-only")
            || self.bypass
            || self.approve_for_me
            // Pi without permission modes has only its list of tools.
            || (self.host == "pi"
                && self.options.args.iter().any(|a| {
                    matches!(
                        a.as_str(),
                        "--tools" | "--no-tools" | "-nt" | "--no-builtin-tools" | "-nbt"
                    )
                }))
    }

    pub(super) fn describe(&self) -> &'static str {
        match self.level() {
            Level::Read => "tylko odczyt",
            Level::Ask => "zwykły tryb z pytaniami",
            Level::Edits => "edycja projektu bez pytania",
            Level::Auto => "tryb automatyczny",
            Level::Full => "pełny dostęp",
        }
    }

    /// Stop the launch when agents would not get a restriction of the manager.
    pub(super) fn passable(&self) -> Result<()> {
        anyhow::ensure!(
            !self.lost,
            "Parley nie może przekazać agentom ograniczenia {}. Popraw wartość tej opcji albo ją usuń.",
            self.unsupported.join(", ")
        );
        Ok(())
    }

    pub(super) fn attach(&mut self, cmd: &mut Command) -> Result<()> {
        self.marker = Some(super::short_id()?);
        self.has_options = self.options != Options::default();
        cmd.env(KEY, serde_json::to_string(self)?);
        Ok(())
    }

    /// The value of OPTIONS for the team server.
    pub(super) fn server_options(&self) -> Result<Option<String>> {
        if !self.has_options {
            return Ok(None);
        }
        // Claude expands ${NAME} in the environment of MCP servers.
        let text = serde_json::to_string(&self.options)?.replace('$', "\\u0024");
        Ok(Some(text))
    }

    pub(in crate::team) fn current(host: &str) -> Self {
        let raw = std::env::var(KEY).ok();
        Self::restore(host, raw.as_deref(), std::env::var(OPTIONS).ok().as_deref())
    }

    fn restore(host: &str, raw: Option<&str>, options: Option<&str>) -> Self {
        let empty = || Self {
            lost: host == "grok",
            host: host.into(),
            ..Self::default()
        };
        let Some(raw) = raw else {
            return empty();
        };
        let Ok(mut access) = serde_json::from_str::<Self>(raw) else {
            return Self {
                lost: true,
                ..empty()
            };
        };
        if access.host != host || (host == "grok" && access.marker.is_none()) {
            return empty();
        }
        if access.has_options {
            match options.and_then(|v| serde_json::from_str(v).ok()) {
                Some(options) => access.options = options,
                None => access.lost = true,
            }
        }
        if host == "grok" {
            // OPTIONS is a separate channel. Never replay arbitrary argv from it.
            let mut args = access.options.args.iter();
            let mut valid = true;
            while let Some(arg) = args.next() {
                valid &= match arg.as_str() {
                    "--allow" => args.next().is_some_and(|rule| grok_argument(rule)),
                    "--disable-web-search" | "--no-subagents" | "--no-memory" => true,
                    _ => false,
                };
            }
            access.lost |=
                access.has_options != (access.options != Options::default())
                    || !access.mode.as_deref().is_none_or(grok_mode)
                    || access.options.deny.iter().any(|r| !grok_argument(r))
                    || access.options.removed.iter().any(|t| !grok_tool_name(t))
                    || access.options.tools.as_ref().is_some_and(|list| {
                        list.is_empty() || list.iter().any(|t| !grok_tool_name(t))
                    })
                    || !valid;
        }
        access
    }

    /// Why no agent can start. Never replace unknown rights with a guess.
    pub(in crate::team) fn check(&self) -> Result<()> {
        anyhow::ensure!(
            !self.lost && !(self.host == "grok" && self.marker.is_some() && self.live.is_none()),
            "Parley cannot read the launch options of this window, so the rights of its agents are unknown. No agent was started. Tell the user to close this window and run: parley resume"
        );
        Ok(())
    }

    fn mode_path(&self) -> Result<Option<PathBuf>> {
        let Some(id) = self.marker.as_deref() else {
            return Ok(None);
        };
        anyhow::ensure!(
            id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid access marker"
        );
        Ok(Some(monitor::directory()?.join(format!("{id}.mode"))))
    }

    fn path(&self) -> Option<PathBuf> {
        self.mode_path().ok().flatten()
    }

    // Only the validated parent hook can report a live mode. A payload alone
    // never turns on a bypass that the user has not allowed at launch.
    pub(in crate::team) fn observe(host: &str, value: &str) -> Result<()> {
        anyhow::ensure!(host != "grok", GROK_POLICY);
        let access = Self::current(host);
        let mode = match host {
            "pi" if pi_mode(value) => value,
            "pi" => return Ok(()),
            // Codex exposes a compatibility mode, not its approval policy.
            // Only plan is unambiguous. Its other rights arrive with calls.
            "codex" if value == "plan" => value,
            "codex" => "manual",
            _ if value == BYPASS && (access.bypass || access.may_bypass) => value,
            _ if value == BYPASS => "manual",
            _ => match claude_mode(value) {
                Some(mode) => mode,
                None => return Ok(()),
            },
        };
        let Some(path) = access.mode_path()? else {
            return Ok(());
        };
        if read_mode(host, &path).as_deref() == Some(mode) {
            return Ok(());
        }
        // Until this is saved the server starts agents with the old rights and the
        // hook rejects the message, so a passing error deserves another try.
        let save = || -> Result<()> {
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            tmp.write_all(mode.as_bytes())?;
            tmp.persist(&path)?;
            Ok(())
        };
        for _ in 0..4 {
            if save().is_ok() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        save()
    }

    /// Codex describes the rights of the current turn in every MCP call.
    pub(in crate::team) fn observe_call(&mut self, meta: &Value) {
        if self.host != "codex" {
            return;
        }
        let turn = &meta["x-codex-turn-metadata"];
        if let Some(policy) = turn["approval_policy"].as_str() {
            self.codex_approval = Some(policy.to_owned());
        }
        let known = match turn["sandbox_mode"].as_str() {
            Some("read-only") => Some(Level::Read),
            Some("danger-full-access") => Some(Level::Full),
            Some("workspace-write") if turn["auto_review_enabled"] == true => Some(Level::Auto),
            Some("workspace-write") => Some(Level::Edits),
            // This Codex has never described its rights. Its options decide.
            _ if turn.is_null() && self.codex.is_none() => return,
            _ => None,
        };
        self.unclear = known.is_none();
        // Never keep a bypass that Codex no longer confirms, and never lift
        // a read-only session because of an unknown name.
        self.codex = known.or_else(|| Some(self.level().min(Level::Ask)));
    }

    /// Known already at launch, so the manager learns it from its instructions.
    pub(in crate::team) fn hooks_off(&self) -> bool {
        self.no_hooks
    }

    /// Why agents may not have the current mode of the manager.
    pub(in crate::team) fn warning(&self) -> Option<&'static str> {
        if self.unclear {
            return Some(
                "Codex did not report a known access mode with this call. New turns of agents use its ordinary mode without any bypass. Tell the user now.",
            );
        }
        // A hook runs before every call from these CLIs and reports the mode.
        (self.no_hooks
            || (matches!(self.host.as_str(), "claude" | "pi")
                && self.marker.is_some()
                && self.live.is_none()))
        .then_some(
            "The hooks of Parley do not work in this session, so agents keep the mode from its start even after the user switches it. Tell the user now. To change the rights of agents, the user must close this window and run parley resume with the new mode.",
        )
    }

    /// Read the mode the user has selected since the last call.
    pub(in crate::team) fn refresh(&mut self) {
        if self.host == "grok" {
            return;
        }
        if let Some(mode) = self.path().and_then(|p| read_mode(&self.host, &p)) {
            self.live = Some(mode);
        }
    }

    pub(in crate::team) fn effective_approval(&self) -> Option<&str> {
        self.codex_approval.as_deref().or(self.approval.as_deref())
    }

    pub(in crate::team) fn codex_auto_sandbox(&self, write: bool) -> bool {
        write
            && self.level() == Level::Auto
            && !self.denied().shell
            && (self.host != "codex"
                || matches!(self.effective_approval(), None | Some("on-request")))
    }

    /// Only called for a read-only turn. Claude's native `plan` keeps a
    /// writable shell, so only a Claude Code manager grants it to Claude agents.
    pub(in crate::team) fn native_plan(&self) -> bool {
        self.host == "claude"
    }

    pub(in crate::team) fn host(&self) -> &str {
        &self.host
    }

    pub(in crate::team) fn codex_read_network(&self) -> bool {
        self.host != "codex"
    }

    pub(in crate::team) fn codex_ask_read_only(&self) -> bool {
        self.host != "codex" && self.level() == Level::Ask
    }

    /// Whether an AGY worker runs in Auto mode with shell commands enabled.
    pub(in crate::team) fn agy_auto_sandbox(&self, write: bool) -> bool {
        let codex_no_escalation =
            self.host == "codex" && self.effective_approval() == Some("never");
        write
            && !self.read_only()
            && self.level() == Level::Auto
            && !self.denied().shell
            && !codex_no_escalation
    }

    fn codex_sandbox_level(&self) -> Level {
        self.codex.unwrap_or(match self.mode.as_deref() {
            Some("read-only") => Level::Read,
            _ if self.bypass => Level::Full,
            Some("danger-full-access") => Level::Full,
            _ if self.reviews() => Level::Auto,
            Some("workspace-write") => Level::Edits,
            _ => Level::Ask,
        })
    }

    pub(in crate::team) fn level(&self) -> Level {
        // A live mode always replaces the one from the launch options.
        let mode = self.live.as_deref().or(self.mode.as_deref());
        match self.host.as_str() {
            "grok" if self.grok_sandbox.as_deref() == Some("read-only") => Level::Read,
            "claude" | "grok" => match mode {
                Some("plan") => Level::Read,
                Some("acceptEdits") => Level::Edits,
                Some("auto") => Level::Auto,
                Some(BYPASS) => Level::Full,
                None if self.bypass => Level::Full,
                _ => Level::Ask,
            },
            "codex" => {
                if self.live.as_deref() == Some("plan") {
                    return Level::Read;
                }
                let level = self.codex_sandbox_level();
                // "untrusted" asks before most commands, also inside the sandbox.
                if self.effective_approval() == Some("untrusted") && !self.bypass {
                    level.min(Level::Ask)
                } else {
                    level
                }
            }
            "pi" => {
                let level = match mode {
                    Some("plan") => Level::Read,
                    Some("build") => Level::Auto,
                    // Pi itself never asks. Its tools are the only limit.
                    Some("yolo" | NO_MODES) => Level::Full,
                    _ => Level::Ask,
                };
                // No mode gives back a tool that the user has turned off.
                level.min(if self.pi_tool("bash") {
                    Level::Full
                } else if self.pi_tool("edit") || self.pi_tool("write") {
                    Level::Edits
                } else {
                    Level::Read
                })
            }
            // parley demo has no manager whose rights it could take over.
            _ => Level::Read,
        }
    }

    fn reviews(&self) -> bool {
        self.approve_for_me
            || matches!(
                self.reviewer.as_deref(),
                Some("auto_review" | "guardian_subagent")
            )
    }

    /// Whether the launch options leave a tool on. Every way to turn tools
    /// off counts, because without modes Pi has no other limit.
    fn pi_tool(&self, name: &str) -> bool {
        let args = &self.options.args;
        let flag = |names: [&str; 2]| args.iter().any(|a| names.contains(&a.as_str()));
        let mut on = !flag(["--no-tools", "-nt"])
            && (name == "web_search"
                || name.starts_with("mcp__")
                || !flag(["--no-builtin-tools", "-nbt"]));
        if let Some(pair) = args.windows(2).rfind(|pair| pair[0] == "--tools") {
            let list: Vec<_> = pair[1].split(',').map(str::trim).collect();
            // Only +name and -name change the default tools.
            if list.iter().all(|t| t.starts_with(['+', '-'])) {
                for entry in list {
                    if covers(&entry[1..], name) {
                        on = entry.starts_with('+');
                    }
                }
            } else {
                on = list
                    .iter()
                    .any(|t| covers(t.strip_prefix('+').unwrap_or(t), name));
            }
        }
        on && !self.options.deny.iter().any(|rule| covers(rule, name))
    }

    pub(in crate::team) fn read_only(&self) -> bool {
        self.level() == Level::Read
    }

    // Codex options kept in args are normalized flag/value pairs.
    fn codex_overrides(&self) -> impl DoubleEndedIterator<Item = (&str, &str)> {
        self.options
            .args
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|[flag, _]| flag == "-c")
            .filter_map(|[_, arg]| arg.split_once('='))
            .map(|(key, value)| (key.trim(), value.trim()))
    }

    fn codex_temp_exclusions(&self, configured: (bool, bool)) -> (bool, bool) {
        if self.host != "codex" {
            return (false, false);
        }
        let (mut no_slash_tmp, mut no_tmpdir) = configured;
        for (key, value) in self.codex_overrides() {
            let plain = value.trim_matches(['\'', '"']);
            match key {
                "sandbox_workspace_write.exclude_slash_tmp" => {
                    if let Ok(v) = plain.parse::<bool>() {
                        no_slash_tmp = v;
                    }
                }
                "sandbox_workspace_write.exclude_tmpdir_env_var" => {
                    if let Ok(v) = plain.parse::<bool>() {
                        no_tmpdir = v;
                    }
                }
                "sandbox_workspace_write" => {
                    if let Ok(toml::Value::Table(tbl)) = value.parse::<toml::Value>() {
                        if let Some(v) = tbl.get("exclude_slash_tmp").and_then(toml::Value::as_bool)
                        {
                            no_slash_tmp = v;
                        }
                        if let Some(v) = tbl
                            .get("exclude_tmpdir_env_var")
                            .and_then(toml::Value::as_bool)
                        {
                            no_tmpdir = v;
                        }
                    }
                }
                _ => {}
            }
        }
        (no_slash_tmp, no_tmpdir)
    }

    /// Options win over the files of Codex.
    fn codex_own_profile(&self, configured: bool) -> bool {
        self.codex_overrides()
            .rfind(|(key, _)| config_root(key) == "default_permissions")
            .map_or(configured, |(_, name)| {
                !name.trim_matches(['\'', '"']).starts_with(':')
            })
    }

    /// Whether Parley still has to select the sandbox of a Codex agent.
    /// `configured` covers any choice in the user's files, `profile` only
    /// a permission profile, which may differ from the plain modes.
    pub(in crate::team) fn codex_sandbox_open(&self, configured: bool, profile: bool) -> bool {
        self.host == "codex"
            && self.level() != Level::Full
            && !self.chooses_mode()
            && !self.codex_overrides().any(|(key, _)| {
                matches!(
                    config_root(key),
                    "sandbox_mode" | "default_permissions" | "profiles"
                )
            })
            // Rights reported by Codex are newer than a plain mode in a file.
            && !(if self.codex.is_some() { profile } else { configured })
    }

    pub(in crate::team) fn profile(&self) -> Option<&str> {
        if self.host != "codex" {
            return None;
        }
        // Inspect legacy selectors for config discovery only. Forward the
        // original -c unchanged, since modern Codex rejects legacy profiles.
        self.profile.as_deref().or_else(|| {
            self.codex_overrides().rev().find_map(|(key, value)| {
                (key.trim_matches(['\'', '"']) == "profile")
                    .then(|| value.trim_matches(['\'', '"']))
            })
        })
    }

    fn grok_tool(&self, name: &str) -> bool {
        let alias = match name {
            "run_terminal_command" => "run_terminal_cmd",
            "edit" => "search_replace",
            _ => name,
        };
        !self.denies(name)
            && !self.denies(alias)
            && self
                .options
                .tools
                .as_ref()
                .is_none_or(|list| list.iter().any(|t| t == name || t == alias))
    }

    /// Grok splits a value at every comma.
    fn grok_denials(&self) -> Vec<String> {
        let deny: Vec<_> = self.options.deny.iter().map(String::as_str).collect();
        rules(&deny)
    }

    fn denies(&self, tool: &str) -> bool {
        self.options
            .deny
            .iter()
            .chain(&self.options.removed)
            .any(|rule| rule == tool)
    }

    fn denied(&self) -> Denied {
        // An explicit list of tools also takes away the ones it leaves out.
        // Each tool can be gone for a different reason, so check one by one.
        let gone = |tool: &str| {
            self.denies(tool)
                || self
                    .options
                    .tools
                    .as_ref()
                    .is_some_and(|list| !list.iter().any(|t| t == "default" || t == tool))
        };
        match self.host.as_str() {
            "grok" => {
                let web = self
                    .options
                    .args
                    .iter()
                    .any(|a| a == "--disable-web-search");
                let rules = self.grok_denials();
                // Write is another name for Edit in a rule.
                let files = rules.iter().any(|r| matches!(r.as_str(), "Edit" | "Write"));
                Denied {
                    read: GROK_READ.iter().all(|t| !self.grok_tool(t)),
                    shell: !self.grok_tool("run_terminal_command")
                        || rules.iter().any(|r| r == "Bash"),
                    edit: !self.grok_tool("edit") || files,
                    write: !self.grok_tool("write") || files,
                    search: web || !self.grok_tool("web_search"),
                    fetch: web || !self.grok_tool("web_fetch"),
                }
            }
            "claude" => Denied {
                read: READ_TOOLS.iter().all(|t| gone(t)),
                shell: gone("Bash"),
                edit: gone("Edit"),
                write: gone("Write"),
                search: gone("WebSearch"),
                fetch: gone("WebFetch"),
            },
            "codex" => {
                let web = self.codex_overrides().any(|(key, value)| {
                    (key == "web_search" && value.contains("disabled"))
                        || (key == "tools.web_search" && value == "false")
                });
                Denied {
                    shell: self.denies("shell_tool"),
                    search: web,
                    fetch: web,
                    ..Denied::default()
                }
            }
            "pi" => Denied {
                read: !PI_READ.iter().any(|t| self.pi_tool(t)),
                shell: !self.pi_tool("bash"),
                edit: !self.pi_tool("edit"),
                write: !self.pi_tool("write"),
                search: !self.pi_tool("web_search"),
                fetch: !self.pi_tool("web_search"),
            },
            _ => Denied::default(),
        }
    }

    /// Codex also edits through the shell, so only its read-only agent, without
    /// MCP, plugins and rules, keeps a denial of edits from another CLI.
    pub(in crate::team) fn codex_reads(&self) -> bool {
        let denied = self.denied();
        self.read_only() || (self.host != "codex" && (denied.edit || denied.write))
    }

    /// Denials that other CLIs cannot express. They hold only for agents of
    /// the manager's CLI (or cannot be enforced in all other CLIs), so the
    /// launcher names them to the user.
    pub(super) fn own_cli_only(&self) -> Vec<&str> {
        if self.host == "grok" {
            return Vec::new();
        }
        let denied = self.denied();
        self.options
            .deny
            .iter()
            .map(String::as_str)
            .filter(|rule| match *rule {
                "Bash" | "bash" | "shell_tool" => !denied.shell,
                // AGY and Codex cannot deny Edit separately from Write.
                "Edit" | "edit" => !(denied.edit && denied.write),
                "Write" | "write" => !denied.write,
                "Read" | "Grep" | "Glob" | "read" | "grep" | "find" | "ls" => !denied.read,
                // Codex and Pi enforce WebSearch denials; AGY has a separate warning.
                "WebSearch" | "web_search" => !denied.search,
                // Codex and Pi have one tool for the web, AGY only this half.
                "WebFetch" => !(denied.search && denied.fetch),
                _ => true,
            })
            .collect()
    }

    /// AGY has no permission rule that disables its built-in `search_web` tool.
    pub(super) fn agy_unenforced_web_search(&self) -> bool {
        self.denied().search
    }

    /// The first limit of the manager that an agent of another CLI cannot keep,
    /// when one of the two is Grok. Never drop a limit without a word.
    fn grok_blocker(&self, backend: &str) -> Option<String> {
        let d = self.denied();
        let arg = |names: &[&str]| {
            let found = self
                .options
                .args
                .iter()
                .find(|a| names.contains(&a.as_str()));
            found.cloned()
        };
        match self.host.as_str() {
            "grok" => {
                if let Some(profile) = self.grok_sandbox.as_deref()
                    && !matches!(profile, "disabled" | "off")
                {
                    return Some(format!("--sandbox {profile}"));
                }
                if self.options.tools.is_some() {
                    return Some("--tools".into());
                }
                let rules = self.options.deny.iter().chain(&self.options.removed);
                arg(&["--no-subagents", "--no-memory"])
                    .or_else(|| {
                        let known = |rule: &&String| {
                            !matches!(
                                rule.as_str(),
                                "Bash"
                                    | "run_terminal_command"
                                    | "run_terminal_cmd"
                                    | "search_replace"
                                    | "Write"
                                    | "write"
                                    | "Edit"
                                    | "edit"
                                    | "web_search"
                                    | "web_fetch"
                            )
                        };
                        let rule = rules.clone().find(known)?;
                        Some(super::super::diagnostics::clean(rule, 64))
                    })
                    .or_else(|| (backend == "agy" && d.search).then(|| "web_search".into()))
                    .or_else(|| {
                        (d.fetch && !d.search && !matches!(backend, "claude" | "agy"))
                            .then(|| "web_fetch".into())
                    })
            }
            "claude" => arg(&["--restricted"])
                .or_else(|| {
                    let mut args = self.options.args.iter();
                    let value = args.find(|a| *a == "--settings").and(args.next())?;
                    (settings(value)?["sandbox"]["enabled"] == true)
                        .then(|| "sandbox (--settings)".into())
                })
                .or_else(|| {
                    let mut deny = self.options.deny.iter();
                    let rule = deny.find(|rule| grok_rules(rule).is_none())?;
                    Some(super::super::diagnostics::clean(rule, 64))
                }),
            // A pattern for all tools may mean those of a server.
            "pi" => self
                .pi_denials()
                .find(|rule| rule.contains('*') && *rule != "*" && !rule.starts_with("mcp__"))
                .map(|rule| super::super::diagnostics::clean(rule, 64)),
            "codex" if self.grok_worker_sandbox(true) == Some("workspace") => self
                .codex_overrides()
                .map(|(key, _)| key)
                .find(|key| config_root(key) == "permissions")
                .map(Into::into),
            _ => None,
        }
    }

    fn pi_denials(&self) -> impl Iterator<Item = &str> {
        let tools = self.options.args.windows(2).filter(|p| p[0] == "--tools");
        let off = tools.flat_map(|p| p[1].split(','));
        let off = off.filter_map(|t| t.trim().strip_prefix('-'));
        self.options.deny.iter().map(String::as_str).chain(off)
    }

    fn grok_cross(&self, backend: &str) -> Result<()> {
        match self.grok_blocker(backend) {
            Some(name) => Err(cannot_keep(backend, &name)),
            None => Ok(()),
        }
    }

    /// Limits of another CLI as arguments of Grok, and the reading tools left.
    fn grok_translated(&self) -> (Vec<String>, Vec<&'static str>) {
        let denied = self.denied();
        let lists = |tool: &str| {
            let tools = self.options.tools.as_ref();
            tools.is_none_or(|list| list.iter().any(|t| t == "default" || t == tool))
        };
        let mut rules = Vec::new();
        for (off, rule) in [
            (denied.shell, "Bash"),
            (denied.edit, "Edit"),
            (denied.write, "Write"),
        ] {
            rules.extend(off.then(|| rule.to_owned()));
        }
        let mut read = GROK_READ.to_vec();
        match self.host.as_str() {
            "claude" => {
                // grok_blocker has refused the others.
                let known = self.options.deny.iter().filter_map(|r| grok_rules(r));
                rules.extend(known.flatten());
                if !lists("Agent") && !lists("Task") {
                    rules.push("Agent".into());
                }
                if self
                    .options
                    .args
                    .iter()
                    .any(|a| matches!(a.as_str(), "--strict-mcp-config" | "--safe-mode" | "--bare"))
                {
                    rules.push("mcp__*".into());
                }
                read.retain(|name| {
                    let tool = match *name {
                        "read_file" => "Read",
                        "grep" => "Grep",
                        _ => "Glob",
                    };
                    lists(tool) && !self.denies(tool)
                });
            }
            "pi" => {
                let mcp = self.pi_denials().filter(|rule| rule.starts_with("mcp__"));
                rules.extend(mcp.map(String::from));
                if !self.pi_tool("mcp__any__any") {
                    rules.push("mcp__*".into());
                }
                read.retain(|name| {
                    self.pi_tool(match *name {
                        "read_file" => "read",
                        "glob" => "find",
                        "list_dir" => "ls",
                        name => name,
                    })
                });
            }
            _ => {
                if self.denies("multi_agent") {
                    rules.push("Agent".into());
                }
            }
        }
        let mut args = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for rule in rules.into_iter().filter(|r| seen.insert(r.clone())) {
            args.extend(["--deny".into(), rule]);
        }
        if denied.search || denied.fetch {
            args.push("--disable-web-search".into());
        }
        let gone: Vec<_> = GROK_READ
            .into_iter()
            .filter(|t| !read.contains(t))
            .collect();
        if !gone.is_empty() {
            args.extend(["--disallowed-tools".into(), gone.join(",")]);
        }
        (args, read)
    }

    /// What the manager does without asking. Nobody can answer a headless Grok,
    /// and there its acceptEdits refuses every edit that no rule allows.
    ///
    /// Folders become rules, too. Grok refuses --add-dir next to the project, in
    /// a folder it does not trust, in any sandbox and with -r. Reading there
    /// needs no consent.
    fn grok_allow(&self, cmd: &mut Command) {
        let mut rules = std::collections::BTreeSet::new();
        if self.level() == Level::Edits && !self.codex_reads() {
            rules.insert("Edit(./**)".to_owned());
            // A rule to allow counts as written and with links followed, without "..".
            let mut dirs = Vec::new();
            for dir in &self.dirs {
                dirs.extend(dir.canonicalize().ok());
                dirs.extend(std::path::absolute(dir).ok().filter(|dir| {
                    !dir.components()
                        .any(|part| part == std::path::Component::ParentDir)
                }));
            }
            // A name with the syntax of patterns could allow more.
            let special = ['*', '?', '[', ']', '{', '}', '(', ')', ',', '\\', '$'];
            let dirs = dirs.iter().filter_map(|dir| dir.to_str());
            for dir in dirs.filter(|dir| !dir.contains(special)) {
                rules.insert(format!("Edit({}/**)", dir.trim_end_matches('/')));
            }
        }
        if self.host == "claude" {
            let mut args = self.options.args.iter();
            args.find(|arg| *arg == "--allowedTools");
            let own: Vec<_> = args.take_while(|arg| !arg.starts_with("--")).collect();
            // Grok does not tell Edit from Write, so it takes both.
            let both = |rule: &&&String| {
                let other = [("Edit", "Write"), ("Write", "Edit")];
                let twin = other
                    .iter()
                    .find_map(|(a, b)| Some(format!("{b}{}", rule.strip_prefix(a)?)));
                twin.is_none_or(|twin| own.contains(&&twin))
            };
            rules.extend(
                own.iter()
                    .filter(both)
                    .filter_map(|rule| grok_allowed(rule)),
            );
        }
        for rule in rules {
            cmd.args(["--allow", &rule]);
        }
    }

    /// The folders of a Grok manager. Its session keeps them from the start.
    pub(in crate::team) fn grok_dirs(&self, write: bool) -> Vec<PathBuf> {
        let open = matches!(
            self.grok_worker_sandbox(write),
            None | Some("disabled" | "off")
        );
        if self.host != "grok" || !open {
            return Vec::new();
        }
        let dirs = self.dirs.iter().filter_map(|d| std::path::absolute(d).ok());
        dirs.collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Everything that Grok fixes when a session starts.
    pub(in crate::team) fn grok_binding(&self, write: bool) -> String {
        let mut out = self
            .grok_worker_sandbox(write)
            .unwrap_or("inherit")
            .to_owned();
        for dir in self.grok_dirs(write) {
            out.push('\n');
            out.push_str(&dir.to_string_lossy());
        }
        out
    }

    // Grok binds this choice to a session. None leaves the user's defaults intact.
    fn grok_worker_sandbox(&self, write: bool) -> Option<&str> {
        if !write || self.read_only() {
            Some("read-only")
        } else if self.host == "codex"
            && matches!(self.codex_sandbox_level(), Level::Auto | Level::Edits)
        {
            // An untrusted approval policy lowers workspace-write to Ask,
            // but the filesystem restriction still applies.
            Some("workspace")
        } else {
            self.grok_sandbox.as_deref()
        }
    }

    fn grok_limit(&self, write: bool, cmd: &mut Command) -> Result<()> {
        cmd.args(["--deny", grok::DENY]);
        let mut read = GROK_READ.to_vec();
        if self.host == "grok" {
            read.retain(|t| self.grok_tool(t));
            for rule in &self.options.deny {
                // A window only warns about a rule like Skill(x), an agent stops.
                let parts = rules(&[rule]);
                let bad = |r: &String| {
                    ["Skill", "SlashCommand", "NotebookEdit", "Agent(", "Task("]
                        .iter()
                        .any(|name| r.starts_with(name))
                };
                if parts.iter().any(bad) {
                    for rule in parts {
                        let keep = if bad(&rule) {
                            grok_rules(&rule).unwrap_or_default()
                        } else {
                            vec![rule]
                        };
                        for rule in keep {
                            cmd.args(["--deny", &rule]);
                        }
                    }
                } else {
                    cmd.args(["--deny", rule]);
                }
            }
            if !self.options.removed.is_empty() {
                cmd.args(["--disallowed-tools", &self.options.removed.join(",")]);
            }
            if write {
                if let Some(tools) = &self.options.tools {
                    cmd.args(["--tools", &tools.join(",")]);
                }
                cmd.args(&self.options.args);
            } else {
                let web = self.options.args.iter();
                cmd.args(web.filter(|arg| *arg == "--disable-web-search"));
            }
        } else {
            let (args, left) = self.grok_translated();
            cmd.args(args);
            read = left;
        }
        if write {
            self.grok_allow(cmd);
        }
        if let Some(profile) = self.grok_worker_sandbox(write) {
            cmd.args(["--sandbox", profile]);
        }
        if !write {
            // Do not weaken a separate network or shell sandbox by replacing it.
            if let Some(profile) = self.grok_sandbox.as_deref()
                && !matches!(profile, "disabled" | "off" | "read-only")
            {
                return Err(cannot_keep(grok::BACKEND, &format!("--sandbox {profile}")));
            }
            if read.is_empty() {
                return Err(cannot_keep(grok::BACKEND, "brak narzędzi odczytu"));
            }
            cmd.args(["--tools", &read.join(",")]);
            // That list leaves MCP on, and a server can change anything. The lists
            // of tools to remove join, and a denial wins over every other rule.
            cmd.args(["--disallowed-tools", "search_tool,use_tool"]);
            cmd.args(["--deny", "MCPTool(*)"]);
            cmd.args(["--no-memory", "--no-subagents"]);
            // Grok cannot switch off its own hooks, but they stay in its sandbox.
            cmd.env("GROK_CLAUDE_HOOKS_ENABLED", "0");
            cmd.env("GROK_CURSOR_HOOKS_ENABLED", "0");
        }
        Ok(())
    }

    /// Denials that also hold for an agent limited to reading. They never
    /// widen the tools selected for such an agent.
    fn limit(&self, backend: &str, write: bool, cmd: &mut Command) -> anyhow::Result<()> {
        if self.host == "grok" && backend == "grok" {
            return self.grok_limit(write, cmd);
        }
        if self.host != backend {
            return self.limit_other(backend, write, cmd);
        }
        match backend {
            "claude" => {
                let mut deny = self.options.deny.clone();
                if let Some(tools) = &self.options.tools
                    && !tools.iter().any(|t| t == "default")
                {
                    // Keep omitted read tools denied even in plan mode.
                    let web = WEB_TOOLS.iter().filter(|_| !write);
                    let all = READ_TOOLS.iter().chain(web);
                    let missing = all.filter(|t| !tools.iter().any(|s| s == *t));
                    deny.extend(missing.map(|t| t.to_string()));
                }
                if self.options.args.iter().any(|a| a == "--settings") {
                    deny.push("mcp__parley_team".into());
                }
                if !deny.is_empty() {
                    cmd.arg("--disallowedTools").args(deny);
                }
            }
            "pi" => {
                if !self.options.deny.is_empty() {
                    let mut deny = self.options.deny.clone();
                    deny.push("mcp__parley_team__*".into());
                    cmd.arg("--exclude-tools").arg(deny.join(","));
                }
                let tools = PI_READ.map(|t| self.pi_tool(t).then_some(t));
                if !write && tools.contains(&None) {
                    let tools: Vec<_> = tools.into_iter().flatten().collect();
                    if tools.is_empty() {
                        cmd.arg("--no-tools");
                    } else {
                        cmd.args(["--tools", &tools.join(",")]);
                    }
                }
            }
            "codex" => {
                for feature in &self.options.deny {
                    cmd.args(["--disable", feature]);
                }
                // A read-only agent gets no other options of the manager.
                if !write {
                    for (key, value) in self.codex_overrides() {
                        if matches!(key, "web_search" | "tools.web_search") {
                            cmd.args(["-c", &format!("{key}={value}")]);
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn limit_other(&self, backend: &str, write: bool, cmd: &mut Command) -> anyhow::Result<()> {
        self.limit_other_with(backend, write, &AgyEnv::system_for(self), cmd)
    }

    fn limit_other_with(
        &self,
        backend: &str,
        write: bool,
        agy_env: &AgyEnv,
        cmd: &mut Command,
    ) -> anyhow::Result<()> {
        let denied = self.denied();
        if self.host == "grok" || backend == "grok" {
            self.grok_cross(backend)?;
            if backend == "grok" {
                // Such a profile may also deny reading.
                if self.codex_sandbox_level() != Level::Full {
                    anyhow::ensure!(
                        agy_env.own_profile.is_some(),
                        "Agent {backend} nie może wystartować: nieczytelny plik konfiguracji Codexa."
                    );
                    if agy_env.own_profile == Some(true) {
                        return Err(cannot_keep(backend, "default_permissions"));
                    }
                }
                // The sandbox of Grok always lets commands write there.
                if self.grok_worker_sandbox(true) == Some("workspace")
                    && !(agy_env.allow_slash_tmp && agy_env.allow_tmpdir)
                {
                    return Err(cannot_keep(backend, "sandbox_workspace_write.exclude_*"));
                }
                return self.grok_limit(write, cmd);
            }
        }
        let select = |rows: &[(bool, &[&'static str])]| -> Vec<&'static str> {
            rows.iter()
                .filter(|(on, _)| *on)
                .flat_map(|(_, names)| names.iter().copied())
                .collect()
        };
        match backend {
            "claude" => {
                let deny = select(&[
                    (denied.read, &READ_TOOLS),
                    (denied.shell, &["Bash"]),
                    (denied.edit, &["Edit"]),
                    (denied.write, &["Write"]),
                    (denied.edit, &["NotebookEdit"]),
                    (denied.search, &["WebSearch"]),
                    (denied.fetch, &["WebFetch"]),
                ]);
                if !deny.is_empty() {
                    cmd.arg("--disallowedTools").args(deny);
                }
            }
            "codex" => {
                if denied.shell {
                    cmd.args(["--disable", "shell_tool"]);
                }
                if denied.search {
                    cmd.args(["-c", r#"web_search="disabled""#]);
                }
            }
            "agy" => {
                let read = !write;
                let level = self.level();
                // In AGY, both `write_file` and `edit_file` check `write_file(*)`;
                // `edit_file(*)` alone is ignored by AGY 1.6.6.
                let deny: Vec<String> = select(&[
                    (denied.shell || read, &["command(*)"]),
                    (denied.write || denied.edit || read, &["write_file(*)"]),
                    (denied.edit || read, &["edit_file(*)"]),
                    (read, &["mcp(*)", "execute_url(*)", "download_url(*)"]),
                    (denied.read, &["read_file(*)"]),
                    (denied.fetch, &["read_url(*)"]),
                ])
                .into_iter()
                .map(str::to_owned)
                .collect();
                // AGY's default mode (`agentMode: ""`) auto-approves workspace
                // writes unless `write_file(*)` is put in `ask`.
                let ask: Vec<String> =
                    if write && level == Level::Ask && !denied.write && !denied.edit {
                        vec!["write_file(*)".to_owned()]
                    } else {
                        Vec::new()
                    };
                let temp_allow = if agy_allows_temp_writes(&self.host, level, write, &denied) {
                    let (no_slash, no_tmp) = self
                        .codex_temp_exclusions((!agy_env.allow_slash_tmp, !agy_env.allow_tmpdir));
                    let effective_env = AgyEnv {
                        home: agy_env.home.clone(),
                        tmpdir: agy_env.tmpdir.clone(),
                        user_settings: agy_env.user_settings.clone(),
                        allow_slash_tmp: !no_slash,
                        allow_tmpdir: !no_tmp,
                        own_profile: agy_env.own_profile,
                    };
                    agy_temp_write_rules(&effective_env)
                } else {
                    Vec::new()
                };
                let codex_edits_sandbox =
                    write && level == Level::Edits && self.host == "codex" && !denied.shell;
                let (user_allow, user_ask, user_deny) =
                    agy_user_permissions(agy_env.user_settings.as_deref())?;
                let mut settings = json!({});
                if !deny.is_empty()
                    || !ask.is_empty()
                    || (read && !denied.fetch)
                    || !temp_allow.is_empty()
                {
                    let mut all_deny = deny;
                    for rule in user_deny {
                        push_unique(&mut all_deny, rule);
                    }
                    let mut all_ask = ask;
                    for rule in user_ask {
                        push_unique(&mut all_ask, rule);
                    }
                    let mut all_allow = Vec::new();
                    if read {
                        if !denied.fetch {
                            all_allow.push("read_url(*)".to_owned());
                        }
                    } else {
                        for rule in user_allow.into_iter().chain(temp_allow) {
                            push_unique(&mut all_allow, rule);
                        }
                    }
                    if !all_allow.is_empty() {
                        settings["permissions"]["allow"] = json!(all_allow);
                    }
                    if !all_ask.is_empty() {
                        settings["permissions"]["ask"] = json!(all_ask);
                    }
                    if !all_deny.is_empty() {
                        settings["permissions"]["deny"] = json!(all_deny);
                    }
                }
                // AGY has no flag for its ordinary mode. Without this it
                // starts in the user's saved mode, by default auto.
                if write && level == Level::Ask {
                    settings["agentMode"] = json!("");
                }
                // Codex `workspace-write` runs shell commands inside its sandbox.
                // AGY `--mode accept-edits` disables the sandbox unless enabled.
                if codex_edits_sandbox {
                    settings["toolPermission"] = json!("proceed-in-sandbox");
                }
                // AGY takes one --settings, so build it in a single place.
                if settings != json!({}) {
                    cmd.arg("--settings").arg(settings.to_string());
                }
            }
            "pi" => {
                let mut deny = select(&[
                    (denied.read, &PI_READ),
                    (denied.shell, &["bash"]),
                    (denied.edit, &["edit"]),
                    (denied.write, &["write"]),
                    (denied.search, &["web_search"]),
                ]);
                if !deny.is_empty() {
                    deny.push("mcp__parley_team__*");
                    cmd.arg("--exclude-tools").arg(deny.join(","));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Permission arguments for one agent. A CLI other than the manager's
    /// gets the closest mode that never exceeds the manager. Only native
    /// Claude plan can keep all the manager's options while reading.
    pub(in crate::team) fn apply(
        &self,
        backend: &str,
        write: bool,
        cmd: &mut Command,
    ) -> anyhow::Result<()> {
        let write = write && !self.read_only();
        if self.host == "grok" || backend == "grok" {
            self.check()?;
        }
        self.limit(backend, write, cmd)?;
        if backend == "grok" {
            if write {
                self.translate(backend, false, cmd);
            } else {
                cmd.args(["--permission-mode", "dontAsk"]);
            }
            return Ok(());
        }
        // A native Claude plan still needs the user's tool list, settings,
        // MCP restrictions and plugin selection. Task::command sets plan.
        if !write && !(backend == "claude" && self.host == "claude") {
            return Ok(());
        }
        if self.host != backend {
            self.translate(backend, super::super::config::pi_modes(), cmd);
            return Ok(());
        }
        match backend {
            "claude" if !write => {}
            "claude" => match self.live.as_deref().or(self.mode.as_deref()) {
                Some(BYPASS) => {
                    cmd.arg("--dangerously-skip-permissions");
                }
                Some(mode) => {
                    cmd.args(["--permission-mode", mode]);
                }
                None if self.bypass => {
                    cmd.arg("--dangerously-skip-permissions");
                }
                None => {}
            },
            "codex" => self.apply_codex(cmd),
            "pi" => {
                if let Some(mode) = self.live.as_deref().or(self.mode.as_deref())
                    && mode != NO_MODES
                {
                    cmd.args(["--perm", mode]);
                }
                if let Some(trust) = self.trust {
                    cmd.arg(if trust { "--approve" } else { "--no-approve" });
                }
            }
            _ => return Ok(()),
        }
        for dir in &self.dirs {
            if let Ok(path) = std::path::absolute(dir) {
                cmd.arg("--add-dir").arg(path);
            }
        }
        if let Some(tools) = &self.options.tools {
            cmd.arg("--tools");
            if tools.is_empty() {
                cmd.arg("");
            }
            cmd.args(tools);
        }
        cmd.args(&self.options.args);
        Ok(())
    }

    fn apply_codex(&self, cmd: &mut Command) {
        if let Some(profile) = &self.profile {
            cmd.arg(format!("--profile={profile}"));
        }
        let level = self.level();
        if level == Level::Full {
            cmd.arg("--dangerously-bypass-approvals-and-sandbox");
            return;
        }
        // The user can leave the mode selected at launch. Then only the
        // rights reported by Codex are current.
        if self.approve_for_me || self.mode.is_some() || self.bypass {
            cmd.arg("--sandbox=workspace-write");
        }
        if let Some(approval) = self.effective_approval() {
            // exec accepts but ignores the interactive -a flag.
            cmd.arg("-c")
                .arg(format!("approval_policy={}", json!(approval)));
        }
        let reviewer = match self.codex {
            Some(_) if level == Level::Auto => Some("auto_review"),
            Some(_) => Some("user"),
            None if self.reviews() => Some("auto_review"),
            // Unknown rights leave the user's own configuration in charge.
            None => self.reviewer.as_deref(),
        };
        if let Some(reviewer) = reviewer {
            cmd.args(["-c", &format!("approvals_reviewer={}", json!(reviewer))]);
        }
    }

    fn translate(&self, backend: &str, pi_modes: bool, cmd: &mut Command) {
        let level = self.level();
        match (backend, level) {
            ("grok", _) => {
                let mode = match level {
                    Level::Full => BYPASS,
                    Level::Auto => "auto",
                    Level::Edits => "acceptEdits",
                    Level::Read => "dontAsk",
                    Level::Ask
                        if self.host == "grok"
                            && self.live.as_deref().or(self.mode.as_deref()) == Some("dontAsk") =>
                    {
                        "dontAsk"
                    }
                    Level::Ask => "default",
                };
                cmd.args(["--permission-mode", mode]);
            }
            (_, Level::Read) => {}
            ("claude" | "agy", Level::Full) => {
                cmd.arg("--dangerously-skip-permissions");
            }
            ("claude", _) => {
                let mode = match level {
                    Level::Auto => "auto",
                    Level::Edits => "acceptEdits",
                    _ => "manual",
                };
                cmd.args(["--permission-mode", mode]);
            }
            ("codex", Level::Full) => {
                cmd.arg("--dangerously-bypass-approvals-and-sandbox");
            }
            // Codex in workspace-write edits the project without asking, which
            // exceeds Ask mode of Claude/Pi. Use read-only sandbox while keeping
            // approval_policy=on-request and the remaining Codex tools.
            ("codex", Level::Ask) => {
                cmd.args([
                    "--sandbox=read-only",
                    "-c",
                    r#"approval_policy="on-request""#,
                    "-c",
                    r#"approvals_reviewer="user""#,
                ]);
            }
            // Set every value. The user's Codex configuration can allow more
            // than this manager may do.
            ("codex", _) => {
                let reviewer = if level == Level::Auto {
                    "auto_review"
                } else {
                    "user"
                };
                cmd.args([
                    "--sandbox=workspace-write",
                    "-c",
                    r#"approval_policy="on-request""#,
                    "-c",
                    &format!("approvals_reviewer={}", json!(reviewer)),
                ]);
            }
            ("agy", Level::Auto) => {
                cmd.args(["--mode", "auto"]);
            }
            ("agy", Level::Edits) => {
                cmd.args(["--mode", "accept-edits"]);
                if self.host == "codex" && !self.denied().shell {
                    cmd.arg("--sandbox");
                }
            }
            ("pi", _) if pi_modes => {
                let mode = match level {
                    Level::Full => "yolo",
                    Level::Auto => "build",
                    // Pi has no mode that accepts edits but asks for commands.
                    _ => "default",
                };
                cmd.args(["--perm", mode]);
            }
            // Pi without permission modes never asks. Leave out the tools
            // that the manager could not use freely.
            ("pi", Level::Full) => {}
            ("pi", Level::Auto | Level::Edits) => {
                cmd.args(["--tools", "read,grep,find,ls,edit,write"]);
            }
            ("pi", _) => {
                cmd.args(["--tools", "read,grep,find,ls"]);
            }
            _ => {}
        }
        if matches!(backend, "claude" | "codex" | "agy")
            && level != Level::Read
            && !(backend == "codex" && level == Level::Ask)
        {
            for dir in &self.dirs {
                if let Ok(path) = std::path::absolute(dir) {
                    cmd.arg("--add-dir").arg(path);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grok_args(opts: &[&str]) -> Access {
        Access::parse(
            "grok",
            &opts.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn grok_access_modes() {
        for (name, level, target) in [
            ("plan", Level::Read, "dontAsk"),
            ("default", Level::Ask, "default"),
            ("dontAsk", Level::Ask, "dontAsk"),
            ("acceptEdits", Level::Edits, "acceptEdits"),
            ("auto", Level::Auto, "auto"),
            (BYPASS, Level::Full, BYPASS),
        ] {
            let a = grok_args(&["--permission-mode", name, "--add-dir", "extra"]);
            assert_eq!(a.level(), level);
            let argv = flags("grok", &["--permission-mode", name], "grok");
            assert!(argv.windows(2).any(|p| p == ["--deny", grok::DENY]));
            assert!(argv.windows(2).any(|p| p == ["--permission-mode", target]));
            assert_eq!(argv.iter().filter(|s| *s == "--permission-mode").count(), 1);
            for cli in ["codex", "pi", "claude", "agy"] {
                let args = other_with(&a, cli, true, level != Level::Read, &clean_agy_env());
                let dir =
                    cli != "pi" && level != Level::Read && !(cli == "codex" && level == Level::Ask);
                assert_eq!(
                    args.matches("--add-dir ").count(),
                    usize::from(dir),
                    "{name} {cli}: {args}"
                );
                if level == Level::Full {
                    assert!(args.contains("dangerously") || args.contains("yolo"));
                }
            }
            let claude = flags("claude", &["--permission-mode", name], "grok");
            assert!(claude.windows(2).any(|p| p
                == [
                    "--permission-mode",
                    if name == "dontAsk" { "default" } else { target }
                ]));
        }
        assert!(flags("codex", &["-sworkspace-write"], "grok").contains(&"acceptEdits".into()));
        assert!(flags("pi", &["--perm=build"], "grok").contains(&"auto".into()));
    }

    #[test]
    fn grok_access_codex_workspace() {
        let mut a = Access::parse("codex", &[]);
        for (mode, expected) in [
            ("workspace-write", Some("workspace")),
            ("danger-full-access", None),
            ("workspace-write", Some("workspace")),
            ("read-only", Some("read-only")),
        ] {
            let approval = if mode == "workspace-write" {
                "untrusted"
            } else {
                "on-request"
            };
            a.observe_call(
                &json!({"x-codex-turn-metadata":{"sandbox_mode":mode,"approval_policy":approval}}),
            );
            let mut cmd = Command::new("grok");
            a.apply("grok", true, &mut cmd).unwrap();
            let mut args = cmd.get_args();
            let profile = args.find(|v| *v == "--sandbox").and_then(|_| args.next());
            assert_eq!(profile.and_then(|v| v.to_str()), expected);
        }
    }

    #[test]
    fn grok_access_aliases() {
        for profile in ["off", "disabled"] {
            let opts = ["--yolo", "--sandbox", profile];
            assert!(resumable("grok", &opts.map(String::from)));
            let a = grok_args(&opts);
            assert!(a.grok_shell());
            assert_eq!(a.level(), Level::Full);
            assert!(a.grok_cross("claude").is_ok());
            let argv = flags("grok", &opts, "grok");
            assert!(argv.windows(2).any(|p| p == ["--sandbox", profile]));
            assert!(argv.windows(2).any(|p| p == ["--permission-mode", BYPASS]));
            let mut cmd = Command::new("grok");
            a.apply("grok", false, &mut cmd).unwrap();
            assert!(cmd.get_args().any(|v| v == "read-only"));
            assert!(!cmd.get_args().any(|v| v == profile));
        }
        let a = grok_args(&["--tools=run_terminal_cmd,search_replace"]);
        assert!(a.grok_shell() && !a.denied().edit);
        let a = grok_args(&[
            "--deny=run_terminal_cmd",
            "--disallowed-tools=search_replace",
        ]);
        assert!(!a.grok_shell() && a.denied().shell && a.denied().edit);
        assert!(a.grok_cross("claude").is_ok());
        assert!(!grok_args(&["--deny=run_terminal_cmd(git *)"]).grok_shell());
    }

    #[test]
    fn grok_access_live() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        for mode in ["acceptEdits", "dontAsk"] {
            let mut a = grok_args(&["--permission-mode", mode]);
            let path = one.with_extension(mode);
            for _ in 0..2 {
                a.save_grok(&path, "default").unwrap();
                assert_eq!(a.read_grok(&path).unwrap().0, mode);
            }
            a.save_grok(&two, "plan").unwrap();
            a.save_grok(&path, BYPASS).unwrap();
            a.live = Some(a.read_grok(&path).unwrap().0);
            assert_eq!(a.level(), Level::Full);
            assert_eq!(a.read_grok(&two).unwrap().0, "plan");
            a.save_grok(&path, "default").unwrap();
            assert_eq!(a.read_grok(&path).unwrap().0, "default");
            assert!(a.save_grok(&path, "unknown").is_err());
            // After a failed save nobody knows the rights, until the next one.
            std::fs::remove_file(&path).unwrap();
            forget_grok(&path).unwrap();
            a.save_grok(&path, "default").unwrap();
            assert_eq!(a.read_grok(&path).unwrap().0, mode);
            forget_grok(&path).unwrap();
            assert!(a.read_grok(&path).is_err());
            a.save_grok(&path, "default").unwrap();
            assert_eq!(a.read_grok(&path).unwrap().0, "default");
        }
        let mut a = grok_args(&["--sandbox=read-only"]);
        a.live = Some(BYPASS.into());
        assert_eq!(a.level(), Level::Read);
        assert!(a.grok_refresh("../other").is_err());
    }

    #[test]
    fn grok_access_limits() {
        let opts = [
            "--always-approve",
            "--tools=grep,write,glob",
            "--disallowed-tools",
            "glob",
            "--deny=Bash(git *)",
            "--allow",
            "Bash(/bin/parley team wake-grok *)",
            "--no-subagents",
            "--disable-web-search",
            "--",
            "--permission-mode=auto",
        ];
        let a = grok_args(&opts);
        assert!(!a.grok_shell());
        assert!(grok_args(&[]).grok_shell());
        assert!(grok_args(&["--deny=MCPTool(other__*)"]).grok_shell());
        assert!(resumable("grok", &["--no-memory".into()]));
        let last = grok_args(&[
            "--permission-mode=auto",
            "--sandbox=strict",
            "--tools=grep",
            "--max-turns",
            "5",
            "--agent",
            "plan",
            "--agents={}",
            "--new-option",
            "--tools=write,",
            "--sandbox=off",
            "--permission-mode=plan",
        ]);
        last.passable().unwrap();
        assert!(last.level() == Level::Read && last.grok_sandbox.as_deref() == Some("off"));
        assert_eq!(last.options.tools.unwrap(), ["grep", "write"]);
        assert!(last.unsupported.is_empty());
        let e = grok_args(&["--agent=x", "--sandbox=mine", "--yolo"]).passable();
        assert!(
            e.unwrap_err()
                .to_string()
                .contains("ograniczenia --sandbox.")
        );
        for flag in [
            "--debug-file",
            "--system-prompt-file",
            "--system-prompt-override",
        ] {
            let a = grok_args(&[flag, "--yolo"]);
            assert!(!a.lost && a.level() == Level::Ask, "{flag}");
        }
        let raw = r#"{"host":"grok","marker":"aabbccddeeff","has_options":true}"#;
        for options in [
            None,
            Some("{}"),
            Some(r#"{"args":["--permission-mode","bypassPermissions"]}"#),
            Some(r#"{"deny":["--yolo"]}"#),
            Some(r#"{"tools":[]}"#),
            Some(r#"{"tools":["read_file,write"]}"#),
            Some(r#"{"removed":["--allow"]}"#),
        ] {
            assert!(Access::restore("grok", Some(raw), options).lost);
        }
        let writable = flags("grok", &opts, "grok").join(" ");
        assert!(!writable.contains("wake-grok"));
        assert!(writable.contains("--deny Bash(git *)"));
        assert!(writable.contains("--no-subagents"));
        assert!(writable.contains("--disable-web-search"));
        let mut cmd = Command::new("grok");
        a.apply("grok", false, &mut cmd).unwrap();
        let args: Vec<_> = cmd.get_args().map(|v| v.to_str().unwrap()).collect();
        assert!(
            args.windows(4)
                .any(|a| a == ["--sandbox", "read-only", "--tools", "grep"])
        );
        // The removed tools of the manager stay next to those for MCP.
        for pair in [
            ["--disallowed-tools", "glob"],
            ["--disallowed-tools", "search_tool,use_tool"],
            ["--deny", "Bash(git *)"],
            ["--deny", "MCPTool(*)"],
            ["--no-memory", "--no-subagents"],
        ] {
            assert!(args.windows(2).any(|a| a == pair), "{pair:?}: {args:?}");
        }
        assert!(a.apply("codex", true, &mut Command::new("codex")).is_err());
        for arg in [
            "--tools=write",
            "--permission-mode=other",
            "--always-approve=1",
            "--sandbox=???",
            "--deny",
            "--tools=",
        ] {
            assert!(
                grok_args(&[arg]).apply("grok", false, &mut cmd).is_err(),
                "{arg}"
            );
        }
    }

    fn has(argv: &[String], a: &str, b: &str) -> bool {
        argv.windows(2).any(|pair| pair == [a, b])
    }

    #[test]
    fn grok_access_personal_sessions() {
        let settings = r#"{"permissions":{"allow":["Bash(git *)"],"deny":["Read(.env)","Bash(rm -rf:*)"],"ask":["Bash(git push *)"]},"hooks":{"Stop":[]}}"#;
        for (mode, target) in [
            ("default", "default"),
            ("acceptEdits", "acceptEdits"),
            ("plan", "dontAsk"),
            ("auto", "auto"),
            (BYPASS, BYPASS),
        ] {
            let opts = [
                "--strict-mcp-config",
                "--settings",
                settings,
                "--disallowedTools",
                "Skill(deploy)",
                "NotebookEdit",
                "Agent(Explore)",
                "mcp__mail__send",
                "--allowedTools",
                "mcp__parley_team__spawn",
                "Bash(npm run:*)",
                "Bash(make)",
                "--add-dir",
                "/other/lib",
                "--permission-mode",
                mode,
            ];
            let argv = flags("claude", &opts, "grok");
            assert!(has(&argv, "--permission-mode", target), "{argv:?}");
            for rule in [
                "Read(**/.env)",
                "Read(**/.env/**)",
                "Bash(rm -rf:*)",
                "Bash(git push *)",
                "Bash(git push)",
                "Edit(**/*.ipynb)",
                "Agent",
                "mcp__mail__send",
                "mcp__*",
            ] {
                assert!(has(&argv, "--deny", rule), "{rule}: {argv:?}");
            }
            assert!(!argv.iter().any(|a| a.contains("Skill") || a == "--add-dir"));
            // Only reading goes without MCP, whatever else the manager denies.
            let reading = mode == "plan";
            assert_eq!(has(&argv, "--deny", "MCPTool(*)"), reading);
            assert_eq!(
                has(&argv, "--disallowed-tools", "search_tool,use_tool"),
                reading
            );
            // The other modes decide on their own.
            let edits = mode == "acceptEdits";
            for rule in ["Edit(./**)", "Edit(/other/lib/**)"] {
                assert_eq!(has(&argv, "--allow", rule), edits, "{mode} {rule}");
            }
            for rule in ["Bash(npm run *)", "Bash(git *)"] {
                assert_eq!(has(&argv, "--allow", rule), mode != "plan", "{mode} {rule}");
            }
            assert!(!argv.iter().any(|a| a == "Bash(make)"));
        }
        // The usual folder next to the project. Grok folds no ".." in such a rule.
        let argv = flags(
            "claude",
            &["--add-dir=../", "--permission-mode=acceptEdits"],
            "grok",
        );
        let parent = std::path::absolute(".").unwrap().canonicalize().unwrap();
        let rule = format!("Edit({}/**)", parent.parent().unwrap().display());
        assert!(has(&argv, "--allow", &rule), "{argv:?}");
        assert!(!argv.iter().any(|a| a.contains("..")));
        let argv = flags("claude", &["--tools", "Read,Edit,Write"], "grok");
        assert!(has(&argv, "--deny", "Bash") && has(&argv, "--deny", "Agent"));
        assert!(has(&argv, "--disallowed-tools", "grep,list_dir,glob"));
        let argv = flags(
            "pi",
            &[
                "--perm=build",
                "-xt",
                "bash,mcp__x__*,other",
                "--tools=+read,-mcp__y__*",
            ],
            "grok",
        );
        assert!(has(&argv, "--deny", "Bash") && has(&argv, "--deny", "mcp__x__*"));
        assert!(has(&argv, "--deny", "mcp__y__*"));
        assert!(!has(&argv, "--deny", "mcp__*") && !argv.contains(&"other".into()));
        let codex = [
            "-sworkspace-write",
            "--profile=mine",
            "--disable=other",
            "--add-dir=/x",
            "-c",
            "sandbox_workspace_write.network_access=true",
        ];
        assert!(has(
            &flags("codex", &codex, "grok"),
            "--sandbox",
            "workspace"
        ));
        for (host, opts, name) in [
            ("claude", vec!["--restricted"], "--restricted"),
            (
                "claude",
                vec!["--settings", r#"{"sandbox":{"enabled":true}}"#],
                "sandbox (--settings)",
            ),
            (
                "codex",
                vec!["-sworkspace-write", "-c", "permissions.x.y=1"],
                "permissions.x.y",
            ),
            (
                "claude",
                vec!["--disallowedTools", "Read(../x/**)"],
                "Read(../x/**)",
            ),
            ("pi", vec!["-xt", "*mail*"], "*mail*"),
            ("pi", vec!["--tools=+read,-*mail*"], "*mail*"),
            ("grok", vec!["--sandbox=strict"], "--sandbox strict"),
            ("grok", vec!["--deny=Bash(git *)"], "Bash(git *)"),
        ] {
            let backend = if host == "grok" { "claude" } else { "grok" };
            let opts: Vec<_> = opts.iter().map(|s| s.to_string()).collect();
            let mut a = Access::parse(host, &opts);
            a.live = Some("auto".into());
            let e = a
                .apply(backend, true, &mut Command::new(backend))
                .unwrap_err();
            assert!(e.to_string().contains(&format!("zarządcy: {name}.")), "{e}");
        }
    }

    #[test]
    fn grok_access_rules_of_claude() {
        let home = std::env::var("HOME").unwrap();
        for (rule, expected) in [
            (
                "Read(/secret)",
                "Read(/secret) Read(/secret/**) Read(./secret) Read(./secret/**)",
            ),
            ("Read(//opt/x/)", "Read(/opt/x) Read(/opt/x/**)"),
            ("Edit(src/*.rs)", "Edit(**/src/*.rs) Edit(**/src/*.rs/**)"),
            ("Read(secrets/**)", "Read(**/secrets/**)"),
            ("Edit(./a/b/)", "Edit(**/a/b) Edit(**/a/b/**)"),
            (
                "Write(~/.ssh/**)",
                &format!("Write(~/.ssh/**) Write({home}/.ssh/**)"),
            ),
            ("Edit(*)", "Edit"),
            ("Edit(:*)", "Edit"),
            ("Read(a/./)", "-"),
            ("Bash(rm -r:*)", "Bash(rm -r:*)"),
            ("Bash(git push *)", "Bash(git push) Bash(git push *)"),
            ("WebFetch(domain:x.com)", "WebFetch(domain:x.com)"),
            ("mcp__a__b(x:1)", "mcp__a__b"),
            ("TodoWrite", ""),
            // Grok would read these differently, so its agent does not start.
            ("Bash(a,b:*)", "-"),
            ("Bash(rm *x:*)", "-"),
            ("Bash(echo ')')", "-"),
            ("Bash(echo \\)", "-"),
            ("Bash(echo", "-"),
            ("*)", "-"),
            ("Read(~/)", "-"),
            ("Read(~)", "-"),
            ("Read(/)", "-"),
            ("Read(//)", "-"),
            ("Read(./)", "-"),
            ("Edit(../x/**)", "-"),
            ("Edit(a/../b)", "-"),
            ("WebFetch(domain:*.x.com)", "-"),
            ("mcp__plugin_a_b__c", "-"),
            ("Unknown(x)", "-"),
        ] {
            let rules = grok_rules(rule).map_or("-".into(), |rules| rules.join(" "));
            assert_eq!(rules, expected, "{rule}");
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(&root, root.join("link")).unwrap();
        let rule = |path: &str| grok_rules(&format!("Read(/{}/{path})", root.display()));
        assert!(rule("link/x/**").is_none() && rule("*/link").is_some());
        for (rule, expected) in [
            ("Bash", "Bash"),
            ("Bash(git *)", "Bash(git *)"),
            ("Bash(npm test)", ""),
            ("Bash(a,b:*)", ""),
            ("Bash(:*)", ""),
            ("Write(src/**)", "Edit(./src/**)"),
            ("Edit(/src/**)", "Edit(./src/**)"),
            ("Edit(//x/**)", "Edit(/x/**)"),
            ("Edit(../x/**)", ""),
            ("Edit(a.txt)", ""),
            ("WebFetch(domain:x.com)", ""),
            ("mcp__a__b", "mcp__a__b"),
            ("Skill(x)", ""),
        ] {
            assert_eq!(grok_allowed(rule).unwrap_or_default(), expected, "{rule}");
        }
        for (opts, edits) in [
            (vec!["--disallowedTools=Edit"], false),
            (vec!["--tools=Read,Bash"], false),
            (vec![], true),
        ] {
            let opts = [&opts[..], &["--permission-mode=acceptEdits"]].concat();
            let argv = flags("claude", &opts, "grok");
            assert_eq!(argv.contains(&"Edit(./**)".into()), edits, "{opts:?}");
        }
        for (rules, both) in [("Edit(a/**)", false), ("Edit(a/**) Write(a/**)", true)] {
            let argv = flags("claude", &["--allowedTools", rules], "grok");
            assert_eq!(argv.contains(&"Edit(./a/**)".into()), both, "{rules}");
        }
        for rule in ["--deny=Edit", "--deny=Read(a),Write"] {
            let denied = grok_args(&[rule]).denied();
            assert!(denied.edit && denied.write, "{rule}");
        }
        assert!(!grok_args(&["--deny=Read(a),Bash"]).grok_shell());
        let argv = flags("grok", &["--permission-mode=acceptEdits"], "grok");
        assert!(has(&argv, "--allow", "Edit(./**)"));
        let argv = flags(
            "grok",
            &["--deny=Skill(x) MCPTool(a__*)", "--deny=Agent(y)"],
            "grok",
        );
        assert!(
            !argv
                .iter()
                .any(|a| a.contains("Skill") || a.contains("(y)"))
        );
        assert!(argv.contains(&"MCPTool(a__*)".into()) && argv.contains(&"Agent".into()));
        // Names that help does not list.
        let a = grok_args(&[
            "--exclude-tools=run_terminal_cmd",
            "--plan",
            "--always-approve",
        ]);
        assert!(a.denied().shell && !a.grok_shell() && a.level() == Level::Read);
        assert_eq!(
            grok_args(&["--mode", "plan", "--yolo"]).level(),
            Level::Read
        );
        assert_eq!(
            grok_args(&["--yolo", "--debug-file", "--plan"]).level(),
            Level::Full
        );
        assert!(grok_args(&["--mode=ask"]).passable().is_err());
        assert_eq!(
            grok_args(&["--dangerously-skip-permissions"]).level(),
            Level::Full
        );
        // Folders belong to a new session, and their change needs another one.
        let a = grok_args(&["--add-dir=/b", "--add-dir=/a", "--permission-mode=auto"]);
        assert_eq!(a.grok_binding(true), "inherit\n/a\n/b");
        assert_eq!(a.grok_binding(false), "read-only");
        assert!(!flags("grok", &["--add-dir=/a"], "grok").contains(&"--add-dir".into()));
    }

    fn flags(host: &str, options: &[&str], backend: &str) -> Vec<String> {
        let options: Vec<_> = options.iter().map(|s| s.to_string()).collect();
        let access = Access::parse(host, &options);
        let mut cmd = Command::new(backend);
        access.apply(backend, true, &mut cmd).unwrap();
        cmd.get_args().map(|a| a.to_str().unwrap().into()).collect()
    }

    fn clean_agy_env() -> AgyEnv {
        AgyEnv {
            home: None,
            tmpdir: None,
            user_settings: None,
            allow_slash_tmp: true,
            allow_tmpdir: true,
            own_profile: Some(false),
        }
    }

    /// Expected AGY `--settings` for temp-dir writes with no custom TMPDIR or user settings.
    fn agy_temp_settings(mode_flag: &str) -> String {
        let allow = agy_temp_write_rules(&clean_agy_env());
        format!(
            "--settings {} {mode_flag}",
            json!({"permissions":{"allow":allow}})
        )
    }

    /// Flags for an agent of another CLI, independent of the installed Pi,
    /// user `~/.gemini/antigravity-cli/settings.json`, or ambient `TMPDIR`.
    fn other(access: &Access, backend: &str, pi_modes: bool) -> String {
        other_with(access, backend, pi_modes, true, &clean_agy_env())
    }

    fn other_with(
        access: &Access,
        backend: &str,
        pi_modes: bool,
        write: bool,
        agy_env: &AgyEnv,
    ) -> String {
        let mut cmd = Command::new(backend);
        let write = write && !access.read_only();
        if access.host == backend {
            access.limit(backend, write, &mut cmd).unwrap();
        } else {
            access
                .limit_other_with(backend, write, agy_env, &mut cmd)
                .unwrap();
        }
        if write {
            access.translate(backend, pi_modes, &mut cmd);
        }
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        args.join(" ")
    }

    /// Expected AGY `--settings` for Codex `Edits` (temp-dir writes + sandboxed commands).
    fn agy_codex_edits_settings() -> String {
        let allow = agy_temp_write_rules(&clean_agy_env());
        format!(
            "--settings {} --mode accept-edits --sandbox",
            json!({"permissions":{"allow":allow},"toolPermission":"proceed-in-sandbox"})
        )
    }

    const CODEX_AUTO: &str = r#"--sandbox=workspace-write -c approval_policy="on-request" -c approvals_reviewer="auto_review""#;
    const CODEX_USER: &str =
        r#"--sandbox=workspace-write -c approval_policy="on-request" -c approvals_reviewer="user""#;
    const CODEX_ASK: &str =
        r#"--sandbox=read-only -c approval_policy="on-request" -c approvals_reviewer="user""#;

    #[test]
    fn every_level_has_flags_in_every_cli() {
        let ordinary = r#"--settings {"agentMode":"","permissions":{"ask":["write_file(*)"]}}"#;
        let agy_edits_tmp = agy_codex_edits_settings();
        let agy_auto_tmp = agy_temp_settings("--mode auto");
        for (host, options, level, claude, codex, agy, pi, plain_pi) in [
            (
                "claude",
                &["--permission-mode", "manual"][..],
                Level::Ask,
                "--permission-mode manual",
                CODEX_ASK,
                ordinary,
                "--perm default",
                "--tools read,grep,find,ls",
            ),
            (
                "claude",
                &["--permission-mode", "acceptEdits"],
                Level::Edits,
                "--permission-mode acceptEdits",
                CODEX_USER,
                "--mode accept-edits",
                "--perm default",
                "--tools read,grep,find,ls,edit,write",
            ),
            (
                "codex",
                &["-s", "workspace-write"],
                Level::Edits,
                "--permission-mode acceptEdits",
                CODEX_USER,
                agy_edits_tmp.as_str(),
                "--perm default",
                "--tools read,grep,find,ls,edit,write",
            ),
            (
                "codex",
                &["--approve-for-me"],
                Level::Auto,
                "--permission-mode auto",
                CODEX_AUTO,
                agy_auto_tmp.as_str(),
                "--perm build",
                "--tools read,grep,find,ls,edit,write",
            ),
            (
                "claude",
                &["--dangerously-skip-permissions"],
                Level::Full,
                "--dangerously-skip-permissions",
                "--dangerously-bypass-approvals-and-sandbox",
                "--dangerously-skip-permissions",
                "--perm yolo",
                "",
            ),
        ] {
            let access = parse(host, options);
            assert_eq!(access.level(), level, "{host} {options:?}");
            assert_eq!(other(&access, "claude", true), claude);
            assert_eq!(other(&access, "codex", true), codex);
            assert_eq!(other(&access, "agy", true), agy);
            assert_eq!(other(&access, "pi", true), pi);
            assert_eq!(other(&access, "pi", false), plain_pi);
        }
    }

    #[test]
    fn denials_of_whole_tools_reach_other_clis() {
        let access = parse(
            "claude",
            &[
                "--permission-mode=auto",
                "--disallowedTools",
                "Bash,WebSearch,WebFetch,Edit,Write",
                "Read(.env)",
            ],
        );
        assert!(access.codex_reads());
        assert_eq!(
            other(&access, "agy", true),
            r#"--settings {"permissions":{"deny":["command(*)","write_file(*)","edit_file(*)","read_url(*)"]}} --mode auto"#
        );
        assert_eq!(
            other(&access, "pi", true),
            "--exclude-tools bash,edit,write,web_search,mcp__parley_team__* --perm build"
        );
        assert_eq!(access.own_cli_only(), ["Read(.env)"]);
        assert!(access.agy_unenforced_web_search());
        let access = parse("codex", &["--approve-for-me", "--disable", "shell_tool"]);
        assert_eq!(
            other(&access, "claude", true),
            "--disallowedTools Bash --permission-mode auto"
        );
        // Denying Edit alone blocks write_file(*) on AGY and warns in own_cli_only.
        let edit_only = parse(
            "claude",
            &["--permission-mode=auto", "--disallowedTools", "Edit"],
        );
        let agy_edit_only = other(&edit_only, "agy", true);
        assert!(
            agy_edit_only.contains(r#""write_file(*)""#)
                && agy_edit_only.contains(r#""edit_file(*)""#),
            "{agy_edit_only}"
        );
        assert_eq!(edit_only.own_cli_only(), ["Edit"]);
        // Tools left out of an explicit list are taken away as well.
        let access = parse(
            "claude",
            &["--permission-mode=auto", "--tools", "Read,Edit"],
        );
        assert_eq!(
            other(&access, "pi", true),
            "--exclude-tools bash,write,web_search,mcp__parley_team__* --perm build"
        );
        assert!(access.own_cli_only().is_empty());
        assert!(access.agy_unenforced_web_search());
        assert_eq!(
            parse("pi", &["-xt", "bash"]).own_cli_only(),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn each_tool_can_be_taken_away_in_a_different_way() {
        let auto = "--permission-mode=auto";
        // One web tool is denied, the other is left out of the list.
        let access = parse(
            "claude",
            &[
                auto,
                "--tools",
                "Read,WebSearch",
                "--disallowedTools",
                "WebSearch",
            ],
        );
        assert!(other(&access, "codex", true).contains(r#"web_search="disabled""#));
        assert!(other(&access, "agy", true).contains("read_url(*)"));
        assert!(other(&access, "pi", true).contains("web_search"));
        // The search alone: Codex and Pi enforce it; only AGY cannot, so agy_unenforced_web_search warns, not own_cli_only.
        let access = parse("claude", &[auto, "--disallowedTools", "WebSearch"]);
        assert!(other(&access, "codex", true).contains(r#"web_search="disabled""#));
        assert!(!other(&access, "agy", true).contains("read_url"));
        assert!(access.own_cli_only().is_empty());
        assert!(access.agy_unenforced_web_search());
        assert!(parse("codex", &["-c", r#"web_search="disabled""#]).agy_unenforced_web_search());
        assert!(parse("pi", &["-xt", "web_search"]).agy_unenforced_web_search());
        let access = parse("claude", &[auto, "--disallowedTools", "WebFetch"]);
        assert!(!other(&access, "codex", true).contains("web_search"));
        assert_eq!(access.own_cli_only(), ["WebFetch"]);
        assert!(!access.agy_unenforced_web_search());
    }

    #[test]
    fn codex_reports_its_rights_with_each_call() {
        let meta = |sandbox: &str, review: bool| json!({"x-codex-turn-metadata":{"sandbox_mode":sandbox,"auto_review_enabled":review}});
        let mut access = parse("codex", &["-s", "read-only"]);
        for (sandbox, review, level) in [
            ("workspace-write", true, Level::Auto),
            ("workspace-write", false, Level::Edits),
            ("read-only", true, Level::Read),
            ("danger-full-access", false, Level::Full),
            // An unknown value never keeps the bypass.
            ("future", false, Level::Ask),
            ("danger-full-access", false, Level::Full),
        ] {
            access.observe_call(&meta(sandbox, review));
            assert_eq!(access.level(), level, "{sandbox}");
            assert_eq!(access.warning().is_some(), sandbox == "future");
        }
        for missing in [json!({}), json!({"x-codex-turn-metadata":{}})] {
            access.observe_call(&meta("danger-full-access", false));
            access.observe_call(&missing);
            assert_eq!(access.level(), Level::Ask);
            assert!(access.warning().unwrap().contains("Tell the user"));
            let mut cmd = Command::new("codex");
            access.apply("codex", true, &mut cmd).unwrap();
            assert!(
                !cmd.get_args()
                    .any(|a| a.to_str().unwrap().contains("bypass"))
            );
        }
        access.observe_call(&meta("read-only", false));
        access.observe_call(&meta("future", false));
        assert!(access.read_only());
        // Without any report the launch options decide.
        let mut yolo = parse("codex", &["--yolo"]);
        yolo.observe_call(&json!({}));
        assert!(yolo.level() == Level::Full && yolo.warning().is_none());
        access.live = Some("plan".into());
        assert!(access.read_only());
        let mut access = parse("codex", &["-a", "untrusted"]);
        access.observe_call(&meta("workspace-write", true));
        assert_eq!(access.level(), Level::Ask);
        // Another host cannot raise its rights with the same field.
        let mut access = parse("claude", &["--permission-mode", "plan"]);
        access.observe_call(&meta("danger-full-access", false));
        assert!(access.read_only());
        assert_eq!(parse("codex", &[]).level(), Level::Ask);
    }

    #[test]
    fn pi_modes_and_its_tools_decide_the_level() {
        let level = |options: &[&str], live: Option<&str>| {
            let mut access = parse("pi", options);
            access.live = live.map(str::to_owned);
            access.level()
        };
        assert_eq!(level(&[], None), Level::Ask);
        assert_eq!(level(&["--perm", "build"], None), Level::Auto);
        assert_eq!(level(&["--perm", "build"], Some("plan")), Level::Read);
        assert_eq!(level(&[], Some("yolo")), Level::Full);
        assert_eq!(level(&[], Some("my-mode")), Level::Ask);
        assert_eq!(level(&[], Some(NO_MODES)), Level::Full);
        assert_eq!(
            level(&["--tools", "read,grep"], Some(NO_MODES)),
            Level::Read
        );
        assert_eq!(level(&["-t", "read,bash"], Some(NO_MODES)), Level::Full);
        for (options, expected) in [
            (&["--no-tools"][..], Level::Read),
            (&["-nt"], Level::Read),
            (&["--no-builtin-tools"], Level::Read),
            (&["-nbt"], Level::Read),
            (&["-nbt", "--tools", "+edit"], Level::Edits),
            (&["--tools", "read,edit"], Level::Edits),
            (&["--tools", "read,b*"], Level::Full),
            (&["--tools", "+codemode"], Level::Full),
            (&["--tools=-bash"], Level::Edits),
            (&["--tools", "-bash,-edit,-write"], Level::Read),
            (&["--tools", "mcp__docs__*"], Level::Read),
            (&["-xt", "bash"], Level::Edits),
            (&["-xt", "bash,edit,wr*"], Level::Read),
            (&["-xt", "*"], Level::Read),
        ] {
            assert_eq!(level(options, Some(NO_MODES)), expected, "{options:?}");
            // The modes of the extension do not give the tools back.
            assert_eq!(level(options, Some("yolo")), expected, "{options:?}");
            assert_eq!(level(options, Some("default")), expected.min(Level::Ask));
        }
        let mut access = parse("pi", &["--tools", "read,edit"]);
        access.live = Some(NO_MODES.into());
        assert!(access.codex_reads());
        assert_eq!(
            other(&access, "claude", true),
            "--disallowedTools Bash Write WebSearch WebFetch --permission-mode acceptEdits"
        );
        assert!(!pi_mode("") && !pi_mode("--yolo") && !pi_mode("a b"));
    }

    #[test]
    fn only_permission_options_of_the_same_cli_cross_the_boundary() {
        let args = [
            "--permission-mode=auto",
            "--add-dir",
            "/one",
            "/two with spaces",
            "--add-dir=/three",
            "--agent",
            "reviewer",
            "--append-system-prompt",
            "PRIVATE",
            "--",
            "--dangerously-skip-permissions",
        ];
        assert_eq!(
            flags("claude", &args, "claude"),
            [
                "--permission-mode",
                "auto",
                "--add-dir",
                "/one",
                "--add-dir",
                "/two with spaces",
                "--add-dir",
                "/three"
            ]
        );
        for backend in ["codex", "agy"] {
            let flags = flags("claude", &args, backend).join(" ");
            for dir in [
                "--add-dir /one",
                "--add-dir /two with spaces",
                "--add-dir /three",
            ] {
                assert!(flags.contains(dir), "{backend} missing {dir}: {flags}");
            }
            for own in ["--agent", "PRIVATE", "dangerously"] {
                assert!(!flags.contains(own), "{backend} {flags}");
            }
        }
        let args = [
            "-aon-request",
            "--sandbox=workspace-write",
            "-p",
            "work",
            "-c",
            "approvals_reviewer=\"user\"",
            "--add-dir=/one",
            "--add-dir",
            "/two",
            "-c",
            "model_reasoning_effort=high",
            "--",
            "--dangerously-bypass-approvals-and-sandbox",
        ];
        assert_eq!(
            flags("codex", &args, "codex"),
            [
                "--profile=work",
                "--sandbox=workspace-write",
                "-c",
                r#"approval_policy="on-request""#,
                "-c",
                "approvals_reviewer=\"user\"",
                "--add-dir",
                "/one",
                "--add-dir",
                "/two"
            ]
        );
        assert_eq!(
            flags("codex", &args, "claude"),
            [
                "--permission-mode",
                "acceptEdits",
                "--add-dir",
                "/one",
                "--add-dir",
                "/two"
            ]
        );
        assert_eq!(flags("pi", &["-na"], "pi"), ["--no-approve"]);
        assert_eq!(flags("pi", &["-a"], "pi"), ["--approve"]);
        for backend in ["claude", "codex", "pi"] {
            assert!(flags(backend, &[], backend).is_empty());
        }
    }

    fn parse(host: &str, options: &[&str]) -> Access {
        let options: Vec<_> = options.iter().map(|s| s.to_string()).collect();
        Access::parse(host, &options)
    }

    #[test]
    fn claude_limits_and_tools_reach_agents_without_parley_entries() {
        let inline = r#"{"permissions":{"deny":["Read(./a, b)"],"ask":["Bash(git push:*)"],"allow":["Edit"]}}"#;
        let args = [
            "--disallowedTools",
            "Bash(rm:*, x),WebFetch mcp__parley_team__stop",
            "Write",
            "--allowed-tools=Bash(git log:*)",
            "mcp__parley_team__spawn",
            "--tools",
            "Read,Bash",
            "--mcp-config",
            r#"{"mcpServers":{"docs":{"command":"docs"},"parley_team":{"command":"x"}}}"#,
            "servers.json",
            "--strict-mcp-config",
            "--plugin-dir",
            "/plugin",
            "--settings",
            inline,
            "--model",
            "--resume",
            "--agent",
            "reviewer",
            "prompt",
        ];
        assert_eq!(
            flags("claude", &args, "claude"),
            [
                "--disallowedTools",
                "Bash(rm:*, x)",
                "WebFetch",
                "Write",
                "Read(./a, b)",
                "Bash(git push:*)",
                "Grep",
                "Glob",
                "mcp__parley_team",
                "--tools",
                "Read",
                "Bash",
                "--mcp-config",
                r#"{"mcpServers":{"docs":{"command":"docs"}}}"#,
                "--mcp-config",
                "servers.json",
                "--strict-mcp-config",
                "--plugin-dir",
                "/plugin",
                "--settings",
                inline,
                "--allowedTools",
                "Bash(git log:*)",
                "Edit",
            ]
        );
        for backend in ["codex", "agy"] {
            let flags = flags("claude", &args, backend).join(" ");
            for own in ["Bash(", "docs", "/plugin", "servers.json"] {
                assert!(!flags.contains(own), "{backend} {flags}");
            }
        }
        // A native plan keeps the manager's own tool rules and directories.
        assert_eq!(
            flags(
                "claude",
                &[
                    "--permission-mode=plan",
                    "--disallowedTools=Read(.env)",
                    "--allowedTools=Bash",
                    "--add-dir=/one",
                ],
                "claude"
            ),
            [
                "--disallowedTools",
                "Read(.env)",
                "--add-dir",
                "/one",
                "--allowedTools",
                "Bash"
            ]
        );
        assert_eq!(
            flags("claude", &["--tools", "default"], "claude"),
            ["--tools", "default"]
        );
        assert!(flags("claude", &["--tools", ""], "claude").ends_with(&[
            "Glob".into(),
            "--tools".into(),
            "".into()
        ]));
    }

    #[test]
    fn settings_files_are_read_without_consuming_pipes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        std::fs::write(
            &file,
            r#"{"permissions":{"deny":["Read(.env)"],"defaultMode":"plan"},"hooks":{},"env":{"KEY":"SECRET"}}"#,
        )
        .unwrap();
        let access = parse("claude", &["--settings", file.to_str().unwrap()]);
        assert!(access.read_only());
        assert_eq!(access.options.deny, ["Read(.env)"]);
        assert!(access.unsupported.is_empty());
        assert!(
            !serde_json::to_string(&access.options)
                .unwrap()
                .contains("SECRET")
        );
        for bad in ["/dev/null", "missing.json", "[]", "{"] {
            let access = parse("claude", &["--settings", bad]);
            assert_eq!(access.unsupported, ["--settings"], "{bad}");
            assert!(access.options == Options::default());
        }
        let args = [
            "--settings=a",
            "--model",
            "--settings",
            "--settings",
            "last",
        ];
        let args = args.map(String::from);
        assert_eq!(settings_value(&args), Some((4, 0)));
        assert_eq!(settings_value(&args[..3]), Some((0, 11)));
        assert_eq!(settings_value(&args[1..3]), None);
    }

    #[test]
    fn codex_policy_and_configuration_reach_agents() {
        assert_eq!(
            flags(
                "codex",
                &[
                    "-a",
                    "untrusted",
                    "-csandbox_workspace_write.network_access=true",
                    "--config=mcp_servers.docs.command=\"docs\"",
                    "-c",
                    "mcp_servers.parley_team.command=\"x\"",
                    "-c",
                    "model=\"x\"",
                    "-c",
                    "developer_instructions=\"PRIVATE\"",
                    "--enable",
                    "one",
                    "--disable",
                    "two",
                    "--search",
                    "-m",
                    "x",
                ],
                "codex"
            ),
            [
                "--disable",
                "two",
                "-c",
                r#"approval_policy="untrusted""#,
                "-c",
                "sandbox_workspace_write.network_access=true",
                "-c",
                "mcp_servers.docs.command=\"docs\"",
                "--enable",
                "one",
                "-c",
                "web_search=\"live\"",
            ]
        );
        assert_eq!(
            flags("codex", &["--yolo"], "codex"),
            ["--dangerously-bypass-approvals-and-sandbox"]
        );
        assert_eq!(
            flags("codex", &["-c", "approval_policy=on-failure"], "codex"),
            ["-c", r#"approval_policy="on-failure""#]
        );
        assert_eq!(
            flags("codex", &["--ask-for-approval=never"], "codex"),
            ["-c", r#"approval_policy="never""#]
        );
        assert_eq!(
            flags("pi", &["-t", "read, mcp__parley_team__*,bash", "-ne"], "pi"),
            ["--tools", "read,bash", "-ne"]
        );
        assert_eq!(
            flags(
                "pi",
                &["-xt", "bash, edit", "--exclude-tools", "write"],
                "pi"
            ),
            ["--exclude-tools", "bash,edit,write,mcp__parley_team__*"]
        );
        for (host, option, value) in [
            ("claude", "--max-budget-usd", "1"),
            ("claude", "--permission-mode", "PRIVATE"),
        ] {
            assert_eq!(parse(host, &[option, value]).unsupported, [option]);
        }
        assert_eq!(
            parse("codex", &["--ignore-user-config"]).unsupported,
            ["--ignore-user-config"]
        );
    }

    #[test]
    fn missing_options_stop_the_team_and_values_stay_out_of_the_host() {
        let mut access = parse("claude", &["--allowedTools", "Bash(echo $SECRET)"]);
        let mut cmd = Command::new("claude");
        access.attach(&mut cmd).unwrap();
        let envs: Vec<_> = cmd.get_envs().collect();
        assert_eq!(envs.len(), 1);
        let raw = envs[0].1.unwrap().to_str().unwrap();
        assert!(!raw.contains("SECRET"));
        let restored: Access = serde_json::from_str(raw).unwrap();
        assert!(restored.has_options);
        let sent = access.server_options().unwrap().unwrap();
        assert!(!sent.contains('$'));
        assert!(serde_json::from_str::<Options>(&sent).unwrap() == access.options);
        assert!(
            Access::restore("claude", Some(raw), Some(&sent))
                .check()
                .is_ok()
        );
        // Never replace unknown rights with a silent limit.
        for (key, options) in [(raw, None), (raw, Some("{")), ("{", Some(sent.as_str()))] {
            let lost = Access::restore("claude", Some(key), options);
            let error = lost.check().unwrap_err().to_string();
            assert!(error.contains("parley resume"), "{error}");
            assert!(!error.contains("SECRET"));
        }
        // Windows of older versions send fewer fields.
        let old = r#"{"host":"claude","mode":"auto","has_options":true}"#;
        let access = Access::restore("claude", Some(old), Some(r#"{"args":["--add-dir","/a"]}"#));
        assert!(access.check().is_ok());
        assert_eq!(access.level(), Level::Auto);
        assert!(Access::restore("claude", None, None).check().is_ok());
    }

    #[test]
    fn resume_accepts_only_permission_options() {
        let check = |host: &str, args: &[&str]| {
            let args: Vec<_> = args.iter().map(|s| s.to_string()).collect();
            resumable(host, &args)
        };
        assert!(check(
            "claude",
            &["--permission-mode", "plan", "--add-dir", "/a", "/b"]
        ));
        assert!(check(
            "codex",
            &["-s", "read-only", "-c", "approval_policy=never"]
        ));
        assert!(check("pi", &["-na", "-t", "read", "--perm", "build"]));
        for host in ["claude", "codex", "pi"] {
            assert!(check(host, &[]));
            for args in [&["prompt"][..], &["--model", "x"], &["--"]] {
                assert!(!check(host, args), "{host} {args:?}");
            }
        }
        assert!(!check("codex", &["-c", "model=x"]));
        assert!(!check("claude", &["--agent", "--add-dir"]));
    }

    #[test]
    fn plan_and_read_only_take_precedence_and_no_prompt_can_trigger_bypass() {
        for (host, flag, mode, bypass) in [
            (
                "claude",
                "--permission-mode",
                "plan",
                "--dangerously-skip-permissions",
            ),
            (
                "codex",
                "-s",
                "read-only",
                "--dangerously-bypass-approvals-and-sandbox",
            ),
        ] {
            let plan = flags(host, &[flag, mode, "--add-dir", "/one", bypass], host);
            if host == "claude" {
                assert_eq!(plan, ["--add-dir", "/one"]);
            } else {
                assert!(plan.is_empty());
            }
            assert!(flags(host, &["--model", bypass], host).is_empty());
            assert!(flags(host, &["--", bypass], host).is_empty());
            assert_eq!(flags(host, &[bypass], host), [bypass]);
        }
        assert!(
            flags(
                "claude",
                &["--allow-dangerously-skip-permissions"],
                "claude"
            )
            .is_empty()
        );
        assert!(claude_mode("bypassPermissions").is_none());
        assert!(flags("codex", &["-sread-only", "--add-dir=/one"], "codex").is_empty());
        assert!(
            flags(
                "codex",
                &["-c", "sandbox_mode='read-only'", "--add-dir=/one"],
                "codex"
            )
            .is_empty()
        );
    }

    #[test]
    fn agy_auto_sandbox_matches_auto_level_only() {
        let parse = |host: &str, opts: &[&str]| {
            let opts: Vec<_> = opts.iter().map(|s| s.to_string()).collect();
            Access::parse(host, &opts)
        };
        assert!(parse("claude", &["--permission-mode", "auto"]).agy_auto_sandbox(true));
        assert!(!parse("claude", &["--permission-mode", "auto"]).agy_auto_sandbox(false));
        assert!(
            !parse(
                "claude",
                &["--permission-mode", "auto", "--disallowedTools", "Bash"]
            )
            .agy_auto_sandbox(true)
        );
        for opts in [
            &["--permission-mode", "plan"][..],
            &[][..],
            &["--permission-mode", "acceptEdits"][..],
            &["--dangerously-skip-permissions"][..],
        ] {
            assert!(
                !parse("claude", opts).agy_auto_sandbox(true),
                "claude {opts:?}"
            );
        }
        assert!(
            parse(
                "codex",
                &[
                    "-s",
                    "workspace-write",
                    "-c",
                    "approvals_reviewer=auto_review"
                ]
            )
            .agy_auto_sandbox(true)
        );
        // Codex with approval_policy=never without full access cannot leave its sandbox:
        // mode stays Auto (--mode auto unchanged), but AGY gets no BypassSandbox hint.
        for opts in [
            &[
                "--sandbox",
                "workspace-write",
                "-a",
                "never",
                "-c",
                "approvals_reviewer=auto_review",
            ][..],
            &[
                "-sworkspace-write",
                "-anever",
                "-c",
                "approvals_reviewer=auto_review",
            ][..],
            &[
                "--sandbox=workspace-write",
                "--ask-for-approval",
                "never",
                "-c",
                "approvals_reviewer=auto_review",
            ][..],
            &[
                "--sandbox=workspace-write",
                "--ask-for-approval=never",
                "-c",
                "approvals_reviewer=auto_review",
            ][..],
            &[
                "--sandbox",
                "workspace-write",
                "-c",
                "approval_policy=never",
                "-c",
                "approvals_reviewer=auto_review",
            ][..],
            &[
                "--sandbox",
                "workspace-write",
                "--config",
                "approval_policy=\"never\"",
                "-c",
                "approvals_reviewer=auto_review",
            ][..],
        ] {
            let access = parse("codex", opts);
            assert_eq!(access.level(), Level::Auto, "{opts:?}");
            assert_eq!(
                other(&access, "agy", true),
                agy_temp_settings("--mode auto"),
                "{opts:?}"
            );
            assert!(!access.agy_auto_sandbox(true), "{opts:?}");
        }
        // Later launch option overrides an earlier -a never.
        assert!(
            parse(
                "codex",
                &[
                    "-s",
                    "workspace-write",
                    "-a",
                    "never",
                    "-c",
                    "approval_policy=on-request",
                    "-c",
                    "approvals_reviewer=auto_review",
                ]
            )
            .agy_auto_sandbox(true)
        );
        // Newer turn metadata overrides launch approval_policy in both directions.
        let mut from_never = parse(
            "codex",
            &[
                "-s",
                "workspace-write",
                "-a",
                "never",
                "-c",
                "approvals_reviewer=auto_review",
            ],
        );
        assert!(!from_never.agy_auto_sandbox(true));
        // Metadata without approval_policy preserves the launch option.
        from_never.observe_call(&json!({"x-codex-turn-metadata":{
            "sandbox_mode":"workspace-write","auto_review_enabled":true}}));
        assert!(!from_never.agy_auto_sandbox(true));
        // Metadata switching approval_policy to on-request enables the guidance.
        from_never.observe_call(&json!({"x-codex-turn-metadata":{
            "sandbox_mode":"workspace-write","auto_review_enabled":true,"approval_policy":"on-request"}}));
        assert_eq!(from_never.level(), Level::Auto);
        assert!(from_never.agy_auto_sandbox(true));
        // Metadata switching approval_policy to never disables it again.
        from_never.observe_call(&json!({"x-codex-turn-metadata":{
            "sandbox_mode":"workspace-write","auto_review_enabled":true,"approval_policy":"never"}}));
        assert_eq!(from_never.level(), Level::Auto);
        assert!(!from_never.agy_auto_sandbox(true));
        // Full access remains Level::Full (never Auto) even with -a never.
        let full_never = parse("codex", &["-s", "danger-full-access", "-a", "never"]);
        assert_eq!(full_never.level(), Level::Full);
        assert!(!full_never.agy_auto_sandbox(true));
        assert!(parse("pi", &["--perm", "build"]).agy_auto_sandbox(true));
        assert!(!parse("pi", &["--perm", "yolo"]).agy_auto_sandbox(true));
    }

    #[test]
    fn agy_temp_writes_add_dir_and_user_rules_match_manager_rights() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_home = tmp.path().join("home");
        let custom_tmp = tmp.path().join("custom-tmp");
        let bad_tmp = tmp.path().join("bad(tmp)");
        let user_cfg = fake_home.join(".gemini/antigravity-cli/settings.json");
        std::fs::create_dir_all(user_cfg.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&custom_tmp).unwrap();
        std::fs::create_dir_all(&bad_tmp).unwrap();
        let original_cfg = json!({
            "permissions": {
                "allow": ["mcp(docs/*)"],
                "ask": ["command(git push)"],
                "deny": ["write_file(/tmp/secret)", "command(rm -rf)"]
            }
        })
        .to_string();
        std::fs::write(&user_cfg, &original_cfg).unwrap();

        let env = AgyEnv {
            home: Some(fake_home.clone()),
            tmpdir: Some(custom_tmp.clone().into_os_string()),
            user_settings: Some(user_cfg.clone()),
            allow_slash_tmp: true,
            allow_tmpdir: true,
            own_profile: Some(false),
        };

        // Auto mode (Claude, Codex, Pi): temp dirs allowed (including /tmp, canonical /private/tmp,
        // and validated TMPDIR), user deny/ask/allow preserved, no --dangerously-skip-permissions.
        for (host, opts) in [
            ("claude", &["--permission-mode", "auto"][..]),
            ("codex", &["--approve-for-me"][..]),
            ("pi", &["--perm", "build"][..]),
        ] {
            let access = parse(host, opts);
            let out = other_with(&access, "agy", true, true, &env);
            assert!(out.contains("--mode auto"), "{host}: {out}");
            assert!(
                !out.contains("--dangerously-skip-permissions"),
                "{host}: {out}"
            );
            assert!(out.contains("write_file(/tmp)"), "{host}: {out}");
            assert!(
                out.contains(&format!("write_file({})", custom_tmp.display())),
                "{host}: {out}"
            );
            assert!(out.contains("write_file(/tmp/secret)"), "{host}: {out}");
            assert!(out.contains("command(git push)"), "{host}: {out}");
            assert!(out.contains("mcp(docs/*)"), "{host}: {out}");
        }

        // Edits mode: Codex gets temp writes + proceed-in-sandbox + --sandbox (unless shell denied);
        // Pi Edits has bash disabled so gets command(*) deny and NO proceed-in-sandbox;
        // Claude acceptEdits gets neither temp writes nor proceed-in-sandbox.
        let codex_edits = other_with(
            &parse("codex", &["-s", "workspace-write"]),
            "agy",
            true,
            true,
            &env,
        );
        assert!(codex_edits.contains("write_file(/tmp)"), "{codex_edits}");
        assert!(
            codex_edits.contains("--mode accept-edits --sandbox"),
            "{codex_edits}"
        );
        assert!(
            codex_edits.contains(r#""toolPermission":"proceed-in-sandbox""#),
            "{codex_edits}"
        );

        let codex_edits_no_shell = other_with(
            &parse(
                "codex",
                &["-s", "workspace-write", "--disable", "shell_tool"],
            ),
            "agy",
            true,
            true,
            &env,
        );
        assert!(
            !codex_edits_no_shell.contains("proceed-in-sandbox"),
            "{codex_edits_no_shell}"
        );
        assert!(
            !codex_edits_no_shell.contains("--sandbox"),
            "{codex_edits_no_shell}"
        );
        assert!(
            codex_edits_no_shell.contains("command(*)"),
            "{codex_edits_no_shell}"
        );

        let mut pi_edits_access = parse("pi", &["--tools", "read,edit,write"]);
        pi_edits_access.live = Some(NO_MODES.into());
        let pi_edits = other_with(&pi_edits_access, "agy", true, true, &env);
        assert!(pi_edits.contains("write_file(/tmp)"), "{pi_edits}");
        assert!(pi_edits.contains("--mode accept-edits"), "{pi_edits}");
        assert!(!pi_edits.contains("proceed-in-sandbox"), "{pi_edits}");
        assert!(!pi_edits.contains("--sandbox"), "{pi_edits}");
        assert!(pi_edits.contains("command(*)"), "{pi_edits}");

        // Level::Ask blocks workspace writes via permissions.ask: ["write_file(*)"].
        let claude_ask = other_with(
            &parse("claude", &["--permission-mode", "manual"]),
            "agy",
            true,
            true,
            &env,
        );
        assert!(claude_ask.contains(r#""agentMode":"""#), "{claude_ask}");
        assert!(claude_ask.contains(r#""write_file(*)""#), "{claude_ask}");
        assert!(claude_ask.contains("command(git push)"), "{claude_ask}");
        assert!(!claude_ask.contains("write_file(/tmp)"), "{claude_ask}");

        // Pi with only `edit` (write denied) must NOT get temp write_file allow.
        let mut pi_edit_only = parse("pi", &["--tools", "read,edit"]);
        pi_edit_only.live = Some(NO_MODES.into());
        let pi_edit_only_out = other_with(&pi_edit_only, "agy", true, true, &env);
        assert!(
            !pi_edit_only_out.contains("write_file(/tmp)"),
            "{pi_edit_only_out}"
        );
        assert!(
            pi_edit_only_out.contains("write_file(*)"),
            "{pi_edit_only_out}"
        );

        let claude_edits = other_with(
            &parse("claude", &["--permission-mode", "acceptEdits"]),
            "agy",
            true,
            true,
            &env,
        );
        assert_eq!(claude_edits, "--mode accept-edits");

        // Read-only (plan / read-only) gains NOTHING: no temp write rules, no --add-dir,
        // no user allow rules; user deny and ask rules remain intact.
        for (host, opts) in [
            (
                "claude",
                &["--permission-mode", "plan", "--add-dir", "/extra"][..],
            ),
            (
                "codex",
                &["--sandbox", "read-only", "--add-dir", "/extra"][..],
            ),
            ("pi", &["--perm", "plan"][..]),
        ] {
            let access = parse(host, opts);
            let out = other_with(&access, "agy", true, true, &env);
            assert!(!out.contains("write_file(/tmp)"), "{host}: {out}");
            assert!(!out.contains("--add-dir"), "{host}: {out}");
            assert!(!out.contains("mcp(docs/*)"), "{host}: {out}");
            assert!(out.contains("write_file(*)"), "{host}: {out}");
            assert!(out.contains("write_file(/tmp/secret)"), "{host}: {out}");
            assert!(out.contains("command(git push)"), "{host}: {out}");
        }

        // Denying Write, Edit, or Read suppresses temp write rules even in Auto.
        for denied_tool in ["Write", "Edit", "Read,Grep,Glob"] {
            let access = parse(
                "claude",
                &["--permission-mode=auto", "--disallowedTools", denied_tool],
            );
            let out = other_with(&access, "agy", true, true, &env);
            assert!(
                !out.contains("write_file(/tmp)"),
                "denied={denied_tool}: {out}"
            );
        }

        // Hostile or overly broad TMPDIR values (/, $HOME, $HOME/.ssh, $HOME/Documents,
        // symlinks to $HOME/.ssh, /etc, parens) are rejected.
        let home_ssh = fake_home.join(".ssh");
        let home_docs = fake_home.join("Documents");
        std::fs::create_dir_all(&home_ssh).unwrap();
        std::fs::create_dir_all(&home_docs).unwrap();
        let symlink_to_ssh = tmp.path().join("tmp-link-to-ssh");
        std::os::unix::fs::symlink(&home_ssh, &symlink_to_ssh).unwrap();
        assert!(is_system_temp_path(Path::new("/tmp")));
        assert!(is_system_temp_path(Path::new("/private/tmp/sub")));
        assert!(is_system_temp_path(Path::new("/var/tmp/sub")));
        assert!(is_system_temp_path(Path::new("/var/folders/ab/cdef/T")));
        assert!(is_system_temp_path(Path::new(
            "/private/var/folders/ab/cdef/T/sub"
        )));
        assert!(!is_system_temp_path(Path::new(
            "/private/var/folders/ab/cdef/C"
        )));
        assert!(!is_system_temp_path(Path::new("/var/folders")));
        assert!(!is_system_temp_path(Path::new("/etc")));
        assert!(!is_system_temp_path(Path::new("/Users/alice/.ssh")));

        let base_rules = agy_temp_write_rules(&clean_agy_env());
        for hostile in [
            PathBuf::from("/"),
            PathBuf::from("/etc"),
            fake_home.clone(),
            fake_home.parent().unwrap().to_path_buf(),
            home_ssh,
            home_docs,
            symlink_to_ssh,
            bad_tmp,
        ] {
            let hostile_env = AgyEnv {
                home: Some(fake_home.clone()),
                tmpdir: Some(hostile.clone().into_os_string()),
                user_settings: None,
                allow_slash_tmp: true,
                allow_tmpdir: true,
                own_profile: Some(false),
            };
            assert_eq!(
                agy_temp_write_rules(&hostile_env),
                base_rules,
                "hostile={}",
                hostile.display()
            );
        }

        // User's global settings.json on disk is never modified.
        assert_eq!(std::fs::read_to_string(&user_cfg).unwrap(), original_cfg);
    }

    #[test]
    fn agy_user_settings_errors_fail_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("does-not-exist.json");
        assert_eq!(
            agy_user_permissions(Some(&missing)).unwrap(),
            (vec![], vec![], vec![])
        );

        let oversized = tmp.path().join("huge.json");
        std::fs::write(
            &oversized,
            format!("{{\"x\":\"{}\"}}", "a".repeat(256 * 1024)),
        )
        .unwrap();
        let err = agy_user_permissions(Some(&oversized)).unwrap_err();
        assert!(err.to_string().contains("256 KiB"), "{err:#}");

        let invalid_json = tmp.path().join("bad.json");
        std::fs::write(&invalid_json, "{not valid json").unwrap();
        let err = agy_user_permissions(Some(&invalid_json)).unwrap_err();
        assert!(
            err.to_string().contains("Cannot parse AGY settings"),
            "{err:#}"
        );

        let bad_schema = tmp.path().join("bad-schema.json");
        std::fs::write(&bad_schema, r#"{"permissions":{"deny":"write_file(*)"}}"#).unwrap();
        let err = agy_user_permissions(Some(&bad_schema)).unwrap_err();
        assert!(err.to_string().contains("permissions.deny"), "{err:#}");

        let dir_path = tmp.path().join("dir-not-file");
        std::fs::create_dir(&dir_path).unwrap();
        let err = agy_user_permissions(Some(&dir_path)).unwrap_err();
        assert!(err.to_string().contains("not a regular file"), "{err:#}");

        let broken_link = tmp.path().join("broken.json");
        std::os::unix::fs::symlink(tmp.path().join("missing-target"), &broken_link).unwrap();
        let err = agy_user_permissions(Some(&broken_link)).unwrap_err();
        assert!(err.to_string().contains("broken symbolic link"), "{err:#}");

        // limit_other_with propagates the error in every mode (including acceptEdits and Full)
        // instead of launching with corrupt/unreadable user settings.
        for access in [
            parse("claude", &["--permission-mode", "auto"]),
            parse("claude", &["--permission-mode", "acceptEdits"]),
            parse("claude", &["--dangerously-skip-permissions"]),
        ] {
            // Missing file succeeds in every mode.
            let missing_env = AgyEnv {
                home: None,
                tmpdir: None,
                user_settings: Some(missing.clone()),
                allow_slash_tmp: true,
                allow_tmpdir: true,
                own_profile: Some(false),
            };
            let mut cmd = Command::new("agy");
            access
                .limit_other_with("agy", true, &missing_env, &mut cmd)
                .unwrap();

            for bad in [
                &oversized,
                &invalid_json,
                &bad_schema,
                &dir_path,
                &broken_link,
            ] {
                let env = AgyEnv {
                    home: None,
                    tmpdir: None,
                    user_settings: Some(bad.clone()),
                    allow_slash_tmp: true,
                    allow_tmpdir: true,
                    own_profile: Some(false),
                };
                let mut cmd = Command::new("agy");
                let err = access
                    .limit_other_with("agy", true, &env, &mut cmd)
                    .unwrap_err();
                assert!(
                    err.to_string().contains("Refusing to launch AGY"),
                    "{}: {err:#}",
                    bad.display()
                );
            }
        }
    }

    #[test]
    fn native_plan_codex_ask_codex_tmp_exclusions_and_unknown_options() {
        // A: native_plan is strictly Claude-only (Pi plan forbids shell writes).
        assert!(parse("claude", &["--permission-mode", "plan"]).native_plan());
        assert!(!parse("pi", &["--perm", "plan"]).native_plan());
        assert!(!parse("codex", &["--sandbox", "read-only"]).native_plan());

        // B: Codex under Claude Ask uses read-only sandbox and does NOT receive --add-dir.
        let tmp = tempfile::tempdir().unwrap();
        let extra = tmp.path().join("extra");
        std::fs::create_dir(&extra).unwrap();
        let claude_ask = parse(
            "claude",
            &[
                "--permission-mode",
                "manual",
                "--add-dir",
                extra.to_str().unwrap(),
            ],
        );
        let codex_ask = other(&claude_ask, "codex", true);
        assert!(codex_ask.contains("--sandbox=read-only"), "{codex_ask}");
        assert!(!codex_ask.contains("--add-dir"), "{codex_ask}");
        let claude_edits = parse(
            "claude",
            &[
                "--permission-mode",
                "acceptEdits",
                "--add-dir",
                extra.to_str().unwrap(),
            ],
        );
        let codex_edits = other(&claude_edits, "codex", true);
        assert!(
            codex_edits.contains("--sandbox=workspace-write") && codex_edits.contains("--add-dir"),
            "{codex_edits}"
        );

        // H3: Codex excluding /tmp or $TMPDIR suppresses the matching AGY temp write_file rules.
        let custom_tmp = tmp.path().join("sub-tmp");
        std::fs::create_dir(&custom_tmp).unwrap();
        let env = AgyEnv {
            home: None,
            tmpdir: Some(custom_tmp.clone().into_os_string()),
            user_settings: None,
            allow_slash_tmp: true,
            allow_tmpdir: true,
            own_profile: Some(false),
        };
        let no_slash = parse(
            "codex",
            &[
                "-s",
                "workspace-write",
                "-c",
                "sandbox_workspace_write.exclude_slash_tmp=true",
            ],
        );
        let out = other_with(&no_slash, "agy", true, true, &env);
        assert!(!out.contains("write_file(/tmp)"), "{out}");
        assert!(
            out.contains(&format!("write_file({})", custom_tmp.display())),
            "{out}"
        );
        let no_both = parse(
            "codex",
            &[
                "-s",
                "workspace-write",
                "-c",
                "sandbox_workspace_write={exclude_slash_tmp=true,exclude_tmpdir_env_var=true}",
            ],
        );
        let out = other_with(&no_both, "agy", true, true, &env);
        assert!(!out.contains("write_file("), "{out}");
        assert!(out.contains("proceed-in-sandbox"), "{out}");

        // I: --agent and unknown manager options are reported in unsupported (flag name only);
        // known conversation/model/UI flags stay silent and short option values never leak.
        assert_eq!(
            parse("claude", &["--agent", "reviewer", "--mystery-opt=SECRET"]).unsupported,
            ["--agent", "--mystery-opt"]
        );
        assert_eq!(
            parse(
                "codex",
                &[
                    "--unknown-codex-flag",
                    "val",
                    "-x/tmp/PRIVATE.png",
                    "-qPRIVATE"
                ]
            )
            .unsupported,
            ["--unknown-codex-flag", "-q", "-x"]
        );
        assert_eq!(
            parse("pi", &["--perm", "bad mode!", "--mystery-pi"]).unsupported,
            ["--mystery-pi", "--perm"]
        );
        assert!(
            parse(
                "claude",
                &[
                    "--model",
                    "sonnet",
                    "--effort",
                    "high",
                    "--verbose",
                    "--brief",
                    "-nPRIVATE_NAME",
                ]
            )
            .unsupported
            .is_empty()
        );
        assert!(
            parse(
                "codex",
                &[
                    "-m",
                    "x",
                    "-C",
                    "/tmp",
                    "--oss",
                    "--worktree",
                    "-i/tmp/PRIVATE.png",
                ]
            )
            .unsupported
            .is_empty()
        );
        assert!(
            parse(
                "pi",
                &[
                    "--provider",
                    "lmstudio",
                    "--thinking",
                    "high",
                    "--no-themes",
                    "-nPRIVATE",
                ]
            )
            .unsupported
            .is_empty()
        );

        // Security invariant: HOME under /tmp still excludes /tmp from AGY temp write rules.
        let tmp_home = tempfile::tempdir_in("/tmp").unwrap();
        let home_in_tmp = AgyEnv {
            home: Some(tmp_home.path().to_path_buf()),
            tmpdir: None,
            user_settings: None,
            allow_slash_tmp: true,
            allow_tmpdir: true,
            own_profile: Some(false),
        };
        assert!(agy_temp_write_rules(&home_in_tmp).is_empty());
    }
}
