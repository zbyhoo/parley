//! Permission options belong to one coordinator process, never to a saved
//! profile or to arguments supplied by the model.
use super::{monitor, takes_list, takes_value};
use crate::team::journal;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::PathBuf;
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
        let (key, inline) = if host == "codex"
            && !arg.starts_with("--")
            && arg.len() > 2
            && matches!(arg.as_bytes().get(1), Some(b's' | b'a' | b'p' | b'c'))
        {
            (&arg[..2], Some(arg[2..].trim_start_matches('=')))
        } else {
            arg.split_once('=')
                .map_or((arg, None), |(k, v)| (k, Some(v)))
        };
        let list = takes_list(host, key);
        let takes = list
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

fn settings(value: &str) -> Option<Value> {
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

/// Resuming accepts permission options only.
pub(super) fn resumable(host: &str, opts: &[String]) -> bool {
    !opts.iter().any(|a| a == "--")
        && options(host, opts).iter().all(|o| match host {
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

impl Access {
    pub(super) fn parse(host: &str, opts: &[String]) -> Self {
        let mut out = Self {
            host: host.into(),
            ..Self::default()
        };
        let mut own_settings = None;
        let mut allow = Vec::new();
        for opt in options(host, opts) {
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
                _ => {}
            }
        }
        if let Some(value) = own_settings {
            out.claude_settings(value, &mut allow);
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
        if access.host != host {
            return empty();
        }
        if access.has_options {
            match options.and_then(|v| serde_json::from_str(v).ok()) {
                Some(options) => access.options = options,
                None => access.lost = true,
            }
        }
        access
    }

    /// Why no agent can start. Never replace unknown rights with a guess.
    pub(in crate::team) fn check(&self) -> Result<()> {
        anyhow::ensure!(
            !self.lost,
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
        if let Some(mode) = self.path().and_then(|p| read_mode(&self.host, &p)) {
            self.live = Some(mode);
        }
    }

    fn effective_approval(&self) -> Option<&str> {
        self.codex_approval.as_deref().or(self.approval.as_deref())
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

    pub(in crate::team) fn level(&self) -> Level {
        // A live mode always replaces the one from the launch options.
        let mode = self.live.as_deref().or(self.mode.as_deref());
        match self.host.as_str() {
            "claude" => match mode {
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
                let level = self.codex.unwrap_or(match self.mode.as_deref() {
                    Some("read-only") => Level::Read,
                    _ if self.bypass => Level::Full,
                    Some("danger-full-access") => Level::Full,
                    _ if self.reviews() => Level::Auto,
                    Some("workspace-write") => Level::Edits,
                    _ => Level::Ask,
                });
                // "untrusted" asks before most commands, also inside the sandbox.
                if self.approval.as_deref() == Some("untrusted") && !self.bypass {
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
            && (name == "web_search" || !flag(["--no-builtin-tools", "-nbt"]));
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

    fn denies(&self, tool: &str) -> bool {
        self.options.deny.iter().any(|rule| rule == tool)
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
    /// the manager's CLI, so the launcher names them to the user.
    pub(super) fn own_cli_only(&self) -> Vec<&str> {
        let denied = self.denied();
        self.options
            .deny
            .iter()
            .map(String::as_str)
            .filter(|rule| match *rule {
                "Bash" | "bash" | "shell_tool" => !denied.shell,
                "Edit" | "edit" => !denied.edit,
                "Write" | "write" => !denied.write,
                "Read" | "Grep" | "Glob" | "read" | "grep" | "find" | "ls" => !denied.read,
                "WebSearch" | "web_search" => !denied.search,
                // Codex and Pi have one tool for the web, AGY only this half.
                "WebFetch" => !(denied.search && denied.fetch),
                _ => true,
            })
            .collect()
    }

    /// Denials that also hold for an agent limited to reading. They never
    /// widen the tools selected for such an agent.
    fn limit(&self, backend: &str, write: bool, cmd: &mut Command) {
        if self.host != backend {
            return self.limit_other(backend, write, cmd);
        }
        match backend {
            "claude" => {
                let mut deny = self.options.deny.clone();
                if let Some(tools) = &self.options.tools
                    && !tools.iter().any(|t| t == "default")
                {
                    // The tools of a read-only agent replace the user's list.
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
    }

    fn limit_other(&self, backend: &str, write: bool, cmd: &mut Command) {
        let denied = self.denied();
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
                let deny = select(&[
                    (denied.shell || read, &["command(*)"]),
                    (denied.write || read, &["write_file(*)"]),
                    (denied.edit || read, &["edit_file(*)"]),
                    (read, &["mcp(*)", "execute_url(*)", "download_url(*)"]),
                    (denied.read, &["read_file(*)"]),
                    (denied.fetch, &["read_url(*)"]),
                ]);
                let mut settings = json!({});
                if !deny.is_empty() {
                    settings["permissions"]["deny"] = json!(deny);
                }
                if read && !denied.fetch {
                    settings["permissions"]["allow"] = json!(["read_url(*)"]);
                }
                // AGY has no flag for its ordinary mode. Without this it
                // starts in the user's saved mode, by default auto.
                if write && self.level() == Level::Ask {
                    settings["agentMode"] = json!("");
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
    }

    /// Permission arguments for one agent. A CLI other than the manager's
    /// gets the closest mode that never exceeds the manager. A read-only
    /// agent gets only the user's denials here.
    pub(in crate::team) fn apply(&self, backend: &str, write: bool, cmd: &mut Command) {
        let write = write && !self.read_only();
        self.limit(backend, write, cmd);
        if !write {
            return;
        }
        if self.host != backend {
            return self.translate(backend, super::super::config::pi_modes(), cmd);
        }
        match backend {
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
            _ => return,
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
        if let Some(approval) = &self.approval {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(host: &str, options: &[&str], backend: &str) -> Vec<String> {
        let options: Vec<_> = options.iter().map(|s| s.to_string()).collect();
        let access = Access::parse(host, &options);
        let mut cmd = Command::new(backend);
        access.apply(backend, true, &mut cmd);
        cmd.get_args().map(|a| a.to_str().unwrap().into()).collect()
    }

    /// Flags for an agent of another CLI, independent of the installed Pi.
    fn other(access: &Access, backend: &str, pi_modes: bool) -> String {
        let mut cmd = Command::new(backend);
        access.limit(backend, true, &mut cmd);
        access.translate(backend, pi_modes, &mut cmd);
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        args.join(" ")
    }

    const CODEX_AUTO: &str = r#"--sandbox=workspace-write -c approval_policy="on-request" -c approvals_reviewer="auto_review""#;
    const CODEX_USER: &str =
        r#"--sandbox=workspace-write -c approval_policy="on-request" -c approvals_reviewer="user""#;

    #[test]
    fn every_level_has_flags_in_every_cli() {
        let ordinary = r#"--settings {"agentMode":""}"#;
        for (host, options, level, claude, codex, agy, pi, plain_pi) in [
            (
                "claude",
                &["--permission-mode", "manual"][..],
                Level::Ask,
                "--permission-mode manual",
                CODEX_USER,
                ordinary,
                "--perm default",
                "--tools read,grep,find,ls",
            ),
            (
                "codex",
                &["-s", "workspace-write"],
                Level::Edits,
                "--permission-mode acceptEdits",
                CODEX_USER,
                "--mode accept-edits",
                "--perm default",
                "--tools read,grep,find,ls,edit,write",
            ),
            (
                "codex",
                &["--approve-for-me"],
                Level::Auto,
                "--permission-mode auto",
                CODEX_AUTO,
                "--mode auto",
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
        let access = parse("codex", &["--approve-for-me", "--disable", "shell_tool"]);
        assert_eq!(
            other(&access, "claude", true),
            "--disallowedTools Bash --permission-mode auto"
        );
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
        // The search alone.
        let access = parse("claude", &[auto, "--disallowedTools", "WebSearch"]);
        assert!(other(&access, "codex", true).contains(r#"web_search="disabled""#));
        assert!(!other(&access, "agy", true).contains("read_url"));
        assert!(access.own_cli_only().is_empty());
        let access = parse("claude", &[auto, "--disallowedTools", "WebFetch"]);
        assert!(!other(&access, "codex", true).contains("web_search"));
        assert_eq!(access.own_cli_only(), ["WebFetch"]);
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
            access.apply("codex", true, &mut cmd);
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
            for own in ["/one", "--agent", "PRIVATE", "dangerously"] {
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
            ["--permission-mode", "acceptEdits"]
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
        // A plan keeps the denials, but adds no tools or directories.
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
            ["--disallowedTools", "Read(.env)"]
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
            assert!(flags(host, &[flag, mode, "--add-dir", "/one", bypass], host).is_empty());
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
            assert_eq!(other(&access, "agy", true), "--mode auto", "{opts:?}");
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
}
