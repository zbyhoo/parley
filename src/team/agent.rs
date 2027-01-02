//! One profile per session name. A task starts a fresh CLI process.
use super::{Worker, config::Registry, grok, stream};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Seek, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

fn prompt_file(prompt: &str) -> Result<File> {
    let mut input = tempfile::tempfile()?;
    input.write_all(prompt.as_bytes())?;
    input.rewind()?;
    Ok(input)
}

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

/// The access of one process. It follows the manager and is never chosen
/// per agent.
#[derive(Clone, Copy, Default, Serialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Permissions {
    #[default]
    ReadOnly,
    WorkspaceWrite,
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
    /// Teams, templates and calls of 1.x could limit one agent.
    /// Accept the field and ignore it.
    #[serde(default, rename = "permissions", skip_serializing)]
    pub _permissions: serde::de::IgnoredAny,
    /// Set for each process from the manager's current mode.
    #[serde(skip)]
    pub write: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_reason: Option<String>,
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
            "grok" => {
                if self.model.is_none() && self.task.is_none() && self.effort.is_none() {
                    self.explicit_model = false;
                    self.effort_supported = None;
                } else {
                    ensure!(
                        self.model.as_deref() == Some(grok::FIXED)
                            && self.effort.is_none()
                            && self.effort_supported == Some(false)
                            && self.explicit_model,
                        "Grok requires a verified grok-4.7 selection without effort"
                    );
                }
            }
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
        native: &super::launcher::access::Access,
    ) -> Result<Command> {
        let backend = self.backend.as_str();
        let write = self.write;
        if let Some(adapter) = reg.get(backend) {
            cmd = adapter.command(self)?;
            cmd.stdin(prompt_file(prompt)?);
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
                    ]);
                    // Access::limit adds a shorter list if the user has one.
                    if !cmd.get_args().any(|a| a == "--tools" || a == "--no-tools") {
                        cmd.args(["--tools", "read,grep,find,ls"]);
                    }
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
                    if native.codex_read_network() {
                        cmd.args(super::launcher::access::CODEX_READ);
                    } else {
                        cmd.args(["--sandbox", "read-only"]);
                    }
                    cmd.args(["--ignore-rules", "-c", "approval_policy=\"never\""]);
                }
            }
            "claude" => {
                cmd.args([
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--include-partial-messages",
                ]);
                let restricted_read = !write && !native.native_plan();
                if !write {
                    cmd.args(["--permission-mode", "plan"]);
                    if restricted_read {
                        // Codex read-only and Pi plan forbid shell writes. Load project
                        // denials, but expose no shell, subagents, hooks or external tools.
                        cmd.args([
                            "--strict-mcp-config",
                            "--disable-slash-commands",
                            "--tools",
                            "Read,Grep,Glob,WebSearch,WebFetch",
                        ]);
                    }
                }
                cmd.args(["--permission-prompts", "none"]);
                // Claude takes the last --settings. Access::limit denies
                // the Parley tools when the manager supplies one.
                if !cmd.get_args().any(|a| a == "--settings") {
                    let settings = if restricted_read {
                        r#"{"deniedMcpServers":[{"serverName":"parley_team"}],"disableAllHooks":true}"#
                    } else {
                        r#"{"deniedMcpServers":[{"serverName":"parley_team"}]}"#
                    };
                    cmd.args(["--settings", settings]);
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
                // Access::apply adds the rules. Plan mode would have no
                // effect together with --disable-slash-commands.
                if !write {
                    cmd.args(["--sandbox", "--disable-slash-commands"]);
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
        if let Some(id) = session.filter(|_| self.persistent || backend == "agy") {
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
            let mut input = tempfile::tempfile()?;
            cmd.arg("--print=");
            writeln!(
                input,
                "{}",
                json!({"event":"user","message":{"role":"user","content":prompt}})
            )?;
            input.rewind()?;
            cmd.stdin(input);
        } else {
            cmd.arg(if backend == "codex" { "-" } else { "-p" });
            cmd.stdin(prompt_file(prompt)?);
        }
        Ok(cmd)
    }

    fn grok_command(
        &self,
        cmd: &mut Command,
        session: Option<&str>,
        stream: &mut stream::Stream,
        native: &super::launcher::access::Access,
    ) -> Result<()> {
        let resume = session.filter(|_| self.persistent);
        let id = match resume {
            Some(id) => id.to_owned(),
            None => grok::uuid()?,
        };
        stream.expect_grok(&id)?;
        let model = self.model.as_deref().context("missing Grok model")?;
        cmd.args([
            "--no-auto-update",
            "--output-format",
            "streaming-json",
            "-m",
            model,
            if resume.is_some() { "-r" } else { "-s" },
            &id,
            "-p",
        ]);
        // A resumed session keeps its folders, and Grok refuses them again.
        if resume.is_none() {
            for dir in native.grok_dirs(self.write) {
                cmd.arg("--add-dir").arg(dir);
            }
        }
        Ok(())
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
            let write = self.write;
            let mut sandbox = (false, false);
            if self.backend == "codex" {
                let profile = if write { native.profile() } else { None };
                let settings = super::config::local_codex_settings(profile)?;
                sandbox = (settings.sandbox_configured, settings.permission_profile);
                // Codex applies -c overrides in order. The table must precede
                // the coordinator's dotted mcp_servers.* overrides.
                settings.configure_servers(&mut cmd, write)?;
            }
            native.apply(&self.backend, write, &mut cmd)?;
            if write && self.backend == "codex" && native.codex_sandbox_open(sandbox.0, sandbox.1) {
                cmd.args(["--sandbox", "workspace-write"]);
            }
        }
        let mut stream = stream::Stream::default();
        let mut cmd = if self.backend == grok::BACKEND {
            let mut selected = self.clone();
            super::config::require_choice(
                &mut selected,
                &super::config::catalog_for(reg, [self])?,
            )?;
            grok::version()?;
            self.grok_command(&mut cmd, session, &mut stream, native)?;
            cmd.stdin(prompt_file(prompt)?);
            cmd
        } else {
            self.command(cmd, prompt, reg, session, native)?
        };
        grok::original(&mut cmd)?;
        let out = tempfile::tempfile()?;
        let err = tempfile::tempfile()?;
        let interrupt_codex = self.backend == "codex" && self.write;
        let mut guard = None;
        if background {
            cmd.process_group(0);
            guard = Some(super::guard::attach(&mut cmd, interrupt_codex)?);
        }
        super::strip_hook_env(&mut cmd);
        // AGY takes the project from PWD. Reached through a symbolic link,
        // it would treat every project file as lying outside the project.
        if self.backend == "agy"
            && let Ok(dir) = std::env::current_dir().and_then(|dir| dir.canonicalize())
        {
            cmd.current_dir(&dir).env("PWD", dir);
        }
        let launching = Instant::now();
        let child = cmd
            .env("PARLEY_WORKER", "1")
            .env_remove("REX_BLOCK")
            .env_remove("PARLEY_REX_TAB")
            .env_remove(super::route::KEY)
            .env_remove("PARLEY_WAKE")
            .env_remove("PARLEY_COORDINATOR")
            .env_remove("PARLEY_SCREEN")
            .env_remove("PARLEY_PENDING_REQUESTS")
            .env_remove("PARLEY_DIR")
            .env_remove("PARLEY_SELF")
            .env_remove("PARLEY_LAUNCH")
            .env_remove("PARLEY_RUN")
            .env_remove("PARLEY_PROJECT")
            .env_remove(super::STABLE_EXE_ENV)
            .env_remove(super::CANONICAL_EXE_ENV)
            .stdout(out.try_clone()?)
            // Anonymous file, like stdout. Only inspect a bounded diagnostic
            // on failure. Never inherit a terminal or block on a full pipe.
            .stderr(err.try_clone()?)
            .spawn()
            .with_context(|| format!("starting {}", self.backend))?;
        Ok(Worker {
            stream,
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
    for read in [true, false] {
        let mut task: Task = serde_json::from_value(serde_json::json!({
            "name":"test","backend":"codex","model":"fixture","effort":"high",
            // Older versions saved a limit here. It must not matter.
            "permissions":"read-only","persistent":true
        }))
        .unwrap();
        task.write = !read;
        for session in [None, Some("abc")] {
            let cmd = task
                .command(
                    Command::new("codex"),
                    "check",
                    &registry,
                    session,
                    &Default::default(),
                )
                .unwrap();
            let args = cmd
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>();
            assert!(!args.contains(&"--ignore-user-config"));
            for feature in ["plugins", "apps", "hooks", "multi_agent", "multi_agent_v2"] {
                assert_eq!(
                    args.windows(2).any(|pair| pair == ["--disable", feature]),
                    read
                );
            }
            assert_eq!(args.contains(&"--ask-for-approval"), read);
            assert_eq!(args.contains(&"--ignore-rules"), read);
            assert_eq!(args.contains(&"approval_policy=\"never\""), read);
            // The legacy read-only sandbox would also block the network.
            assert!(!args.contains(&"--sandbox"));
            assert_eq!(
                args.windows(6)
                    .any(|w| w == super::launcher::access::CODEX_READ),
                read
            );
            assert!(args.windows(2).any(|pair| pair == ["--model", "fixture"]));
            assert_eq!(args.contains(&"resume"), session.is_some());
            assert!(!cmd.get_envs().any(|(key, _)| key == "CODEX_HOME"));
        }
    }
}

#[test]
fn grok_worker_command() -> Result<()> {
    use std::io::Read;
    let prompt = "żółć\n\ndrugi wiersz\n";
    let mut read = String::new();
    prompt_file(prompt)?.read_to_string(&mut read)?;
    assert_eq!(read, prompt);
    let id = "00000000-0000-4000-8000-000000000001";
    for (persistent, previous, flag) in [
        (true, None, "-s"),
        (true, Some(id), "-r"),
        (false, Some(id), "-s"),
    ] {
        let task = Task {
            backend: "grok".into(),
            persistent,
            write: true,
            model: Some(grok::FIXED.into()),
            ..Default::default()
        };
        let mut cmd = Command::new("grok");
        let access: super::launcher::access::Access =
            serde_json::from_value(json!({"host":"grok","mode":"acceptEdits","dirs":["/lib"]}))?;
        access.apply("grok", true, &mut cmd)?;
        task.grok_command(&mut cmd, previous, &mut stream::Stream::default(), &access)?;
        let argv = cmd
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            argv.iter().filter(|s| matches!(**s, "-r" | "-s")).count(),
            1
        );
        assert!(argv.windows(2).any(|p| p == ["--deny", grok::DENY]));
        assert!(
            argv.windows(2)
                .any(|p| p == ["--permission-mode", "acceptEdits"])
        );
        assert!(argv.windows(2).any(|p| p == ["-m", grok::FIXED]));
        // Grok refuses folders together with -r.
        assert_eq!(
            argv.windows(2).any(|p| p == ["--add-dir", "/lib"]),
            flag == "-s"
        );
        assert!(argv.contains(&"-p"));
        let selected = argv.windows(2).find(|p| p[0] == flag).unwrap()[1];
        assert!(grok::valid(selected));
        assert_eq!(selected == id, flag == "-r");
        assert!(!argv.contains(&prompt) && !argv.contains(&"--effort"));
    }
    Ok(())
}
