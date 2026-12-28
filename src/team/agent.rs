//! One profile per session name. A task starts a fresh CLI process.
use super::{Worker, config::Registry, stream};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Seek, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

pub(super) fn diff() -> Result<String> {
    let output = Command::new("git")
        .args([
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--unified=8",
            "HEAD",
            "--",
        ])
        .output()
        .context("starting git diff")?;
    ensure!(
        output.status.success(),
        "git diff HEAD failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let code = String::from_utf8(output.stdout).context("expected a UTF-8 diff")?;
    ensure!(
        !code.trim().is_empty(),
        "empty diff (git diff HEAD excludes untracked files)"
    );
    Ok(code)
}

pub(super) fn pi_default() -> Option<String> {
    let dir = std::env::var_os("PI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pi/agent")))?;
    let settings: Value =
        serde_json::from_reader(File::open(dir.join("settings.json")).ok()?).ok()?;
    (settings["defaultProvider"] == "lmstudio")
        .then(|| settings["defaultModel"].as_str().map(str::to_owned))?
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Permissions {
    #[default]
    ReadOnly,
    Inherit,
    // Older sessions and templates can contain the removed "ask" mode.
    #[serde(alias = "ask")]
    WorkspaceWrite,
}

fn inherit() -> Permissions {
    Permissions::Inherit
}

pub(super) fn agy_effort(model: &str) -> Option<&str> {
    let (base, level) = model.rsplit_once('-')?;
    // A standalone suffix such as "-max" can also be part of a name.
    // Accept a versioned stem or a family with other levels in the catalog.
    if !super::config::AGY_LEVELS.contains(&level) {
        return None;
    }
    (base
        .split('-')
        .any(|part| part.starts_with(|c: char| c.is_ascii_digit()))
        || super::config::agy_variant(base, level))
    .then_some(level)
}

fn remember() -> bool {
    true
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Task {
    pub name: String,
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(alias = "cli")]
    pub backend: String,
    pub model: Option<String>,
    // Distinguish current, possibly uncached IDs from pre-selection shorthands.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub explicit_model: bool,
    /// Only the standalone Pi demo can leave effort to its CLI.
    #[serde(skip)]
    pub demo: bool,
    pub effort: Option<String>,
    /// Only a catalog that explicitly rules out effort can establish this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_supported: Option<bool>,
    pub parent: Option<String>,
    #[serde(default = "inherit")]
    pub permissions: Permissions,
    #[serde(default = "remember")]
    pub persistent: bool,
    #[serde(default)]
    pub peers: Vec<String>,
    #[serde(default)]
    pub delegate: bool,
    #[serde(skip_serializing)]
    pub task: Option<String>,
    #[serde(default, skip_serializing)]
    pub include_diff: bool,
}

impl Task {
    pub fn normalize_backend(&mut self) {
        if self.backend == "antigravity" {
            self.backend = "agy".into();
        }
    }

    pub fn needs_choice(&self) -> bool {
        self.model.is_none()
            || (!self.demo && self.effort.is_none() && self.effort_supported != Some(false))
    }

    // Older profiles and CLI reports may disagree with the actual AGY variant.
    pub fn restore_agy_effort(&mut self) {
        if self.backend == "agy"
            && let Some(level) = self.model.as_deref().and_then(agy_effort)
        {
            self.effort = Some(level.to_owned());
        }
    }

