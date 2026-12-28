//! Permission options belong to one coordinator process, never to a saved
//! profile or to arguments supplied by the model.
use super::{monitor, takes_list, takes_value};
use crate::team::journal;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Command;

const KEY: &str = "PARLEY_HOOK_ACCESS";
/// Options can carry credentials. Only the team server gets them, never the
/// environment of the manager's own shell.
pub(super) const OPTIONS: &str = "PARLEY_HOOK_OPTIONS";
// Recorded when the manager returns to the bypass it was started with.
const START: &str = "start";
// The tools of a read-only Claude agent.
const READ_TOOLS: [&str; 3] = ["Read", "Grep", "Glob"];

/// Launch options for agents of the same CLI, without Parley's own entries.
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Options {
    /// Denied Claude tools or disabled Codex features.
    deny: Vec<String>,
    /// The only built-in Claude tools available.
    tools: Option<Vec<String>>,
    args: Vec<String>,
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
pub(in crate::team) struct Access {
    host: String,
    mode: Option<String>,
    approval: Option<String>,
    reviewer: Option<String>,
    profile: Option<String>,
    dirs: Vec<PathBuf>,
    bypass: bool,
    approve_for_me: bool,
    trust: Option<bool>,
    marker: Option<String>,
    #[serde(default)]
    has_options: bool,
    #[serde(skip)]
    options: Options,
    /// Options were promised but did not arrive. Their limits are unknown.
    #[serde(skip)]
    lost: bool,
    /// Names of limits that cannot reach the agents.
    #[serde(skip)]
    pub(super) unsupported: Vec<String>,
    #[serde(skip)]
    live: Option<String>,
}

fn claude_mode(value: &str) -> Option<&str> {
    match value {
        "default" => Some("manual"),
        "manual" | "plan" | "auto" | "acceptEdits" | "dontAsk" => Some(value),
        _ => None,
    }
}

fn read_mode(path: &std::path::Path) -> Option<String> {
    let mut raw = String::new();
    journal::open(path, false)
        .ok()?
        .take(32)
        .read_to_string(&mut raw)
        .ok()?;
    if raw == START {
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
                        if !out.codex_option(name, plain) && !conversation_key(name) {
                            out.options.args.extend(["-c".into(), value.into()]);
                        }
                    }
                }
                ("codex", "--enable") => pass(&[key, value]),
                ("codex", "--disable") => out.options.deny.push(value.into()),
                // The flag itself only reaches the interactive Codex.
                ("codex", "--search") if flag => pass(&["-c", "web_search=\"live\""]),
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
        self.mode.is_some() || self.bypass || self.approve_for_me
    }

    pub(super) fn describe(&self) -> String {
        if self.read_only() {
            return "tylko odczyt".into();
        }
        let mode = match self.host.as_str() {
            "codex" if self.bypass => Some("bypass"),
            "codex" if self.approve_for_me => Some("approve-for-me"),
            _ => self.mode.as_deref().or(self.bypass.then_some("bypass")),
        };
        match mode {
            Some(mode) => format!("zapis · {mode}"),
            None => "zapis według ustawień CLI".into(),
        }
    }

    pub(super) fn attach(&mut self, cmd: &mut Command) -> Result<()> {
        if matches!(self.host.as_str(), "claude" | "codex") {
            self.marker = Some(super::short_id()?);
        }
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
        let mut access = std::env::var(KEY)
            .ok()
            .and_then(|v| serde_json::from_str::<Self>(&v).ok())
            .filter(|a| a.host == host)
            .unwrap_or_default();
        if access.has_options {
            let options = std::env::var(OPTIONS).ok();
            match options.and_then(|v| serde_json::from_str(&v).ok()) {
                Some(options) => access.options = options,
                None => access.lost = true,
            }
        }
        access
    }

    fn path(&self) -> Option<PathBuf> {
        let id = self.marker.as_deref()?;
        if id.len() != 12 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(monitor::directory().ok()?.join(format!("{id}.mode")))
    }

    // Only the validated parent hook can report a live mode. A hook payload
    // alone must never turn on a permission bypass.
    pub(in crate::team) fn observe(host: &str, value: &str) -> Result<()> {
        let access = Self::current(host);
        // Codex exposes a compatibility mode, not its approval policy.
        // Only plan is unambiguous. Other modes restore the original flags.
        let mode = match claude_mode(value) {
            Some(mode) if host != "codex" || mode == "plan" => mode,
            Some(_) => "manual",
            None if value != "bypassPermissions" => return Ok(()),
            None if host == "claude" && access.bypass => START,
            None => "manual",
        };
        let Some(path) = access.path() else {
            return Ok(());
        };
        if read_mode(&path).as_deref() == Some(mode) {
            return Ok(());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        tmp.write_all(mode.as_bytes())?;
        tmp.persist(path)?;
        Ok(())
    }

    pub(in crate::team) fn refresh(&mut self) -> bool {
        let Some(path) = self.path() else {
            return false;
        };
        let Some(mode) = read_mode(&path) else {
            return false;
        };
        let old = self.read_only();
        self.live = (mode != START).then_some(mode);
        old != self.read_only()
    }

    pub(in crate::team) fn read_only(&self) -> bool {
        self.lost
            || matches!(self.mode.as_deref(), Some("plan" | "read-only"))
            || self.live.as_deref() == Some("plan")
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

    pub(in crate::team) fn codex_sandbox_selected(&self) -> bool {
        self.host == "codex"
            && (self.chooses_mode()
                || self.codex_overrides().any(|(key, _)| {
                    matches!(
                        config_root(key),
                        "sandbox_mode" | "default_permissions" | "profiles"
                    )
                }))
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

    /// Denials that also hold for an agent limited to reading. They never
    /// widen the tools selected for such an agent.
    pub(in crate::team) fn limit(&self, backend: &str, cmd: &mut Command) {
        if self.host != backend {
            return;
        }
        match backend {
            "claude" => {
                let mut deny = self.options.deny.clone();
                if let Some(tools) = &self.options.tools
                    && !tools.iter().any(|t| t == "default")
                {
                    let missing = READ_TOOLS.iter().filter(|t| !tools.iter().any(|s| s == *t));
                    deny.extend(missing.map(|t| t.to_string()));
                }
                if self.options.args.iter().any(|a| a == "--settings") {
                    deny.push("mcp__parley_team".into());
                }
                if !deny.is_empty() {
                    cmd.arg("--disallowedTools").args(deny);
                }
            }
            "pi" if !self.options.deny.is_empty() => {
                let mut deny = self.options.deny.clone();
                deny.push("mcp__parley_team__*".into());
                cmd.arg("--exclude-tools").arg(deny.join(","));
            }
            "codex" => {
                for feature in &self.options.deny {
                    cmd.args(["--disable", feature]);
                }
            }
            _ => {}
        }
    }

    pub(in crate::team) fn apply(&self, backend: &str, cmd: &mut Command) {
        self.limit(backend, cmd);
        if self.host != backend || self.read_only() {
            return;
        }
        match backend {
            "claude" => {
                if let Some(mode) = self
                    .live
                    .as_deref()
                    .or(self.mode.as_deref())
                    .and_then(claude_mode)
                {
                    cmd.args(["--permission-mode", mode]);
                } else if self.bypass {
                    cmd.arg("--dangerously-skip-permissions");
                }
            }
            "codex" => {
                if let Some(profile) = &self.profile {
                    cmd.arg(format!("--profile={profile}"));
                }
                if self.bypass {
                    cmd.arg("--dangerously-bypass-approvals-and-sandbox");
                } else if self.approve_for_me {
                    cmd.arg("--approve-for-me");
                } else {
                    if let Some(mode) = &self.mode {
                        cmd.arg(format!("--sandbox={mode}"));
                    }
                    if let Some(approval) = &self.approval {
                        // exec accepts but ignores the interactive -a flag.
                        cmd.arg("-c").arg(format!(
                            "approval_policy={}",
                            serde_json::to_string(approval).unwrap()
                        ));
                    }
                    if let Some(reviewer) = &self.reviewer {
                        cmd.args(["-c", &format!("approvals_reviewer={reviewer}")]);
                    }
                }
            }
            "pi" => {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(host: &str, options: &[&str], backend: &str) -> Vec<String> {
        let options: Vec<_> = options.iter().map(|s| s.to_string()).collect();
        let access = Access::parse(host, &options);
        let mut cmd = Command::new(backend);
        access.apply(backend, &mut cmd);
        cmd.get_args().map(|a| a.to_str().unwrap().into()).collect()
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
        for other in ["codex", "pi", "agy"] {
            assert!(flags("claude", &args, other).is_empty());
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
                "approvals_reviewer=user",
                "--add-dir",
                "/one",
                "--add-dir",
                "/two"
            ]
        );
        assert!(flags("codex", &args, "claude").is_empty());
        assert_eq!(flags("pi", &["-na"], "pi"), ["--no-approve"]);
        assert_eq!(flags("pi", &["-a"], "pi"), ["--approve"]);
        for backend in ["claude", "codex", "pi", "agy"] {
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
        for other in ["codex", "pi", "agy"] {
            assert!(flags("claude", &args, other).is_empty());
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
            flags("pi", &["-t", "read, mcp__parley_team__*,grep", "-ne"], "pi"),
            ["--tools", "read,grep", "-ne"]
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
    fn missing_options_limit_the_team_and_values_stay_out_of_the_host() {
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
        access.lost = true;
        assert!(access.read_only());
        // A launcher from before the upgrade sends no such field.
        let old = raw.replace(",\"has_options\":true", "");
        assert_ne!(old, raw);
        assert!(!serde_json::from_str::<Access>(&old).unwrap().has_options);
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
        assert!(check("pi", &["-na", "-t", "read"]));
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
}
