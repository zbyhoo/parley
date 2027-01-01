//! A session-scoped team. Only the coordinator has a terminal. The stdio MCP
//! server owns all workers for exactly one coordinator.
mod agent;
mod config;
mod db;
mod diagnostics;
mod events;
mod guard;
mod help;
mod hooks;
mod journal;
mod launcher;
mod manager;
mod mcp;
mod memory;
pub(crate) mod monitor;
mod notify;
mod pane;
mod project;
pub(crate) mod quota;
mod requests;
mod rex_tab;
mod route;
mod session;
mod stats;
mod status;
mod stream;
mod topic;
mod usage;
mod wake;
use usage::Usage;

use agent::Task;
use anyhow::{Context, Result, bail, ensure};
use manager::{Job, Team};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub(super) use launcher::run;

pub(super) const STABLE_EXE_ENV: &str = "PARLEY_STABLE_EXE";
pub(super) const CANONICAL_EXE_ENV: &str = "PARLEY_CANONICAL_EXE";

// Integration tests run the normal binary, including children with a cleared environment.
fn test_marker(home: &Path) -> Option<PathBuf> {
    let marker = home.join(".parley-test-no-notifications");
    (home.is_absolute() && marker.is_dir()).then_some(marker)
}

/// Stable path (e.g. `/opt/homebrew/bin/parley`) and, when it is a symlink,
/// its canonical target captured before an upgrade can unlink the symlink.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExePaths {
    pub stable: PathBuf,
    pub canonical: Option<PathBuf>,
}

impl ExePaths {
    #[cfg(test)]
    pub fn from_stable(stable: PathBuf) -> Self {
        let canonical = std::fs::canonicalize(&stable)
            .ok()
            .filter(|resolved| resolved != &stable);
        Self { stable, canonical }
    }

    /// Discover `(stable, canonical)` on both macOS and Linux. On macOS
    /// `current_exe()` keeps the symlink path; on Linux `/proc/self/exe` is
    /// already resolved, so check `argv[0]` or `PATH` and verify it points to
    /// the exact same file. Also accepts verified `(PARLEY_STABLE_EXE,
    /// PARLEY_CANONICAL_EXE)` passed to child processes started via the
    /// canonical Cellar path so helpers survive `brew cleanup`.
    #[cfg(test)]
    pub fn discover(
        current_exe: PathBuf,
        argv0: Option<&std::ffi::OsStr>,
        path_env: Option<&std::ffi::OsStr>,
        cwd: Option<&Path>,
    ) -> Self {
        Self::discover_with_env(current_exe, argv0, path_env, cwd, None, None)
    }

    pub fn discover_with_env(
        current_exe: PathBuf,
        argv0: Option<&std::ffi::OsStr>,
        path_env: Option<&std::ffi::OsStr>,
        cwd: Option<&Path>,
        stable_env: Option<&std::ffi::OsStr>,
        canonical_env: Option<&std::ffi::OsStr>,
    ) -> Self {
        let resolved = std::fs::canonicalize(&current_exe).unwrap_or_else(|_| current_exe.clone());
        if current_exe != resolved {
            return Self {
                stable: current_exe,
                canonical: Some(resolved),
            };
        }
        if let Some(candidate) = find_argv0(argv0, path_env, cwd)
            && candidate != resolved
            && same_file(&candidate, &resolved)
        {
            return Self {
                stable: candidate,
                canonical: Some(resolved),
            };
        }
        if let (Some(stable_raw), Some(canonical_raw)) = (stable_env, canonical_env) {
            let stable = PathBuf::from(stable_raw);
            let canonical = PathBuf::from(canonical_raw);
            let clean = |p: &Path| {
                p.is_absolute()
                    && p.to_str()
                        .is_some_and(|s| !s.is_empty() && !s.chars().any(char::is_control))
            };
            let matches_self = canonical == resolved || same_file(&canonical, &resolved);
            let valid_stable = stable != resolved
                && (same_file(&stable, &resolved)
                    || (stable.file_name().is_some()
                        && stable.file_name() == resolved.file_name()
                        && (!stable.exists()
                            || stable
                                .symlink_metadata()
                                .is_ok_and(|m| m.file_type().is_symlink()))));
            if clean(&stable) && clean(&canonical) && matches_self && valid_stable {
                return Self {
                    stable,
                    canonical: Some(resolved),
                };
            }
        }
        Self {
            stable: current_exe,
            canonical: None,
        }
    }