    pub fn writable(&self) -> bool {
        self.permissions == Permissions::WorkspaceWrite
    }
    pub fn validate(&mut self, reg: &Registry) -> Result<()> {
        super::validate_name(&self.name)?;
        if let Some(group) = &mut self.group {
            ensure!(!group.chars().any(|c| c.is_control() || matches!(c, '\u{61c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')), "group must be one line without control or bidi characters");
            *group = group.trim().to_owned();
            ensure!(
                (1..=64).contains(&group.chars().count()),
                "group must contain 1–64 characters"
            );
        }
        let role = self.role.get_or_insert_with(|| self.name.clone());
        ensure!(
            !role.trim().is_empty() && !role.chars().any(char::is_control),
            "expected a non-empty role without control characters"
        );
        if let Some(text) = &self.task {
            ensure!(!text.trim().is_empty(), "expected non-empty task text");
        } else {
            ensure!(!self.include_diff, "include_diff requires a task");
        }
        self.normalize_backend();
        let backend = &self.backend;
        ensure!(self.name != "coordinator", "reserved name");
        if self.parent.as_deref() == Some("coordinator") {
            self.parent = None;
        }
        let custom = reg.get(backend.as_str());
        match backend.as_str() {
            "codex" | "pi" | "claude" => {}
            "agy" => {
                if let (Some(model), Some(level)) = (&self.model, &self.effort)
                    && let Some(encoded) = agy_effort(model)
                {
                    ensure!(
                        level == encoded,
                        "AGY model {model} encodes effort {encoded}, incompatible with effort {level}"
                    );
                }
            }
            _ => ensure!(custom.is_some(), "unregistered backend"),
        }
        if let Some(model) = &self.model {
            ensure!(
                !model.is_empty()
                    && !model.starts_with('-')
                    && model
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/._-:".contains(&b)),
                "invalid model id"
            );
        }
        if let Some(level) = &self.effort {
            ensure!(
                !level.is_empty()
                    && !level.starts_with('-')
                    && level
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)),
                "invalid effort for {backend}"
            );
        }
        if let Some(adapter) = custom
            && !self.needs_choice()
        {
            adapter.command(self)?;
        }
        Ok(())
    }

    fn command(
        &self,
        mut cmd: Command,
        prompt: &str,
        reg: &Registry,
        session: Option<&str>,
    ) -> Result<Command> {
        let backend = self.backend.as_str();
        let mut input = tempfile::tempfile()?;
        let write = self.writable();
        if let Some(adapter) = reg.get(backend) {
            cmd = adapter.command(self)?;
            input.write_all(prompt.as_bytes())?;
            input.rewind()?;
            cmd.stdin(input);
            return Ok(cmd);
        }
        // A writable profile uses the CLI's own headless permission policy.
        // Never pass a blanket approval, project trust or sandbox bypass.
        match backend {
            "pi" => {
                cmd.args(["--mode", "json", "--provider", "lmstudio"]);
                if write {
                    if !cmd.get_args().any(|a| a == "--exclude-tools") {
                        cmd.args(["--exclude-tools", "mcp__parley_team__*"]);
                    }
                } else {
                    cmd.args([
                        "--offline",
                        "--no-extensions",
                        "--no-mcp",
                        "--no-skills",
                        "--no-context-files",
                        "--no-prompt-templates",
                        "--no-approve",
                        "--tools",
                        "read,grep,find,ls",
                    ]);
                }
            }
            "codex" => {
                // A shared daemon could carry the coordinator's MCP and hooks.
                cmd.arg("--no-daemon");
                if !write {
                    cmd.args(["--ask-for-approval", "never"]);
                }
                cmd.args(["exec", "--json", "--skip-git-repo-check"]);
                if !write {
                    for feature in ["plugins", "apps", "hooks", "multi_agent", "multi_agent_v2"] {
                        cmd.args(["--disable", feature]);
                    }
                    // An allow rule can execute a command outside the sandbox.
                    // Some exec versions also ignore the top-level approval flag.
                    cmd.args([
                        "--sandbox",
                        "read-only",
                        "--ignore-rules",
                        "-c",
                        "approval_policy=\"never\"",
                    ]);
                }
            }
            "claude" => {
                cmd.args([
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--include-partial-messages",
                ]);
                if write {
                    // Rules, permission mode and PermissionRequest hooks still apply.
                    cmd.args(["--permission-prompts", "none"]);
                    // Claude takes the last --settings. Access::limit adds
                    // the Parley tool denial when the manager supplies one.
                    if !cmd.get_args().any(|a| a == "--settings") {
                        cmd.args([
                            "--settings",
                            r#"{"deniedMcpServers":[{"serverName":"parley_team"}]}"#,
                        ]);
                    }
                } else {
                    cmd.args([
                        "--strict-mcp-config",
                        "--safe-mode",
                        "--restricted",
                        "--disable-slash-commands",
                        "--permission-mode",
                        "dontAsk",
                        "--tools",
                        "Read,Grep,Glob",
                    ]);
                }
            }
            "agy" => {
                cmd.args([
                    "--no-server",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                ]);
                if !write {
                    let settings = json!({"permissions":{"deny":[
                        "command(*)", "mcp(*)", "read_url(*)", "execute_url(*)",
                        "download_url(*)", "write_file(*)", "edit_file(*)"
                    ]}});
                    cmd.args([
                        "--sandbox",
                        "--mode",
                        "plan",
                        "--disable-slash-commands",
                        "--settings",
                    ])
                    .arg(settings.to_string());
                }
            }
            _ => bail!("unsupported backend"),
        }
        if !self.persistent {
            match backend {
                "codex" => {
                    cmd.arg("--ephemeral");
                }
                "pi" => {
                    cmd.arg("--no-session");
                }
                "claude" => {
                    cmd.arg("--no-session-persistence");
                }
                _ => {}
            }
        }
        if let Some(model) = &self.model {
            cmd.args(["--model", model]);
        }
        if let Some(level) = &self.effort
            && !(backend == "agy"
                && self.model.as_deref().and_then(agy_effort) == Some(level.as_str()))
        {
            cmd.args([
                if backend == "pi" {
                    "--thinking"
                } else {
                    "--effort"
                },
                level,
            ]);
        }
        if let Some(id) = session.filter(|_| self.persistent) {
            ensure!(super::session::valid_id(id), "invalid CLI session ID");
            let flag = match backend {
                "codex" => "resume",
                "pi" => "--session",
                "claude" => "--resume",
                "agy" => "--conversation",
                _ => unreachable!(),
            };
            cmd.args([flag, id]);
        }
        if backend == "agy" {
            cmd.arg("--print=");
            writeln!(
                input,
                "{}",
                json!({"event":"user","message":{"role":"user","content":prompt}})
            )?;
        } else {
            cmd.arg(if backend == "codex" { "-" } else { "-p" });
            input.write_all(prompt.as_bytes())?;
        }
        input.rewind()?;
        cmd.stdin(input);
        Ok(cmd)
    }

    pub fn launch(
        &self,
        prompt: &str,
        reg: &Registry,
        background: bool,
        session: Option<&str>,
        native: &super::launcher::access::Access,
    ) -> Result<Worker> {
        let mut cmd = Command::new(&self.backend);
        if !reg.contains_key(&self.backend) {
            let write = self.writable();
            let mut sandbox_configured = false;
            if self.backend == "codex" {
                let profile = if write { native.profile() } else { None };
                let settings = super::config::local_codex_settings(profile)?;
                sandbox_configured = settings.sandbox_configured;
                // Codex applies -c overrides in order. The table must precede
                // the coordinator's dotted mcp_servers.* overrides.
                settings.configure_servers(&mut cmd, write)?;
            }
            if write {
                native.apply(&self.backend, &mut cmd);
                if self.backend == "codex"
                    && !sandbox_configured
                    && !native.codex_sandbox_selected()
                {
                    cmd.args(["--sandbox", "workspace-write"]);
                }
            } else {
                native.limit(&self.backend, &mut cmd);
            }
        }
        let mut cmd = self.command(cmd, prompt, reg, session)?;
        let out = tempfile::tempfile()?;
        let err = tempfile::tempfile()?;
        let interrupt_codex = self.backend == "codex" && self.writable();
        // The scheduler and the service let an orphaned CLI finish. It holds
        // their inherited lock and the next runner waits for it.
        let detached = super::background::scheduled() || super::service::holds_slot();
        let mut guard = None;
        if background {
            cmd.process_group(0);
            if !detached {
                guard = Some(super::guard::attach(&mut cmd, interrupt_codex)?);
            }
        }
        super::service::inherit_slot(&mut cmd);
        super::background::inherit_runner_lock(&mut cmd);
        super::strip_hook_env(&mut cmd);
        let launching = Instant::now();
        let child = cmd
            .env("PARLEY_WORKER", "1")
            .env_remove("REX_BLOCK")
            .env_remove("PARLEY_WAKE")
            .env_remove("PARLEY_COORDINATOR")
            .env_remove("PARLEY_SCREEN")
            .env_remove("PARLEY_PENDING_REQUESTS")
            .env_remove("PARLEY_DIR")
            .env_remove("PARLEY_SELF")
            .env_remove("PARLEY_LAUNCH")
            .env_remove("PARLEY_RUN")
            .env_remove("PARLEY_PROJECT")
            .stdout(out.try_clone()?)
            // Anonymous file, like stdout. Only inspect a bounded diagnostic
            // on failure. Never inherit a terminal or block on a full pipe.
            .stderr(err.try_clone()?)
            .spawn()
            .with_context(|| format!("starting {}", self.backend))?;
        Ok(Worker {
            stream: stream::Stream::default(),
            child,
            background,
            interrupt_codex,
            _guard: guard.map(super::guard::Ready::spawned),
            out,
            err,
            started: Instant::now(),
            spawn_ms: launching.elapsed().as_millis(),
            plain: reg.contains_key(&self.backend),
        })
    }
}

