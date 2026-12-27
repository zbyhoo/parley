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
    let (_, level) = model.strip_prefix("gemini-")?.rsplit_once('-')?;
    matches!(level, "none" | "low" | "medium" | "high" | "xhigh" | "max").then_some(level)
}

fn remember() -> bool {
    true
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Task {
    pub name: String,
    pub role: Option<String>,
    #[serde(alias = "cli")]
    pub backend: String,
    pub model: Option<String>,
    pub effort: Option<String>,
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
    pub fn writable(&self) -> bool {
        self.permissions == Permissions::WorkspaceWrite
    }
    pub fn validate(&mut self, reg: &Registry) -> Result<()> {
        super::validate_name(&self.name)?;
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
        let backend = &mut self.backend;
        if backend == "antigravity" {
            *backend = "agy".into();
        }
        ensure!(self.name != "coordinator", "reserved name");
        if self.parent.as_deref() == Some("coordinator") {
            self.parent = None;
        }
        let custom = reg.get(backend.as_str());
        match backend.as_str() {
            "pi" => {
                if self.model.is_none() {
                    self.model = pi_default();
                }
                ensure!(
                    self.model.is_some(),
                    "specify a local Pi model or set defaultProvider=lmstudio and defaultModel in Pi"
                );
            }
            "codex" => {}
            "claude" => {
                if self.model.as_deref() == Some("opus-5.6") {
                    self.model = Some("claude-opus-5-6".into());
                }
            }
            "agy" => {
                // Neon encodes its thinking level in the model identifier.
                if let Some(model) = &self.model {
                    let level = match model.as_str() {
                        "neon" | "gemini-4-neon" => Some(self.effort.as_deref().unwrap_or("high")),
                        _ => model.strip_prefix("gemini-4-neon-"),
                    };
                    if let Some(level) = level {
                        ensure!(
                            matches!(level, "low" | "medium" | "high" | "xhigh"),
                            "Neon effort must be low, medium, high or xhigh"
                        );
                        ensure!(
                            self.effort.as_deref().is_none_or(|v| v == level),
                            "conflicting Neon model and effort"
                        );
                        let id = format!("gemini-4-neon-{level}");
                        self.effort = Some(level.to_owned());
                        self.model = Some(id);
                    } else if self.effort.is_none() {
                        self.effort = agy_effort(model).map(str::to_owned);
                    }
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
        if let Some(adapter) = custom {
            if let Some(level) = &self.effort {
                ensure!(
                    !level.is_empty()
                        && !level.starts_with('-')
                        && level
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
                    "invalid effort"
                );
            }
            adapter.command(self)?;
        } else if let Some(level) = self.effort.as_deref() {
            ensure!(
                matches!(level, "low" | "medium" | "high" | "xhigh" | "max")
                    || matches!(
                        (backend.as_str(), level),
                        ("pi", "off" | "minimal")
                            | ("agy", "none")
                            | ("codex", "minimal" | "none" | "ultra")
                    ),
                "invalid effort for {backend}"
            );
        }
        Ok(())
    }

    fn command(&self, prompt: &str, reg: &Registry, session: Option<&str>) -> Result<Command> {
        let backend = self.backend.as_str();
        let mut cmd = Command::new(backend);
        let mut input = tempfile::tempfile()?;
        let write = self.writable();
        if let Some(adapter) = reg.get(backend) {
            cmd = adapter.command(self)?;
            input.write_all(prompt.as_bytes())?;
            input.rewind()?;
            cmd.stdin(input);
            return Ok(cmd);
        }
        match backend {
            "pi" => {
                cmd.args([
                    "--mode",
                    "json",
                    "--offline",
                    "--no-extensions",
                    "--no-mcp",
                    "--no-skills",
                    "--no-context-files",
                    "--no-prompt-templates",
                    "--no-approve",
                    "--tools",
                    if write {
                        "read,grep,find,ls,edit,write"
                    } else {
                        "read,grep,find,ls"
                    },
                    "--provider",
                    "lmstudio",
                ]);
            }
            "codex" => {
                cmd.args([
                    "--no-daemon",
                    "exec",
                    "--json",
                    // --no-subagents is rejected by codex exec resume.
                    "--disable",
                    "multi_agent",
                    "--disable",
                    "multi_agent_v2",
                    "--sandbox",
                    if write {
                        "workspace-write"
                    } else {
                        "read-only"
                    },
                    "--skip-git-repo-check",
                ]);
            }
            "claude" => {
                cmd.args([
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--include-partial-messages",
                    "--strict-mcp-config",
                    "--safe-mode",
                    "--restricted",
                    "--disable-slash-commands",
                    "--permission-mode",
                    if write { "acceptEdits" } else { "dontAsk" },
                    "--tools",
                    if write {
                        "Read,Grep,Glob,Edit,Write"
                    } else {
                        "Read,Grep,Glob"
                    },
                ]);
            }
            "agy" => {
                let mut deny = vec![
                    "command(*)",
                    "mcp(*)",
                    "read_url(*)",
                    "execute_url(*)",
                    "download_url(*)",
                ];
                if !write {
                    deny.extend(["write_file(*)", "edit_file(*)"]);
                }
                let settings = json!({"permissions":{"deny":deny}}).to_string();
                cmd.args([
                    "--no-server",
                    "--sandbox",
                    "--mode",
                    if write { "accept-edits" } else { "plan" },
                    "--settings",
                    &settings,
                    "--disable-slash-commands",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                ]);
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
    ) -> Result<Worker> {
        let mut cmd = self.command(prompt, reg, session)?;
        let out = tempfile::tempfile()?;
        let err = tempfile::tempfile()?;
        if background {
            cmd.process_group(0);
        }
        super::service::inherit_slot(&mut cmd);
        let launching = Instant::now();
        let child = cmd
            .env("PARLEY_WORKER", "1")
            .env_remove("PARLEY_DIR")
            .env_remove("PARLEY_SELF")
            .env_remove("PARLEY_LAUNCH")
            .env_remove("PARLEY_RUN")
            .env_remove("PARLEY_PROJECT")
            .stdout(out.try_clone()?)
            .stderr(err.try_clone()?)
            .spawn()
            .with_context(|| format!("starting {}", self.backend))?;
        Ok(Worker {
            stream: stream::Stream::default(),
            child,
            background,
            out,
            err,
            started: Instant::now(),
            spawn_ms: launching.elapsed().as_millis(),
            plain: reg.contains_key(&self.backend),
        })
    }
}