    /// Prefer the canonical binary that launched this session while executable,
    /// falling back to the stable symlink (e.g. after `brew cleanup`).
    pub fn preferred(&self) -> &Path {
        if let Some(canonical) = self.canonical.as_deref()
            && is_executable(canonical)
        {
            canonical
        } else if is_executable(&self.stable) {
            &self.stable
        } else {
            self.canonical.as_deref().unwrap_or(&self.stable)
        }
    }

    /// Program and arguments for an exec-based launcher (MCP server). Ordinary
    /// non-symlink installs keep the direct executable and arguments unchanged;
    /// symlink installs use `/bin/sh -c` to export both verified paths and
    /// prefer the canonical binary of this session, falling back to the stable
    /// symlink after cleanup.
    pub fn exec_command(&self, args: &[&str]) -> Result<(String, Vec<String>)> {
        if let Some(canonical) = &self.canonical {
            let canonical_q = sh_quote(canonical)?;
            let stable_q = sh_quote(&self.stable)?;
            let script = format!(
                "export {STABLE_EXE_ENV}={stable_q} {CANONICAL_EXE_ENV}={canonical_q}; if [ -x {canonical_q} ]; then exec {canonical_q} \"$@\"; elif [ -x {stable_q} ]; then exec {stable_q} \"$@\"; else echo 'parley: executable not found' >&2; exit 127; fi"
            );
            let mut full = Vec::with_capacity(args.len() + 3);
            full.push("-c".into());
            full.push(script);
            full.push("parley".into());
            full.extend(args.iter().map(|s| (*s).to_owned()));
            Ok(("/bin/sh".into(), full))
        } else {
            let path = self
                .stable
                .to_str()
                .context("non UTF-8 executable path")?
                .to_owned();
            Ok((path, args.iter().map(|s| (*s).to_owned()).collect()))
        }
    }
}

fn find_argv0(
    argv0: Option<&std::ffi::OsStr>,
    path_env: Option<&std::ffi::OsStr>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let argv0 = argv0.filter(|s| !s.is_empty())?;
    let bytes = argv0.as_bytes();
    let abs = |p: PathBuf| -> Option<PathBuf> {
        if p.is_absolute() {
            Some(p)
        } else {
            cwd.map(|d| d.join(p))
        }
    };
    if bytes.contains(&b'/') {
        return abs(PathBuf::from(argv0)).filter(|p| is_executable(p));
    }
    let path_env = path_env?;
    std::env::split_paths(path_env)
        .filter_map(|dir| {
            let full = if dir.as_os_str().is_empty() {
                cwd?.join(argv0)
            } else {
                abs(dir.join(argv0))?
            };
            is_executable(&full).then_some(full)
        })
        .next()
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(ma) = std::fs::metadata(a) else {
        return false;
    };
    let Ok(mb) = std::fs::metadata(b) else {
        return false;
    };
    (ma.dev(), ma.ino()) == (mb.dev(), mb.ino())
}

pub(super) fn sh_quote(path: &Path) -> Result<String> {
    let raw = path.to_str().context("non UTF-8 executable path")?;
    ensure!(
        !raw.chars().any(char::is_control),
        "invalid executable path"
    );
    Ok(format!("'{}'", raw.replace('\'', "'\"'\"'")))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(cpath) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    path.is_file() && unsafe { libc::access(cpath.as_ptr(), libc::X_OK) == 0 }
}

static SELF_EXE: OnceLock<ExePaths> = OnceLock::new();

pub(super) fn exe_paths() -> Result<ExePaths> {
    if let Some(paths) = SELF_EXE.get() {
        return Ok(paths.clone());
    }
    let argv0 = std::env::args_os().next();
    let path_env = std::env::var_os("PATH");
    let cwd = std::env::current_dir().ok();
    let stable_env = std::env::var_os(STABLE_EXE_ENV);
    let canonical_env = std::env::var_os(CANONICAL_EXE_ENV);
    let paths = ExePaths::discover_with_env(
        std::env::current_exe()?,
        argv0.as_deref(),
        path_env.as_deref(),
        cwd.as_deref(),
        stable_env.as_deref(),
        canonical_env.as_deref(),
    );
    Ok(SELF_EXE.get_or_init(|| paths).clone())
}

pub(super) fn current_exe() -> Result<PathBuf> {
    Ok(exe_paths()?.preferred().to_path_buf())
}

