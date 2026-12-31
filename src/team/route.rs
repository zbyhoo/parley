//! One terminal can host several native chats. Only a hook launched directly
//! by that terminal can move the binding. MCP and hooks read the same atomic
//! snapshot. Never infer a switch from a prompt or a model-supplied argument.
use super::{journal, launcher, monitor, session};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub(super) const KEY: &str = "PARLEY_HOOK_ROUTE";
pub(super) const HEARTBEAT_INTERVAL_MS: u64 = 2_000;
pub(super) const HEARTBEAT_STALE_MS: u64 = 6_000;
pub(super) const CONTINUE_REASON: &str = "Agents are working. Call wait() now.";
pub(super) const MAX_FORCED_CONTINUATIONS: u32 = 2;
/// Wait for Claude's synchronous Stop handler (timeout=2 s) plus margin before
/// treating an unanswered Stop as a real end-of-turn timeout.
const SYNC_STOP_WAIT: Duration = Duration::from_millis(2_500);
const STALE_RECHECK_DELAY: Duration = Duration::from_millis(150);

fn turn_id_hash(input: &serde_json::Value) -> Option<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let raw = input["turn_id"]
        .as_str()
        .or(input["prompt_id"].as_str())
        .filter(|s| !s.is_empty())?;
    let mut h = DefaultHasher::new();
    raw.hash(&mut h);
    Some(h.finish())
}

/// Per-turn state tracked atomically in `.route` for synchronous Stop/BeforeSettle
/// decisions and Claude's dual (sync + asyncRewake) Stop handlers.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Turn {
    /// Incremented only on real user messages (and chat switches / non-compact SessionStart).
    /// Used to expire `yield_turn` and reset adaptive `wait` timeouts.
    #[serde(default)]
    pub user_gen: u64,
    /// Incremented on every turn start (including wake signals).
    #[serde(default)]
    pub turn_gen: u64,
    /// Hash of the active turn's `turn_id`/`prompt_id`, if reported by the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn_id: Option<u64>,
    /// Turn generation ended by user interrupt, provider error or abort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_gen: Option<u64>,
    /// Consecutive forced continuations without a finished `wait` in between.
    #[serde(default)]
    pub forced: u32,
    /// `Activity.waits` snapshot when `forced` was last updated.
    #[serde(default)]
    pub forced_waits: u64,
    /// Turn generation whose Stop side effects (memory::finish, idle presence) already ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalized_gen: Option<u64>,
    /// Number of synchronous Stop evaluations completed in the current `turn_gen`.
    #[serde(default)]
    pub sync_count: u32,
    /// Number of asyncRewake Stop handlers claimed in the current `turn_gen`.
    #[serde(default)]
    pub async_count: u32,
    /// Whether the most recent synchronous Stop in this `turn_gen` forced continuation.
    #[serde(default)]
    pub last_sync_continue: bool,
    /// One-shot expectation for Codex's synthetic UserPromptSubmit after Stop block.
    #[serde(default)]
    pub expect_continuation: bool,
    /// When the asyncRewake handler ended this turn because the synchronous one
    /// ran out of time. A synchronous Stop that started earlier must not continue it.
    #[serde(default)]
    pub timed_out_ms: u64,
}

impl Turn {
    fn initial() -> Self {
        Self {
            user_gen: 1,
            turn_gen: 1,
            ..Self::default()
        }
    }

    fn advance(&mut self, real_user: bool, turn_id: Option<u64>) {
        self.turn_gen = self.turn_gen.saturating_add(1).max(1);
        if real_user {
            self.user_gen = self.user_gen.saturating_add(1).max(1);
        }
        self.active_turn_id = turn_id;
        self.forced = 0;
        self.sync_count = 0;
        self.async_count = 0;
        self.last_sync_continue = false;
        self.expect_continuation = false;
        self.timed_out_ms = 0;
    }