#[test]
fn legacy_and_grouped_profiles_round_trip() {
    let reg = Registry::new();
    let mut profile: Task = serde_json::from_value(
        serde_json::json!({"name":"tester","backend":"codex","model":"fixture","effort":"high"}),
    )
    .unwrap();
    profile.validate(&reg).unwrap();
    assert!(
        serde_json::to_value(&profile)
            .unwrap()
            .get("group")
            .is_none()
    );
    for name in ["   ", "a\nb", "x\u{202e}y", "a\u{2067}b", &"x".repeat(65)] {
        profile.group = Some(name.to_owned());
        assert!(profile.validate(&reg).is_err());
    }
    let label = "ą".repeat(64);
    profile.group = Some(format!(" {label} "));
    profile.validate(&reg).unwrap();
    let loaded: Task = serde_json::from_value(serde_json::to_value(profile).unwrap()).unwrap();
    assert_eq!(loaded.group, Some(label));
}

#[test]
fn codex_resume_respects_access_without_changing_user_config() {
    let registry = Registry::new();
    for sandbox in ["read-only", "workspace-write"] {
        let task: Task = serde_json::from_value(serde_json::json!({
            "name":"test","backend":"codex","model":"fixture","effort":"high",
            "permissions":sandbox,"persistent":true
        }))
        .unwrap();
        for session in [None, Some("abc")] {
            let cmd = task
                .command(Command::new("codex"), "check", &registry, session)
                .unwrap();
            let args = cmd
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>();
            assert!(!args.contains(&"--ignore-user-config"));
            let read = sandbox == "read-only";
            for feature in ["plugins", "apps", "hooks", "multi_agent", "multi_agent_v2"] {
                assert_eq!(
                    args.windows(2).any(|pair| pair == ["--disable", feature]),
                    read
                );
            }
            assert_eq!(args.contains(&"--sandbox"), read);
            assert_eq!(args.contains(&"--ask-for-approval"), read);
            assert_eq!(args.contains(&"--ignore-rules"), read);
            assert_eq!(args.contains(&"approval_policy=\"never\""), read);
            assert_eq!(
                args.windows(2)
                    .any(|pair| pair == ["--sandbox", "read-only"]),
                read
            );
            assert!(args.windows(2).any(|pair| pair == ["--model", "fixture"]));
            assert_eq!(args.contains(&"resume"), session.is_some());
            assert!(!cmd.get_envs().any(|(key, _)| key == "CODEX_HOME"));
        }
    }
}