// Coordinator hook options may contain private CLI settings. Neither
// workers nor background quota and catalog probes need this channel.
fn strip_hook_env(cmd: &mut std::process::Command) {
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"PARLEY_HOOK_") {
            cmd.env_remove(key);
        }
    }
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name != "all"
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "invalid name (use ASCII letters, digits, dot, underscore or hyphen)"
    );
    Ok(())
}

struct Worker {
    plain: bool,
    spawn_ms: u128,
    stream: stream::Stream,
    child: Child,
    background: bool,
    interrupt_codex: bool,
    // Ends the group if this process dies before it can stop the agent.
    _guard: Option<guard::Guard>,
    out: File,
    err: File,
    started: Instant,
}

impl Worker {
    // The unreaped leader reserves the group ID. Never signal it after wait.
    fn stop_group(&mut self) {
        if std::mem::take(&mut self.background) {
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
        }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        if !self.background {
            return self.child.try_wait();
        }
        let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id() as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == -1 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok(None);
            }
            if err.raw_os_error() == Some(libc::ECHILD) {
                self.background = false;
            }
            return Err(err);
        }
        if unsafe { info.si_pid() } == 0 {
            return Ok(None);
        }
        self.stop_group();
        self.child.wait().map(Some)
    }

    // Codex owns stdio MCP servers in separate process groups. Interrupt
    // every leader before waiting so they can clean up concurrently.
    fn stop_all<'a>(workers: impl IntoIterator<Item = &'a mut Self>) {
        let mut waiting = Vec::new();
        for w in workers {
            if w.background
                && w.interrupt_codex
                && matches!(w.try_wait(), Ok(None))
                && unsafe { libc::kill(w.child.id() as i32, libc::SIGINT) } == 0
            {
                waiting.push(w);
            } else {
                w.stop_group();
            }
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while !waiting.is_empty() && Instant::now() < deadline {
            waiting.retain_mut(|w| match w.try_wait() {
                Ok(None) => true,
                _ => {
                    w.stop_group();
                    false
                }
            });
            if !waiting.is_empty() {
                std::thread::sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(10)),
                );
            }
        }
        for w in waiting {
            w.stop_group();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.background {
            Self::stop_all([&mut *self]);
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn output(mut file: &File) -> Result<String> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

fn push_carry_denied(list: &mut Vec<String>, action: &str) {
    if action == stream::MORE_DENIED {
        if !list.iter().any(|a| a == stream::MORE_DENIED) {
            list.push(stream::MORE_DENIED.into());
        }
        return;
    }
    if list.iter().any(|a| a == action) {
        return;
    }
    let has_more = list.last().is_some_and(|a| a == stream::MORE_DENIED);
    let real_len = list.len() - usize::from(has_more);
    if real_len < stream::MAX_DENIED {
        if has_more {
            list.insert(real_len, action.to_owned());
        } else {
            list.push(action.to_owned());
        }
    } else if !has_more {
        list.push(stream::MORE_DENIED.into());
    }
}

impl Job {
    fn add_usage(&self, result: &mut Value) {
        result["group"] = json!(self.profile.group);
        result["usage"] = json!(self.usage());
        result["turn_usage"] = json!(self.turn_usage());
    }

    fn selection_info(&self) -> Value {
        let mut info = self.info.clone();
        if self.needs_choice() {
            info["choice_required"] = json!(true);
            info["note"] = json!("wymaga wyboru modelu");
        }
        info
    }

    pub(super) fn running_ms(&self) -> u64 {
        self.running.as_ref().map_or(0, |w| {
            let started = self.recovery_started.unwrap_or(w.started);
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
        })
    }

    fn status(&self) -> Value {
        let mut info = self.selection_info();
        info["activity"] = json!(self.activity.current());
        info["session_id"] = json!(self.session_id);
        self.add_usage(&mut info);
        if let Some(model) = &self.activity.model {
            info["reported_model"] = json!(model);
            if info["model"].is_null() {
                info["model"] = json!(model);
            }
        }
        if let Some(effort) = &self.activity.effort {
            info["reported_effort"] = json!(effort);
            if info["effort"].is_null() {
                info["effort"] = json!(effort);
            }
        }
        if info["effort_supported"] == false {
            info["effort_label"] = json!("brak");
        }
        info
    }

    fn finish(&mut self, status: &str, result: String) {
        self.running = None;
        self.recovery_session = None;
        self.recovery_session_seen = false;
        if !self.profile.persistent {
            self.session_usage = None;
        }
        self.info["status"] = json!(status);
        self.activity.finish(status, &result);
        self.result = result;
    }

    fn poll(&mut self) -> Result<()> {
        let Some(w) = &mut self.running else {
            return Ok(());
        };
        let exit = w
            .try_wait()
            .inspect_err(|_| self.info["code"] = json!("worker_error"))?;
        if w.plain {
            self.denied = false;
            self.info["denied"] = json!(false);
            if exit.is_some() {
                w.stream.answer =
                    output(&w.out).inspect_err(|_| self.info["code"] = json!("worker_error"))?;
            }
        } else {
            // Sample on every poll so a sleeping host does not count as silence.
            self.activity.trace.silent();
            w.stream
                .read_from(
                    &w.out,
                    exit.is_some(),
                    &mut self.activity,
                    Some(&self.profile.backend),
                )
                .inspect_err(|_| self.info["code"] = json!("stream_error"))?;
            if exit.is_some() && self.profile.backend == "codex" {
                w.stream.codex_stderr(&w.err, &mut self.activity);
            }
            if w.stream.denied {
                self.denied = true;
                for action in &w.stream.denied_actions {
                    push_carry_denied(&mut self.carry_denied, action);
                }
                if self.carry_denied.is_empty()
                    && let Some(action) = &w.stream.denied_action
                {
                    push_carry_denied(&mut self.carry_denied, action);
                }
            }
            if self.info.get("denied").is_none() || self.info["denied"] != json!(self.denied) {
                self.info["denied"] = json!(self.denied);
            }
            if let Some(action) = self.carry_denied.first() {
                self.info["denied_action"] = json!(action);
                self.info["denied_actions"] = json!(self.carry_denied);
            } else if !self.denied {
                let info = self.info.as_object_mut().unwrap();
                info.remove("denied_action");
                info.remove("denied_actions");
            }
            if self.profile.persistent {
                if let Some(id) = w.stream.session.take() {
                    let valid = !w.stream.changed_session && session::valid_id(&id);
                    let resumed = self.session_id.as_ref().is_none_or(|old| old == &id);
                    if !valid || !resumed {
                        self.info["code"] =
                            json!(w.stream.limit_code.unwrap_or("session_mismatch"));
                        ensure!(valid, "invalid session ID from CLI");
                        bail!("CLI opened a different session instead of resuming the saved one");
                    }
                    self.session_id = Some(id);
                }
            } else if let Some(expected) = self.recovery_session.as_deref()
                && let Some(id) = w.stream.session.take()
            {
                let valid = !w.stream.changed_session && session::valid_id(&id);
                let resumed = expected == id;
                if !valid || !resumed {
                    self.info["code"] = json!(w.stream.limit_code.unwrap_or("session_mismatch"));
                    ensure!(valid, "invalid session ID from CLI");
                    bail!("CLI opened a different session instead of resuming the saved one");
                }
                self.recovery_session_seen = true;
            }
            if self.session_id.is_some() {
                self.session_usage = w.stream.meter.session_usage;
            }
        }
        if let Some(exit) = exit {
            self.info["exit_code"] = json!(exit.code());
            let codex = self.profile.backend == "codex";
            if !w.plain {
                w.stream.check_exit(&self.profile.backend, exit.success());
            }
            if codex && !w.stream.completed && w.stream.error.is_empty() {
                w.stream.error = "Codex stream ended without turn.completed".into();
            }
            if exit.success()
                && !w.plain
                && ((self.profile.persistent && self.session_id.is_none())
                    || (self.recovery_session.is_some() && !self.recovery_session_seen))
                && w.stream.limit_code.is_none()
                && !w.stream.terminal_denial
                && w.stream.error.is_empty()
                && !w.stream.answer.is_empty()
            {
                self.info["code"] = json!("session_mismatch");
                bail!("CLI did not report a session ID. Cannot guarantee conversation continuity.");
            }
            let answer = std::mem::take(&mut w.stream.answer);
            let text = answer.trim();
            if w.stream.limit_code.is_some() {
                self.info["limit"] = json!(true);
            } else {
                self.info.as_object_mut().unwrap().remove("limit");
            }
            let max_ask_retries = if self.mode.0 == "ask" { 1 } else { 2 };
            let agy_session =
                if self.profile.backend == "agy" && !w.plain && !w.stream.changed_session {
                    if self.profile.persistent {
                        self.session_id.clone()
                    } else if self.recovery_session.is_some() {
                        self.recovery_session_seen
                            .then(|| self.recovery_session.clone())
                            .flatten()
                    } else {
                        w.stream.session.take().filter(|id| session::valid_id(id))
                    }
                } else {
                    None
                };
            if self.profile.backend == "agy"
                && !w.plain
                && exit.success()
                && w.stream.agy_ask_abort
                && w.stream.error.is_empty()
                && w.stream.limit_code.is_none()
                && text.is_empty()
                && self.ask_retries < max_ask_retries
                && let Some(session) = agy_session
            {
                self.session_usage = w.stream.meter.session_usage;
                let actions = if w.stream.denied_actions.is_empty() {
                    w.stream.denied_action.clone().into_iter().collect()
                } else {
                    std::mem::take(&mut w.stream.denied_actions)
                };
                self.agy_recovery = Some(manager::AgyRecovery {
                    session,
                    actions,
                    previous_access: self.access,
                    previous_mode: self.mode,
                    previous_auto_sandbox: self.turn_auto_sandbox,
                    previous_approval: self.turn_approval.clone(),
                });
                self.running = None;
                self.activity.note("wznawia po odmowie");
                return Ok(());
            }
            if !self.profile.persistent {
                self.session_usage = None;
                self.recovery_session = None;
                self.recovery_session_seen = false;
            }
            if exit.success()
                && w.stream.error.is_empty()
                && !text.is_empty()
                && w.stream.limit_code.is_none()
                && !w.stream.terminal_denial
            {
                self.info["code"] = json!("completed");
                self.finish("done", text.to_owned());
            } else {
                self.info["code"] = json!(w.stream.limit_code.unwrap_or_else(|| {
                    if w.stream.terminal_denial {
                        "permission_denied"
                    } else if !exit.success() {
                        "exit_nonzero"
                    } else if !w.stream.error.is_empty() {
                        "stream_error"
                    } else {
                        "empty_result"
                    }
                }));
                let mut reason = if w.stream.terminal_denial && w.stream.limit_code.is_none() {
                    "CLI denied permission".to_owned()
                } else {
                    std::mem::take(&mut w.stream.error)
                };

                if w.plain && reason.is_empty() {
                    reason = diagnostics::adapter_stderr(&w.err).unwrap_or_default();
                } else if !w.plain
                    && let Some(detail) = diagnostics::stderr(&w.err)
                    && !reason.contains(&detail)
                {
                    if !reason.is_empty() {
                        reason.push_str(": ");
                    }
                    reason.push_str(&detail);
                }
                if reason.is_empty() {
                    reason = if w.stream.limit_code == Some("output_limit") {
                        "output limit reached"
                    } else {
                        "no final answer in agent stream"
                    }
                    .into();
                }
                // Pi JSON mode can return exit code zero even on model errors.
                if !exit.success() {
                    reason = format!("{exit}: {reason}");
                }
                let partial = codex || w.stream.limit_code == Some("output_limit");
                self.finish("failed", reason);
                // Keep the partial reply in wait, outside the activity/error label.
                if partial && !text.is_empty() {
                    self.result.push_str(&format!("\nPartial answer:\n{text}"));
                }
            }
        }
        Ok(())
    }
}

fn demo(model: Option<String>, effort: Option<String>) -> Result<()> {
    let model = model.or_else(agent::pi_default).context(
        "Podaj model Pi: parley demo MODEL [EFFORT] lub ustaw defaultModel dla lmstudio w Pi",
    )?;
    let mut team = Team::new("Demo · Pi")?;
    team.background = false;
    team.coordinator = "demo".into();
    for (name, task) in [
        (
            "review",
            "Znajdź błąd w kodzie Rust: fn first(xs: &[u8]) -> u8 { xs[0] }. Podaj krótką poprawkę.",
        ),
        (
            "tests",
            "Zaproponuj dwa testy dla funkcji Rust zwracającej pierwszy element &[u8] jako Option<u8>.",
        ),
    ] {
        let req = Task {
            name: name.into(),
            backend: "pi".into(),
            role: Some(
                if name == "review" {
                    "Analiza kodu"
                } else {
                    "Projektowanie testów"
                }
                .into(),
            ),
            task: Some(task.into()),
            model: Some(model.clone()),
            demo: true,
            effort: effort.clone(),
            ..Default::default()
        };
        let info = team.add_prepared(vec![req])?.remove(0);
        println!(
            "[{name}] Pi · {} · {} · start",
            info["model"].as_str().unwrap_or("nieustalony"),
            info["effort"]
                .as_str()
                .or(info["effort_label"].as_str())
                .unwrap_or("nieustalony")
        );
    }
    report(team).context("Check Pi and LM Studio")
}

fn report(mut team: Team) -> Result<()> {
    // Surface the first answer or error without waiting for the slower worker.
    let mut printed = vec![false; team.jobs.len()];
    loop {
        team.poll()?;
        for (job, sent) in team.jobs.iter().zip(&mut printed) {
            if *sent || job.running.is_some() {
                continue;
            }
            *sent = true;
            println!(
                "\n[{}] {}\n{}",
                job.info["name"].as_str().unwrap_or_default(),
                job.info["status"].as_str().unwrap_or_default(),
                job.result
                    .chars()
                    .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                    .collect::<String>()
            );
        }
        if printed.iter().all(|done| *done) {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    // Leave the final status visible during one monitor refresh.
    if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        std::thread::sleep(Duration::from_millis(160));
    }
    ensure!(
        team.jobs.iter().all(|j| j.info["status"] == "done"),
        "one or more workers failed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn job_usage_counts_prior_and_current_turn_once() {
        let mut job = Job::new(Task::default());
        job.prior_usage = Some(Usage {
            total: 140,
            ..Usage::default()
        });
        job.activity.usage = Some(Usage {
            total: 17,
            ..Usage::default()
        });
        job.session_usage = Some(serde_json::from_value(json!({"total":999})).unwrap());
        let result = job.status();
        assert_eq!(result["usage"]["total"], 157);
        assert_eq!(result["turn_usage"]["total"], 17);
        assert!(result.get("session_usage").is_none());
    }

    #[test]
    fn a_running_session_survives_days_without_output() {
        let out = tempfile::tempfile().unwrap();
        let child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(out.try_clone().unwrap())
            .spawn()
            .unwrap();
        let mut job = Job::new(Task::default());
        job.info["status"] = json!("running");
        job.running = Some(Worker {
            plain: true,
            spawn_ms: 0,
            stream: stream::Stream::default(),
            child,
            background: false,
            interrupt_codex: false,
            _guard: None,
            out,
            err: tempfile::tempfile().unwrap(),
            started: Instant::now() - Duration::from_secs(3 * 86400),
        });
        job.poll().unwrap();
        assert_eq!(job.info["status"], "running");
        let worker = job.running.as_mut().unwrap();
        use std::io::Write;
        worker
            .child
            .stdin
            .take()
            .unwrap()
            .write_all(b"finished")
            .unwrap();
        worker.child.wait().unwrap();
        job.poll().unwrap();
        assert_eq!(job.result, "finished");
    }

    #[test]
    fn push_carry_denied_preserves_more_refused_tools_marker() {
        // Case 1: Stream already hit MAX_DENIED and appended MORE_DENIED (9 items).
        let mut carried = Vec::new();
        for i in 1..=stream::MAX_DENIED {
            push_carry_denied(&mut carried, &format!("tool_{i}"));
        }
        push_carry_denied(&mut carried, stream::MORE_DENIED);
        assert_eq!(carried.len(), stream::MAX_DENIED + 1);
        assert_eq!(
            carried.last().map(String::as_str),
            Some(stream::MORE_DENIED)
        );

        // Additional duplicates or extra tools never duplicate the marker or exceed cap.
        push_carry_denied(&mut carried, "tool_1");
        push_carry_denied(&mut carried, "tool_extra");
        push_carry_denied(&mut carried, stream::MORE_DENIED);
        assert_eq!(carried.len(), stream::MAX_DENIED + 1);
        assert_eq!(
            carried
                .iter()
                .filter(|a| a.as_str() == stream::MORE_DENIED)
                .count(),
            1
        );

        // Case 2: Two recovery attempts together exceed MAX_DENIED distinct tools.
        let mut across = Vec::new();
        for i in 1..=5 {
            push_carry_denied(&mut across, &format!("a_{i}"));
        }
        for i in 1..=4 {
            push_carry_denied(&mut across, &format!("b_{i}"));
        }
        assert_eq!(across.len(), stream::MAX_DENIED + 1);
        assert_eq!(across.last().map(String::as_str), Some(stream::MORE_DENIED));
        assert!(!across.contains(&"b_4".to_owned()));
    }
}