    fn is_stale_turn(&self, input: &serde_json::Value) -> bool {
        matches!(
            (self.active_turn_id, turn_id_hash(input)),
            (Some(current), Some(incoming)) if incoming != current
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StopDecision {
    Continue,
    End(&'static str),
}

pub(super) enum SyncStop {
    Foreign,
    Continue,
    End {
        id: String,
        unavailable: bool,
        finalize: bool,
    },
}

pub(super) enum AsyncStop {
    Skip,
    Wake {
        id: String,
        unavailable: bool,
        finalize: bool,
    },
}

/// One shared decision for keeping the manager's turn open while agents work.
/// Active only as a fallback when reliable post-turn wake is unavailable
/// (non-interactive `-p`, older Claude, or `--private`).
pub(super) fn should_continue(
    route: &Route,
    activity: Option<&Activity>,
    team_id: &str,
    native: &str,
    aborted: bool,
    now: u64,
) -> StopDecision {
    if route.wake {
        return StopDecision::End("wake_enabled");
    }
    if aborted {
        return StopDecision::End("aborted");
    }
    if route.turn.ended_gen == Some(route.turn.turn_gen) {
        return StopDecision::End("interrupted");
    }
    if route.pending {
        return StopDecision::End("pending");
    }
    if route.current.unavailable.is_some() {
        return StopDecision::End("unavailable");
    }
    if route.current.id != team_id {
        return StopDecision::End("other_team");
    }
    if !route.current.native.is_empty() && route.current.native != native {
        return StopDecision::End("other_chat");
    }
    let Some(activity) = activity else {
        return StopDecision::End("no_activity");
    };
    if route
        .server
        .is_some_and(|pid| pid != activity.pid && monitor::process::parent(pid).is_some())
    {
        return StopDecision::End("old_server");
    }
    if !activity.alive() {
        return StopDecision::End("dead_server");
    }
    if activity.heartbeat_ms == 0 || now.saturating_sub(activity.heartbeat_ms) > HEARTBEAT_STALE_MS
    {
        return StopDecision::End("stale_heartbeat");
    }
    if activity.asked {
        return StopDecision::End("asked");
    }
    if !activity.busy {
        return StopDecision::End("idle");
    }
    if activity.yielded.is_some() && activity.yielded_gen == route.turn.user_gen {
        return StopDecision::End("yielded");
    }
    let effective_forced = if activity.waits != route.turn.forced_waits {
        0
    } else {
        route.turn.forced
    };
    if effective_forced >= MAX_FORCED_CONTINUATIONS {
        return StopDecision::End("ignored");
    }
    StopDecision::Continue
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Chat {
    pub native: String,
    pub id: String,
    /// Why this window cannot open the team of this chat.
    pub unavailable: Option<String>,
    /// Its agents still worked when the window left this chat, and their end
    /// has not been announced. It is a part of the end of all work.
    #[serde(default)]
    pub left: bool,
    /// Turns that ended with a question already announced by this window.
    #[serde(default)]
    pub told: Vec<u64>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Route {
    host: String,
    pid: u32,
    /// The process that starts our hooks and MCP. It can be a descendant of
    /// pid, e.g. when Node starts the real CLI.
    coordinator: Option<u32>,
    launcher: u32,
    cwd: PathBuf,
    pub launch: String,
    /// The whole window was started read-only.
    pub limited: bool,
    pub pending: bool,
    /// Pi closes the server before it announces the next chat. The flag says
    /// whether it had to wait for agents.
    #[serde(default)]
    pub leaving: Option<bool>,
    #[serde(default)]
    pub phase: super::wake::Phase,
    /// Time of the last hook. A turn can end without its Stop.
    #[serde(default)]
    pub active: u64,
    /// Hooks can wait for approval in Codex. Until the first one runs, the
    /// thread ID sent by Codex is the only signal.
    hooked: bool,
    /// The Codex connection that received a call from the current thread.
    pub server: Option<u32>,
    /// Per-turn continuation and finalization state.
    #[serde(default)]
    pub turn: Turn,
    /// Optional shorter MCP tool timeout configured by the user (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_limit_ms: Option<u64>,
    /// True when reliable post-turn wake is active, so the manager stays free
    /// between turns instead of holding a turn open in `wait()`. The only
    /// source of this decision: sessions opened by an older version lack it,
    /// also when they have `PARLEY_WAKE`.
    #[serde(default)]
    pub wake: bool,
    /// Controlling TTY recorded at launch time (used by detached MCP servers
    /// such as Pi to report terminal status).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tty: Option<PathBuf>,
    pub current: Chat,
    previous: Vec<Chat>,
}

pub(super) struct Seen {
    pub id: String,
    pub notice: Option<String>,
    pub switched: bool,
    pub unavailable: bool,
    pub continuation: bool,
    pub finalize: bool,
    /// The event belongs to an earlier turn and must have no effect.
    pub stale: bool,
}

fn write(path: &Path, route: &Route) -> Result<()> {
    let file = tempfile::NamedTempFile::new_in(path.parent().context("missing directory")?)?;
    serde_json::to_writer(&file, route)?;
    file.persist(path)?;
    Ok(())
}

pub(super) fn install(
    cmd: &mut Command,
    host: &str,
    id: &str,
    native: Option<&str>,
    limited: bool,
    wait_limit_ms: Option<u64>,
    wake: bool,
) -> Result<()> {
    let pid = std::process::id();
    let path = monitor::directory()?.join(format!("{pid}-{}.route", launcher::short_id()?));
    let route = Route {
        host: host.into(),
        pid,
        coordinator: None,
        launcher: pid,
        cwd: std::env::current_dir()?.canonicalize()?,
        launch: id.into(),
        limited,
        pending: false,
        leaving: None,
        phase: Default::default(),
        active: 0,
        hooked: false,
        server: None,
        turn: Turn::initial(),
        wait_limit_ms,
        wake,
        tty: super::status::current_tty(),
        current: Chat {
            native: native.unwrap_or_default().into(),
            id: id.into(),
            unavailable: None,
            left: false,
            told: vec![],
        },
        previous: vec![],
    };
    write(&path, &route)?;
    cmd.env(KEY, path);
    Ok(())
}

// Pi is spawned, whereas Claude and Codex replace the launcher with exec.
pub(super) fn pi_child(cmd: &Command, pid: u32) -> Result<()> {
    if let Some(path) = cmd
        .get_envs()
        .find_map(|(k, v)| (k == KEY).then_some(v).flatten())
    {
        edit(Path::new(path), |r| {
            r.pid = pid;
            Ok(())
        })?;
    }
    Ok(())
}

fn read(path: &Path) -> Result<Route> {
    // Atomic replacement can unlink the old inode between open and fstat.
    let file = journal::open(path, false).or_else(|_| journal::open(path, false))?;
    let r: Route = serde_json::from_reader(file)?;
    ensure!(
        session::valid_id(&r.current.id)
            && (r.current.native.is_empty() || session::valid_id(&r.current.native)),
        "invalid chat"
    );
    Ok(r)
}

fn edit<T>(path: &Path, change: impl FnOnce(&mut Route) -> Result<T>) -> Result<T> {
    let lock = journal::open(&path.with_extension("lock"), true)?;
    lock.lock()?;
    let old = read(path)?;
    let mut new = old.clone();
    let out = change(&mut new)?;
    if new != old {
        write(path, &new)?;
    }
    Ok(out)
}

fn env_path() -> Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os(KEY).context("missing route")?,
    ))
}

pub(super) fn current() -> Result<Option<Route>> {
    std::env::var_os(KEY)
        .map(|p| read(Path::new(&p)))
        .transpose()
}

/// The current route for a long-lived server. The system can clean /tmp during
/// a session, so put a missing marker back from the last known state.
pub(super) fn load(known: &mut Option<Route>) -> Result<Option<Route>> {
    let Some(path) = std::env::var_os(KEY).map(PathBuf::from) else {
        return Ok(None);
    };
    if let Some(route) = known
        && !path.try_exists()?
    {
        monitor::directory()?;
        let lock = journal::open(&path.with_extension("lock"), true)?;
        lock.lock()?;
        if !path.try_exists()? {
            write(&path, route)?;
        }
    }
    *known = Some(read(&path)?);
    Ok(known.clone())
}

/// Check that this server belongs to the coordinator of the window.
pub(super) fn enter(host: &str) -> Result<Option<Route>> {
    if std::env::var_os(KEY).is_none() {
        return Ok(None);
    }
    edit(&env_path()?, |r| {
        ensure!(r.own(host), "foreign coordinator process");
        Ok(Some(r.clone()))
    })
}

fn shell(name: &str) -> bool {
    matches!(
        name.trim_start_matches('-'),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish"
    )
}

impl Route {
    // A program started by the launcher can run the real CLI as its child.
    // The CLI connects MCP and hooks before its model can start anything, so
    // the first descendant becomes the coordinator. A nested CLI comes later.
    fn own(&mut self, host: &str) -> bool {
        use monitor::process::parent;
        if self.host != host {
            return false;
        }
        let direct = unsafe { libc::getppid() } as u32;
        if direct == self.pid {
            self.coordinator.get_or_insert(direct);
            return true;
        }
        if let Some(pid) = self.coordinator
            && (pid == direct || parent(pid).is_some())
        {
            return pid == direct;
        }
        let Some((mut pid, name)) = parent(direct) else {
            return false;
        };
        if shell(&name) {
            return false;
        }
        for _ in 0..32 {
            if pid == self.pid {
                self.coordinator = Some(direct);
                return true;
            }
            let Some((next, _)) = parent(pid) else {
                break;
            };
            pid = next;
        }
        false
    }

    pub fn belongs(&self, id: &str) -> bool {
        self.current.id == id || self.previous.iter().any(|c| c.id == id)
    }

    /// Whether this window can wake its manager after a turn. Hooks can be
    /// disabled or wait for approval: without the first one nothing would
    /// report the end of the turn, so the manager has to wait() instead.
    pub fn wakes(&self) -> bool {
        self.wake && self.hooked
    }

    pub fn coordinator_pid(&self) -> u32 {
        self.coordinator.unwrap_or(self.pid)
    }

    fn window(&self, route: &Path) -> Window {
        let mut window = Window::default();
        for c in &self.previous {
            let a = activity_at(route, &c.id);
            let new = |a: &Activity| a.questions.iter().any(|turn| !c.told.contains(turn));
            if a.as_ref().is_some_and(new) {
                window.questions.push(c.id.clone());
            }
            if a.as_ref().is_some_and(Activity::working) {
                window.busy = true;
            } else if c.left && a.is_none_or(|a| a.worked && !a.asked) {
                window.ended.push(c.id.clone());
            }
        }
        window
    }

    /// The chat of a team in this window.
    pub fn native(&self, id: &str) -> Option<&str> {
        std::iter::once(&self.current)
            .chain(&self.previous)
            .find(|c| c.id == id && !c.native.is_empty())
            .map(|c| c.native.as_str())
    }

    // Every chat gets its own team: known in this window, saved earlier or new.
    fn select(&mut self, native: &str) -> Result<Option<String>> {
        let mut notice = None;
        let next = if let Some(i) = self.previous.iter().position(|c| c.native == native) {
            self.previous.remove(i)
        } else {
            let (saved, unavailable) = match session::find(native, &self.host, &self.cwd) {
                Ok(found) => {
                    if found.as_ref().is_some_and(|f| f.open) {
                        let reason = if finishing(native) {
                            "Agenci tej rozmowy kończą jeszcze pracę w innym oknie. Parley podłączy zespół, gdy skończą."
                        } else {
                            "Zespół tej rozmowy jest otwarty w innym oknie. Zamknij tamto okno, a Parley podłączy go tutaj."
                        };
                        notice = Some(format!("Parley · {reason}"));
                    }
                    (found.and_then(|f| f.id), None)
                }
                Err(e) => {
                    let reason = e.to_string();
                    notice = Some(format!("Parley · {reason} Możesz pisać dalej bez zespołu."));
                    (None, Some(reason))
                }
            };
            // The first chat of the window uses the team it was started with.
            if self.current.native.is_empty() && saved.is_none() && unavailable.is_none() {
                self.current.native = native.into();
                return Ok(notice);
            }
            let new = saved.is_none();
            let id = match saved {
                Some(id) => id,
                None => launcher::short_id()?,
            };
            if unavailable.is_none() && new && self.limited {
                launcher::save_limit(&id)?;
            }
            Chat {
                native: native.into(),
                id,
                unavailable,
                left: false,
                told: vec![],
            }
        };
        let back = notice_for(&self.current.id);
        let mut old = std::mem::replace(&mut self.current, next);
        old.left =
            self.leaving.take() == Some(true) || status(&old.id).is_some_and(|(_, busy)| busy);
        if !old.native.is_empty() {
            self.previous.push(old);
        }
        self.pending = false;
        self.phase = Default::default();
        self.server = None;
        self.turn.advance(true, None);
        Ok(match (back, notice) {
            (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
            (a, b) => a.or(b),
        })
    }
}

pub(super) fn public(id: &str) -> bool {
    let Ok(run) = std::env::var("PARLEY_RUN") else {
        return false;
    };
    run == id
        || current()
            .ok()
            .flatten()
            .is_some_and(|r| r.launch == run && r.belongs(id))
}

pub(super) fn hook(
    host: &str,
    native: &str,
    event: &str,
    input: &serde_json::Value,
) -> Result<Option<Seen>> {
    let path = env_path()?;
    let deadline = Instant::now() + Duration::from_millis(500);
    let start = event == "SessionStart";
    let prompt = event == "UserPromptSubmit";
    loop {
        // None asks to wait for the hook that announces this chat.
        let seen = edit(&path, |r| {
            if !r.own(host) {
                return Ok(Some(None));
            }
            r.hooked = true;
            let mut notice = None;
            let mut switched = false;
            let mut continuation = false;
            let mut finalize = false;
            let mut stale_turn = false;
            if r.current.native != native {
                if !start && !(prompt && r.current.native.is_empty()) {
                    let wait = prompt || event == "PreToolUse";
                    return Ok((!wait || Instant::now() >= deadline).then_some(None));
                }
                let team = r.current.id.clone();
                let was_empty = r.current.native.is_empty();
                notice = r.select(native)?;
                switched = true;
                if r.current.id != team {
                    let _ = monitor::retarget(r.launcher, &r.current.id, &path);
                }
                if was_empty && (prompt || (start && input["source"] != "compact")) {
                    r.turn.advance(true, turn_id_hash(input));
                } else if prompt {
                    r.turn.active_turn_id = turn_id_hash(input);
                }
            } else if event == "SessionEnd"
                && matches!(input["reason"].as_str(), Some("clear" | "resume"))
            {
                r.pending = true;
            } else if prompt {
                let text = input["prompt"].as_str().unwrap_or("");
                let is_wake = super::wake::is_signal(host, text);
                let expected = std::mem::take(&mut r.turn.expect_continuation);
                let incoming_tid = turn_id_hash(input);
                let forced = expected && text.trim() == CONTINUE_REASON;
                continuation =
                    forced && (incoming_tid.is_none() || incoming_tid == r.turn.active_turn_id);
                r.pending = false;
                r.leaving = None;
                if forced && !continuation {
                    // Under a new ID this is a new turn for the phase and memory,
                    // but it must not reset the limit of forced continuations.
                    let count = r.turn.forced;
                    r.turn.advance(false, incoming_tid);
                    r.turn.forced = count;
                } else if !continuation {
                    r.turn.advance(!is_wake, incoming_tid);
                }
            } else if event == "Quota" {
                r.pending = false;
                r.leaving = None;
                r.turn.advance(true, turn_id_hash(input));
            } else if start {
                r.pending = false;
                r.leaving = None;
                if input["source"] != "compact" {
                    r.turn.advance(true, None);
                }
            } else if event == "PreToolUse" {
                if r.turn.active_turn_id.is_none() {
                    r.turn.active_turn_id = turn_id_hash(input);
                }
            } else if event == "BeforeSwitch" {
                let busy = status(&r.current.id).is_some_and(|(_, busy)| busy);
                r.leaving = Some(busy || r.leaving == Some(true));
            } else if event == "SwitchCancelled" {
                r.leaving = None;
            } else if matches!(event, "Interrupt" | "StopFailure") {
                stale_turn = r.turn.is_stale_turn(input);
                if !stale_turn {
                    r.turn.ended_gen = Some(r.turn.turn_gen);
                    r.turn.expect_continuation = false;
                }
            } else if event == "Stop" {
                stale_turn = r.turn.is_stale_turn(input);
                if !stale_turn {
                    if input["aborted"] == true {
                        r.turn.ended_gen = Some(r.turn.turn_gen);
                    }
                    r.turn.expect_continuation = false;
                    finalize = r.turn.finalized_gen != Some(r.turn.turn_gen);
                    if finalize {
                        r.turn.finalized_gen = Some(r.turn.turn_gen);
                    }
                }
            }
            if !continuation && !stale_turn {
                r.phase.observe(event, input);
            }
            r.active = super::project::now();
            Ok(Some(Some(Seen {
                id: r.current.id.clone(),
                notice,
                switched,
                unavailable: r.current.unavailable.is_some(),
                continuation,
                finalize,
                stale: stale_turn,
            })))
        });
        match seen {
            Ok(Some(seen)) => return Ok(seen),
            // The server puts back a marker removed from /tmp.
            Err(e) if Instant::now() >= deadline || path.exists() => return Err(e),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Codex sends the thread ID with each call. It is host metadata, not an
/// argument of the model. Use it until the first hook and give the connection
/// that received the call precedence over idle ones from repeated /new.
pub(super) fn call(thread: Option<&str>, standby: bool) -> Result<Route> {
    let path = env_path()?;
    edit(&path, |r| {
        let known = r.current.native.clone();
        let thread = thread.unwrap_or(&known);
        if r.current.native != thread && (!r.hooked || r.current.native.is_empty()) {
            let team = r.current.id.clone();
            r.select(thread)?;
            if r.current.id != team {
                let _ = monitor::retarget(r.launcher, &r.current.id, &path);
            }
        }
        // Without any thread ID a team cannot be saved. Never take over one
        // that already has agents.
        if standby
            && r.current.native == thread
            && !(thread.is_empty() && status(&r.current.id).is_some_and(|(jobs, _)| jobs))
        {
            r.server = Some(std::process::id());
        }
        Ok(r.clone())
    })
}

/// A server other than this one owns the current Codex thread.
pub(super) fn taken(server: Option<u32>) -> bool {
    server.is_some_and(|pid| pid != std::process::id() && monitor::process::parent(pid).is_some())
}

// Codex starts a second server before announcing the new thread, and
// may keep the first connection open. Only one owns the foreground socket.
pub(super) fn foreground() -> Result<Option<std::fs::File>> {
    let lock = journal::open(&env_path()?.with_extension("foreground"), true)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Briefly confirm a stale heartbeat (> 6 s) outside the route lock so a brief
/// scheduler lag on a live server does not prematurely end the manager's turn.
fn maybe_confirm_stale(path: &Path) {
    let Ok(r) = read(path) else {
        return;
    };
    let Some(a) = activity_at(path, &r.current.id) else {
        std::thread::sleep(STALE_RECHECK_DELAY);
        return;
    };
    let now = super::project::now();
    if a.alive()
        && a.busy
        && !a.asked
        && a.heartbeat_ms > 0
        && now.saturating_sub(a.heartbeat_ms) > HEARTBEAT_STALE_MS
    {
        std::thread::sleep(STALE_RECHECK_DELAY);
    }
}

/// Synchronous Stop gate for Claude Code and Codex. Decides before any side
/// effect of Stop (idle phase, memory close, wake). When `route.wake` is true,
/// `should_continue` immediately returns `End("wake_enabled")` so the manager
/// stays free to converse while agents work.
pub(super) fn stop_sync(host: &str, native: &str, input: &serde_json::Value) -> Result<SyncStop> {
    let path = env_path()?;
    let started = super::project::now();
    if read(&path).is_ok_and(|r| !r.wake) {
        maybe_confirm_stale(&path);
    }
    edit(&path, |r| {
        if !r.own(host)
            || (!r.current.native.is_empty() && r.current.native != native)
            || r.turn.is_stale_turn(input)
        {
            return Ok(SyncStop::Foreign);
        }
        r.hooked = true;
        if started <= r.turn.timed_out_ms {
            return Ok(SyncStop::End {
                id: r.current.id.clone(),
                unavailable: r.current.unavailable.is_some(),
                finalize: false,
            });
        }
        let now = super::project::now();
        let activity = activity_at(&path, &r.current.id);
        let decision = should_continue(r, activity.as_ref(), &r.current.id, native, false, now);
        r.turn.sync_count = r.turn.sync_count.saturating_add(1);
        r.turn.last_sync_continue = matches!(decision, StopDecision::Continue);
        r.active = now;
        match decision {
            StopDecision::Continue => {
                let waits = activity.as_ref().map_or(0, |a| a.waits);
                if waits != r.turn.forced_waits {
                    r.turn.forced = 0;
                    r.turn.forced_waits = waits;
                }
                r.turn.forced = r.turn.forced.saturating_add(1);
                r.turn.expect_continuation = true;
                Ok(SyncStop::Continue)
            }
            StopDecision::End(_) => {
                r.turn.expect_continuation = false;
                r.phase.observe("Stop", input);
                let finalize = r.turn.finalized_gen != Some(r.turn.turn_gen);
                if finalize {
                    r.turn.finalized_gen = Some(r.turn.turn_gen);
                }
                Ok(SyncStop::End {
                    id: r.current.id.clone(),
                    unavailable: r.current.unavailable.is_some(),
                    finalize,
                })
            }
        }
    })
}

/// The team of a Stop that arrived after its turn or chat was replaced. Only
/// the memory of that turn may still be closed, never the state of the new one.
pub(super) fn late_stop(host: &str, native: &str, input: &serde_json::Value) -> Option<String> {
    turn_id_hash(input)?;
    let mut r = current().ok()??;
    if !r.own(host) {
        return None;
    }
    let chat = if r.current.native == native {
        r.turn.is_stale_turn(input).then_some(&r.current)
    } else {
        r.previous.iter().find(|c| c.native == native)
    }?;
    chat.unavailable.is_none().then(|| chat.id.clone())
}

/// Asynchronous Stop wake handler for Claude Code (`asyncRewake: true`).
/// Coordinates with `stop_sync` using per-turn sequence counts so both handler
/// orders yield at most one memory close and zero wake-ups on continued turns.
/// Waits through the full 2 s sync timeout (+ margin); if sync still did not
/// complete, Claude ended the turn on timeout, so this handler marks the turn
/// stopped, finalizes memory once and arms wake.
pub(super) fn stop_async_wait(
    host: &str,
    native: &str,
    input: &serde_json::Value,
) -> Result<AsyncStop> {
    let path = env_path()?;
    let Some((turn_gen, my_seq, immediate)) = edit(&path, |r| {
        if !r.own(host)
            || (!r.current.native.is_empty() && r.current.native != native)
            || r.turn.is_stale_turn(input)
        {
            return Ok(None);
        }
        r.hooked = true;
        let turn_gen = r.turn.turn_gen;
        let my_seq = r.turn.async_count.saturating_add(1);
        r.turn.async_count = my_seq;
        let immediate = if r.turn.sync_count >= my_seq {
            if r.turn.sync_count > my_seq || r.turn.last_sync_continue {
                Some(AsyncStop::Skip)
            } else {
                Some(AsyncStop::Wake {
                    id: r.current.id.clone(),
                    unavailable: r.current.unavailable.is_some(),
                    finalize: false,
                })
            }
        } else {
            None
        };
        Ok(Some((turn_gen, my_seq, immediate)))
    })?
    else {
        return Ok(AsyncStop::Skip);
    };
    if let Some(outcome) = immediate {
        return Ok(outcome);
    }
    let deadline = Instant::now() + SYNC_STOP_WAIT;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        let Ok(r) = read(&path) else {
            continue;
        };
        if r.turn.turn_gen != turn_gen
            || r.pending
            || (!r.current.native.is_empty() && r.current.native != native)
            || r.turn.is_stale_turn(input)
        {
            return Ok(AsyncStop::Skip);
        }
        if r.turn.sync_count >= my_seq {
            if r.turn.sync_count > my_seq || r.turn.last_sync_continue {
                return Ok(AsyncStop::Skip);
            }
            return Ok(AsyncStop::Wake {
                id: r.current.id,
                unavailable: r.current.unavailable.is_some(),
                finalize: false,
            });
        }
    }
    // Sync handler exceeded its 2 s timeout (killed by Claude) or never ran:
    // Claude ended the turn, so mark Stopped, finalize memory once and arm wake.
    edit(&path, |r| {
        if !r.own(host)
            || r.turn.turn_gen != turn_gen
            || r.pending
            || (!r.current.native.is_empty() && r.current.native != native)
            || r.turn.is_stale_turn(input)
        {
            return Ok(AsyncStop::Skip);
        }
        if r.turn.sync_count >= my_seq {
            if r.turn.sync_count > my_seq || r.turn.last_sync_continue {
                return Ok(AsyncStop::Skip);
            }
            return Ok(AsyncStop::Wake {
                id: r.current.id.clone(),
                unavailable: r.current.unavailable.is_some(),
                finalize: false,
            });
        }
        let now = super::project::now();
        r.turn.expect_continuation = false;
        // Later Stops of this turn count on from here.
        r.turn.sync_count = my_seq;
        r.turn.last_sync_continue = false;
        r.turn.timed_out_ms = now;
        r.phase.observe("Stop", input);
        r.active = now;
        let finalize = r.turn.finalized_gen != Some(r.turn.turn_gen);
        if finalize {
            r.turn.finalized_gen = Some(r.turn.turn_gen);
        }
        Ok(AsyncStop::Wake {
            id: r.current.id.clone(),
            unavailable: r.current.unavailable.is_some(),
            finalize,
        })
    })
}

/// Pre-settlement continuation gate for Pi (`agent_before_settle`).
pub(super) fn before_settle(
    host: &str,
    native: &str,
    aborted: bool,
    input: &serde_json::Value,
) -> Result<StopDecision> {
    let path = env_path()?;
    if !aborted && read(&path).is_ok_and(|r| !r.wake) {
        maybe_confirm_stale(&path);
    }
    edit(&path, |r| {
        if !r.own(host)
            || (!r.current.native.is_empty() && r.current.native != native)
            || r.turn.is_stale_turn(input)
        {
            return Ok(StopDecision::End("foreign"));
        }
        r.hooked = true;
        let now = super::project::now();
        r.active = now;
        if aborted {
            r.turn.ended_gen = Some(r.turn.turn_gen);
            return Ok(StopDecision::End("aborted"));
        }
        let activity = activity_at(&path, &r.current.id);
        let decision = should_continue(r, activity.as_ref(), &r.current.id, native, false, now);
        if matches!(decision, StopDecision::Continue) {
            let waits = activity.as_ref().map_or(0, |a| a.waits);
            if waits != r.turn.forced_waits {
                r.turn.forced = 0;
                r.turn.forced_waits = waits;
            }
            r.turn.forced = r.turn.forced.saturating_add(1);
        }
        Ok(decision)
    })
}

/// What a team tells the hooks and other connections of its window. This also
/// covers temporary agents whose turns deliberately do not appear in the saved
/// team. Only flags and turn numbers, never names or texts.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Activity {
    pub pid: u32,
    pub jobs: bool,
    pub busy: bool,
    /// Its work has not been announced to the user.
    pub worked: bool,
    /// An agent waits for a decision of the user.
    pub asked: bool,
    /// Turns with a question which the window has to announce.
    pub questions: Vec<u64>,
    /// Last heartbeat written by the live MCP server (epoch ms).
    #[serde(default)]
    pub heartbeat_ms: u64,
    /// Number of finished `wait` calls (including timeouts) on this server.
    #[serde(default)]
    pub waits: u64,
    /// Release reason recorded by `yield_turn`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yielded: Option<String>,
    /// User-turn generation when `yielded` was recorded.
    #[serde(default)]
    pub yielded_gen: u64,
}

impl Activity {
    // A crashed MCP process must not leave Pi waiting on a stale flag.
    fn alive(&self) -> bool {
        self.pid > 0 && unsafe { libc::kill(self.pid as i32, 0) } == 0
    }

    fn working(&self) -> bool {
        self.busy && self.alive()
    }
}

pub(super) fn publish(id: &str, activity: &Activity) -> Result<()> {
    let Some(path) = std::env::var_os(KEY) else {
        return Ok(());
    };
    let path = Path::new(&path).with_extension(format!("{id}.activity"));
    let file = tempfile::NamedTempFile::new_in(path.parent().context("missing directory")?)?;
    serde_json::to_writer(&file, activity)?;
    file.persist(path)?;
    Ok(())
}

fn read_activity(path: &Path) -> Option<Activity> {
    // Atomic replacement can unlink the old inode between open and fstat
    // (causing journal::open's nlink == 1 check to reject it). Retry briefly.
    for attempt in 0..3 {
        if let Ok(file) = journal::open(path, false).or_else(|_| journal::open(path, false))
            && let Ok(act) = serde_json::from_reader(file)
        {
            return Some(act);
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    None
}

fn activity_at(route: &Path, id: &str) -> Option<Activity> {
    read_activity(&route.with_extension(format!("{id}.activity")))
}

pub(super) fn activity(id: &str) -> Option<Activity> {
    activity_at(&env_path().ok()?, id)
}

pub(super) fn status(id: &str) -> Option<(bool, bool)> {
    status_at(&env_path().ok()?, id)
}

fn status_at(route: &Path, id: &str) -> Option<(bool, bool)> {
    activity_at(route, id).map(|a| (a.jobs, a.working()))
}

/// What the teams left in this window still owe the user.
#[derive(Default)]
pub(super) struct Window {
    pub busy: bool,
    /// Teams with a new question.
    pub questions: Vec<String>,
    /// Teams that have finished their work.
    pub ended: Vec<String>,
}

pub(super) fn window() -> Window {
    let read = || Some(current().ok()??.window(&env_path().ok()?));
    read().unwrap_or_default()
}

/// Take over the questions, and the ended work too, for one notification.
/// Only one connection of the window gets them.
pub(super) fn claim(ended: bool) -> Result<Window> {
    let path = env_path()?;
    edit(&path, |r| {
        let mut window = r.window(&path);
        if !ended {
            window.ended.clear();
        }
        for c in &mut r.previous {
            if window.questions.contains(&c.id) {
                c.told = activity_at(&path, &c.id).map_or(vec![], |a| a.questions);
            }
            if window.ended.contains(&c.id) {
                c.left = false;
            }
        }
        Ok(window)
    })
}

/// The team of the current chat announces the end of its work itself again.
pub(super) fn returned(id: &str) -> Result<()> {
    edit(&env_path()?, |r| {
        if r.current.id == id {
            r.current.left = false;
        }
        Ok(())
    })
}

/// Another connection has the team of the current chat and decides for the
/// whole window.
pub(super) fn served(route: &Route) -> bool {
    activity(&route.current.id).is_some_and(|a| a.pid != std::process::id() && a.alive())
}

/// The team is held only by turns started before its window changed the chat.
pub(super) fn finishing(native: &str) -> bool {
    let own = env_path().ok();
    let Ok(dir) = monitor::directory().and_then(|d| Ok(std::fs::read_dir(d)?)) else {
        return false;
    };
    dir.flatten().map(|entry| entry.path()).any(|path| {
        path.extension().is_some_and(|s| s == "route")
            && read(&path).is_ok_and(|r| {
                // In this very window an older connection can hold the team
                // of the current chat.
                let current = (own.as_ref() == Some(&path)).then_some(&r.current);
                r.previous
                    .iter()
                    .chain(current)
                    .find(|c| c.native == native)
                    .is_some_and(|c| status_at(&path, &c.id).is_some_and(|(_, busy)| busy))
            })
    })
}

/// Servers of a Pi window that still save teams or stop agents.
pub(super) fn serving(cmd: &Command) -> bool {
    let Some(path) = cmd
        .get_envs()
        .find_map(|(k, v)| (k == KEY).then_some(v).flatten())
        .map(PathBuf::from)
    else {
        return false;
    };
    let (Some(dir), Some(stem)) = (path.parent(), path.file_stem().and_then(|s| s.to_str())) else {
        return false;
    };
    let prefix = format!("{stem}.");
    std::fs::read_dir(dir).is_ok_and(|dir| {
        dir.flatten().map(|entry| entry.path()).any(|path| {
            path.extension().is_some_and(|s| s == "activity")
                && path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with(&prefix))
                && read_activity(&path).is_some_and(|a| monitor::process::parent(a.pid).is_some())
        })
    })
}

fn notice_for(id: &str) -> Option<String> {
    let (true, busy) = status(id)? else {
        return None;
    };
    let message = if busy {
        "Agenci nadal pracują. Wyniki zostaną w poprzednim zespole."
    } else {
        "Poprzedni zespół został zapisany."
    };
    Some(format!(
        "Parley · {message} Wrócisz do niego przez parley resume {id}."
    ))
}

#[cfg(test)]
impl Route {
    pub fn chat(&self, id: &str) -> Option<&Chat> {
        self.previous.iter().find(|c| c.id == id)
    }
}

/// A window with its current chat and the ones left earlier.
#[cfg(test)]
pub(super) fn fixture(current: &str, left: &[&str]) -> Result<()> {
    let chat = |id: &str, left| Chat {
        native: format!("native-{id}"),
        id: id.into(),
        unavailable: None,
        left,
        told: vec![],
    };
    let route = Route {
        host: "claude".into(),
        pid: 1,
        coordinator: None,
        launcher: 1,
        cwd: "/".into(),
        launch: std::env::var("PARLEY_RUN")?,
        limited: false,
        pending: false,
        leaving: None,
        hooked: true,
        server: None,
        turn: Turn::initial(),
        wait_limit_ms: None,
        wake: false,
        tty: None,
        phase: Default::default(),
        active: 0,
        current: chat(current, false),
        previous: left.iter().map(|id| chat(id, true)).collect(),
    };
    write(&env_path()?, &route)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_route() -> Route {
        Route {
            host: "claude".into(),
            pid: std::process::id(),
            coordinator: Some(std::process::id()),
            launcher: std::process::id(),
            cwd: PathBuf::from("/"),
            launch: "team1".into(),
            limited: false,
            pending: false,
            leaving: None,
            phase: super::super::wake::Phase::Working(None),
            active: 100_000,
            hooked: true,
            server: None,
            turn: Turn::initial(),
            wait_limit_ms: None,
            wake: false,
            tty: None,
            current: Chat {
                native: "chat-1".into(),
                id: "team1".into(),
                unavailable: None,
                left: false,
                told: vec![],
            },
            previous: vec![],
        }
    }

    fn sample_activity(now: u64) -> Activity {
        Activity {
            pid: std::process::id(),
            jobs: true,
            busy: true,
            worked: true,
            asked: false,
            questions: vec![],
            heartbeat_ms: now,
            waits: 0,
            yielded: None,
            yielded_gen: 0,
        }
    }

    #[test]
    fn old_route_and_activity_files_deserialize_with_defaults() {
        let old_activity: Activity = serde_json::from_str(
            r#"{"pid":123,"jobs":true,"busy":true,"worked":true,"asked":false,"questions":[1]}"#,
        )
        .unwrap();
        assert_eq!(old_activity.heartbeat_ms, 0);
        assert_eq!(old_activity.waits, 0);
        assert!(old_activity.yielded.is_none());
        assert_eq!(old_activity.yielded_gen, 0);

        let old_route: Route = serde_json::from_str(
            r#"{"host":"claude","pid":1,"coordinator":null,"launcher":1,"cwd":"/","launch":"abc","limited":false,"pending":false,"hooked":true,"server":null,"current":{"native":"n1","id":"abc","unavailable":null},"previous":[]}"#,
        )
        .unwrap();
        assert_eq!(old_route.turn.user_gen, 0);
        assert_eq!(old_route.turn.turn_gen, 0);
        assert!(old_route.wait_limit_ms.is_none());
    }

    #[test]
    fn should_continue_covers_every_decision_row() {
        let now = 100_000;
        let base_route = sample_route();
        let base_act = sample_activity(now);

        // 0. When reliable wake is enabled, manager stays free to converse.
        let mut wake_route = base_route.clone();
        wake_route.wake = true;
        assert_eq!(
            should_continue(&wake_route, Some(&base_act), "team1", "chat-1", false, now),
            StopDecision::End("wake_enabled")
        );

        // 1. Fallback (wake disabled): active work + live server + fresh heartbeat -> Continue.
        assert_eq!(
            should_continue(&base_route, Some(&base_act), "team1", "chat-1", false, now),
            StopDecision::Continue
        );

        // 2. Agent asks the user, even while others work -> End("asked").
        let mut asked = base_act.clone();
        asked.asked = true;
        assert_eq!(
            should_continue(&base_route, Some(&asked), "team1", "chat-1", false, now),
            StopDecision::End("asked")
        );

        // 3. No active work (all suspended/paused/idle) -> End("idle").
        let mut idle = base_act.clone();
        idle.busy = false;
        assert_eq!(
            should_continue(&base_route, Some(&idle), "team1", "chat-1", false, now),
            StopDecision::End("idle")
        );

        // 4. yield_turn valid for current user_gen, expires on next real user message.
        let mut yielded = base_act.clone();
        yielded.yielded = Some("user_decision".into());
        yielded.yielded_gen = base_route.turn.user_gen;
        assert_eq!(
            should_continue(&base_route, Some(&yielded), "team1", "chat-1", false, now),
            StopDecision::End("yielded")
        );
        // Wake signal advances turn_gen only -> yield_turn stays valid!
        let mut after_wake = base_route.clone();
        after_wake.turn.advance(false, None);
        assert_eq!(
            should_continue(&after_wake, Some(&yielded), "team1", "chat-1", false, now),
            StopDecision::End("yielded")
        );
        // Real user message advances user_gen -> yield_turn expires!
        let mut after_user = after_wake.clone();
        after_user.turn.advance(true, None);
        assert_eq!(
            should_continue(&after_user, Some(&yielded), "team1", "chat-1", false, now),
            StopDecision::Continue
        );

        // 5. Aborted / Interrupt / StopFailure -> End.
        assert_eq!(
            should_continue(&base_route, Some(&base_act), "team1", "chat-1", true, now),
            StopDecision::End("aborted")
        );
        let mut interrupted = base_route.clone();
        interrupted.turn.ended_gen = Some(interrupted.turn.turn_gen);
        assert_eq!(
            should_continue(&interrupted, Some(&base_act), "team1", "chat-1", false, now),
            StopDecision::End("interrupted")
        );

        // 6. Missing, dead, or stuck (stale heartbeat) MCP server -> End.
        assert_eq!(
            should_continue(&base_route, None, "team1", "chat-1", false, now),
            StopDecision::End("no_activity")
        );
        let mut dead = base_act.clone();
        dead.pid = 0;
        assert_eq!(
            should_continue(&base_route, Some(&dead), "team1", "chat-1", false, now),
            StopDecision::End("dead_server")
        );
        let mut stale = base_act.clone();
        stale.heartbeat_ms = now - HEARTBEAT_STALE_MS - 1;
        assert_eq!(
            should_continue(&base_route, Some(&stale), "team1", "chat-1", false, now),
            StopDecision::End("stale_heartbeat")
        );
        let mut zero_hb = base_act.clone();
        zero_hb.heartbeat_ms = 0;
        assert_eq!(
            should_continue(&base_route, Some(&zero_hb), "team1", "chat-1", false, now),
            StopDecision::End("stale_heartbeat")
        );

        // 7. /clear (pending), other team, other chat, unavailable -> End.
        let mut pending = base_route.clone();
        pending.pending = true;
        assert_eq!(
            should_continue(&pending, Some(&base_act), "team1", "chat-1", false, now),
            StopDecision::End("pending")
        );
        assert_eq!(
            should_continue(&base_route, Some(&base_act), "other", "chat-1", false, now),
            StopDecision::End("other_team")
        );
        assert_eq!(
            should_continue(&base_route, Some(&base_act), "team1", "chat-2", false, now),
            StopDecision::End("other_chat")
        );

        // 8. Two forced continuations with no finished wait in between -> End("ignored").
        //    Any finished wait resets the counter (10+ continuations keep working).
        let mut r = base_route.clone();
        let mut a = base_act.clone();
        r.turn.forced = 1;
        r.turn.forced_waits = 0;
        assert_eq!(
            should_continue(&r, Some(&a), "team1", "chat-1", false, now),
            StopDecision::Continue
        );
        r.turn.forced = 2;
        assert_eq!(
            should_continue(&r, Some(&a), "team1", "chat-1", false, now),
            StopDecision::End("ignored")
        );
        // Finished wait increments waits -> resets counter across 12 rounds.
        for round in 1..=12 {
            a.waits = round;
            assert_eq!(
                should_continue(&r, Some(&a), "team1", "chat-1", false, now),
                StopDecision::Continue
            );
            r.turn.forced = 1;
            r.turn.forced_waits = round;
        }
    }

    #[test]
    fn read_activity_survives_concurrent_atomic_replacement() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("team1.activity");
        let write_one = |waits: u64| {
            let act = Activity {
                pid: std::process::id(),
                jobs: true,
                busy: true,
                worked: true,
                asked: false,
                questions: vec![],
                heartbeat_ms: 100_000 + waits,
                waits,
                yielded: None,
                yielded_gen: 0,
            };
            let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
            serde_json::to_writer(&file, &act).unwrap();
            file.persist(&path).unwrap();
        };
        write_one(1);
        let done = Arc::new(AtomicBool::new(false));
        let writer_done = done.clone();
        let writer_path = path.clone();
        let writer_dir = dir.path().to_path_buf();
        let writer = std::thread::spawn(move || {
            let mut n = 2u64;
            while !writer_done.load(Ordering::Relaxed) {
                let act = Activity {
                    pid: std::process::id(),
                    jobs: true,
                    busy: true,
                    worked: true,
                    asked: false,
                    questions: vec![],
                    heartbeat_ms: 100_000 + n,
                    waits: n,
                    yielded: None,
                    yielded_gen: 0,
                };
                let file = tempfile::NamedTempFile::new_in(&writer_dir).unwrap();
                serde_json::to_writer(&file, &act).unwrap();
                file.persist(&writer_path).unwrap();
                n += 1;
            }
        });
        for _ in 0..300 {
            let got = read_activity(&path);
            assert!(
                got.is_some(),
                "atomic rename caused read_activity to return None"
            );
        }
        done.store(true, Ordering::Relaxed);
        writer.join().unwrap();
    }

    #[test]
    fn stale_heartbeat_is_briefly_reconfirmed_before_releasing() {
        let dir = tempfile::tempdir().unwrap();
        let route_path = dir.path().join("window.route");
        let act_path = route_path.with_extension("team1.activity");
        let route = sample_route();
        write(&route_path, &route).unwrap();
        let write_act = |hb: u64| {
            let act = Activity {
                pid: std::process::id(),
                jobs: true,
                busy: true,
                worked: true,
                asked: false,
                questions: vec![],
                heartbeat_ms: hb,
                waits: 0,
                yielded: None,
                yielded_gen: 0,
            };
            let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
            serde_json::to_writer(&file, &act).unwrap();
            file.persist(&act_path).unwrap();
        };
        // Start with stale heartbeat (> 6 s old), then refresh it 40 ms later.
        let now = super::super::project::now();
        write_act(now.saturating_sub(HEARTBEAT_STALE_MS + 1_000));
        let bg_dir = dir.path().to_path_buf();
        let bg_act = act_path.clone();
        let refresher = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            let act = Activity {
                pid: std::process::id(),
                jobs: true,
                busy: true,
                worked: true,
                asked: false,
                questions: vec![],
                heartbeat_ms: super::super::project::now(),
                waits: 0,
                yielded: None,
                yielded_gen: 0,
            };
            let file = tempfile::NamedTempFile::new_in(&bg_dir).unwrap();
            serde_json::to_writer(&file, &act).unwrap();
            file.persist(&bg_act).unwrap();
        });
        maybe_confirm_stale(&route_path);
        refresher.join().unwrap();
        let fresh = activity_at(&route_path, "team1").unwrap();
        assert_eq!(
            should_continue(
                &route,
                Some(&fresh),
                "team1",
                "chat-1",
                false,
                super::super::project::now()
            ),
            StopDecision::Continue
        );
    }
}
