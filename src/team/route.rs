//! One terminal can host several native chats. Only a hook launched directly
//! by that terminal can move the binding. MCP and hooks read the same atomic
//! snapshot. Never infer a switch from a prompt or a model-supplied argument.
use super::{journal, launcher, memory, monitor, session, wake::Phase};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub(super) mod grok;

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
#[cfg_attr(test, derive(Hash))]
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
    /// Hashes of the last turns replaced by a newer one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    replaced: Vec<u64>,
    /// When the last accepted hook was launched, and the last one that did not
    /// end a turn.
    #[serde(default)]
    changed: u64,
    #[serde(default)]
    worked: u64,
    /// The user has interrupted this turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    interrupted: bool,
    /// The value of turn_gen at the last message of the user that memory must not
    /// keep. Claude can answer it in a later turn. 0 means that all such messages
    /// have got their answers, None that memory has never been off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    private_gen: Option<u64>,
    /// Active user-handling timing state for reliable manager-response metrics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handling: Option<Handling>,
}

/// An event of the coordinator and when its hook was launched, if known.
#[derive(Clone, Copy)]
struct Hook<'a> {
    native: &'a str,
    event: &'a str,
    input: &'a serde_json::Value,
    born: Option<u64>,
}

impl<'a> Hook<'a> {
    /// The event that this process reports.
    fn new(native: &'a str, event: &'a str, input: &'a serde_json::Value) -> Self {
        let born = monitor::process::born();
        Hook {
            native,
            event,
            input,
            born,
        }
    }
}

/// The turn that a Stop ends and its number in that turn.
type End = (u64, u32);

#[derive(PartialEq)]
enum Origin {
    Current,
    New(u64),
    Old,
}

const REPLACED_TURNS: usize = 16;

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
        if let Some(old) = self.active_turn_id.filter(|id| Some(*id) != turn_id) {
            self.replaced.push(old);
            let extra = self.replaced.len().saturating_sub(REPLACED_TURNS);
            self.replaced.drain(..extra);
        }
        self.interrupted = false;
        self.active_turn_id = turn_id;
        self.forced = 0;
        self.sync_count = 0;
        self.async_count = 0;
        self.last_sync_continue = false;
        self.expect_continuation = false;
        self.timed_out_ms = 0;
    }

    fn mark(&mut self, h: &Hook) {
        let born = h.born.unwrap_or_default();
        self.changed = self.changed.max(born);
        if !matches!(h.event, "Stop" | "StopFailure" | "Interrupt") {
            self.worked = self.worked.max(born);
        }
    }

    /// The user has just sent a message that memory must not keep.
    fn hide(&mut self) {
        self.private_gen = Some(self.turn_gen);
    }

    /// Whether the turn that ends has no message that memory must not keep. A
    /// message typed by the user starts a turn only when no other one waits, so
    /// the ones from before that turn have got their answers. Nothing is known
    /// any more about a turn that has been replaced.
    fn is_public(&mut self, input: &serde_json::Value, memory: bool, typed: bool) -> bool {
        if !memory {
            // Its other handler can find memory on again.
            self.private_gen.get_or_insert(0);
            return false;
        }
        let Some(last) = self.private_gen else {
            return true;
        };
        let active = turn_id_hash(input) == self.active_turn_id;
        if active && typed && self.turn_gen > last {
            self.private_gen = Some(0);
        }
        active && self.private_gen == Some(0)
    }

    /// Returns true only once for every turn.
    fn finish(&mut self) -> bool {
        self.finalized_gen.replace(self.turn_gen) != Some(self.turn_gen)
    }

    pub(super) fn has_handling(&self) -> bool {
        self.handling.is_some()
    }

    pub(super) fn clear_handling(&mut self) {
        self.handling = None;
    }

    pub(super) fn begin_handling(&mut self, now: u64, allow_async_final: bool) {
        self.handling = Some(Handling {
            user_gen: self.user_gen,
            started_ms: now,
            active_turn_gen: self.turn_gen,
            turn_started_ms: now,
            in_wake: false,
            allow_async_final,
            first_response_ms: None,
            wake_resumes: 0,
            continuations: 0,
        });
    }

    pub(super) fn keep_handling_same_turn(&mut self, is_wake: bool) {
        let matches = self
            .handling
            .as_ref()
            .is_some_and(|h| h.in_wake == is_wake && h.first_response_ms.is_some() == is_wake);
        if matches && let Some(h) = &mut self.handling {
            h.user_gen = self.user_gen;
            h.active_turn_gen = self.turn_gen;
        } else {
            self.handling = None;
        }
    }

    pub(super) fn resume_handling(&mut self, now: u64) {
        let valid = self.handling.as_ref().is_some_and(|h| {
            h.allow_async_final && h.user_gen == self.user_gen && h.first_response_ms.is_some()
        });
        if valid && let Some(h) = &mut self.handling {
            h.active_turn_gen = self.turn_gen;
            h.turn_started_ms = now;
            h.in_wake = true;
            h.wake_resumes = h.wake_resumes.saturating_add(1);
        } else {
            self.handling = None;
        }
    }

    pub(super) fn finish_handling(
        &mut self,
        now: u64,
        wake: bool,
        pending: bool,
        agents_busy: bool,
        pending_wake: bool,
        aborted: bool,
    ) -> Option<journal::UserHandling> {
        if aborted || self.ended_gen == Some(self.turn_gen) || self.interrupted || pending {
            self.handling = None;
            return None;
        }
        let h = self.handling.as_mut()?;
        if h.user_gen != self.user_gen || h.active_turn_gen != self.turn_gen {
            return None;
        }
        let Some(elapsed_ms) = now.checked_sub(h.started_ms) else {
            self.handling = None;
            return None;
        };
        let pending_work = agents_busy || pending_wake;
        if !h.in_wake {
            if h.first_response_ms.is_some() {
                return None;
            }
            h.first_response_ms = Some(elapsed_ms);
            let continuations = h.continuations;
            if pending_work {
                // Agents are still working or have uncollected results awaiting wake:
                // report the confirmed first-response segment, and keep state only when
                // this prompt owns the async resumption (no pre-existing work).
                if !wake || !h.allow_async_final {
                    self.handling = None;
                }
                return Some(journal::UserHandling {
                    stage: "first_response",
                    first_response_ms: elapsed_ms,
                    final_response_ms: None,
                    last_turn_ms: None,
                    async_resumed: None,
                    agents_busy,
                    pending_wake,
                    wake_resumes: 0,
                    continuations,
                });
            }
            self.handling = None;
            return Some(journal::UserHandling {
                stage: "final",
                first_response_ms: elapsed_ms,
                final_response_ms: Some(elapsed_ms),
                last_turn_ms: None,
                async_resumed: Some(false),
                agents_busy: false,
                pending_wake: false,
                wake_resumes: 0,
                continuations,
            });
        }
        // Asynchronous wake resumption turn.
        if pending_work {
            // Intermediate wake response while agents are still running or results remain uncollected.
            return None;
        }
        let first_response_ms = h.first_response_ms?;
        let last_turn_ms = now.checked_sub(h.turn_started_ms);
        let wake_resumes = h.wake_resumes;
        let continuations = h.continuations;
        self.handling = None;
        Some(journal::UserHandling {
            stage: "final",
            first_response_ms,
            final_response_ms: Some(elapsed_ms),
            last_turn_ms,
            async_resumed: Some(true),
            agents_busy: false,
            pending_wake: false,
            wake_resumes,
            continuations,
        })
    }
}

fn default_true() -> bool {
    true
}

/// Per-user-message timing state kept atomically in `.route`.
/// Tracks only confirmed segments without storing any message content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(Hash))]
struct Handling {
    user_gen: u64,
    started_ms: u64,
    active_turn_gen: u64,
    turn_started_ms: u64,
    #[serde(default)]
    in_wake: bool,
    #[serde(default = "default_true")]
    allow_async_final: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_response_ms: Option<u64>,
    #[serde(default)]
    wake_resumes: u32,
    #[serde(default)]
    continuations: u32,
}

pub(super) fn is_synthetic_prompt(host: &str, text: &str) -> bool {
    host == "claude"
        && ["<system-reminder>", "<task-notification>"]
            .iter()
            .any(|tag| text.trim_start().starts_with(tag))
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
        metric: Option<journal::UserHandling>,
    },
}

pub(super) enum AsyncStop {
    Skip,
    Wake {
        id: String,
        unavailable: bool,
        finalize: bool,
        metric: Option<journal::UserHandling>,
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
    pub cwd: PathBuf,
    pub launch: String,
    /// The whole window was started read-only.
    pub limited: bool,
    pub pending: bool,
    /// Pi closes the server before it announces the next chat. The flag says
    /// whether it had to wait for agents.
    #[serde(default)]
    pub leaving: Option<bool>,
    #[serde(default)]
    pub phase: Phase,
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
    /// The chats and team calls of a Grok window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grok: Option<grok::Chats>,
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
    /// The message came during a turn, which can still pass it to the next one,
    /// or memory must not keep it.
    pub hidden: bool,
    /// Reliable user-handling latency metric emitted when a turn finalizes.
    pub metric: Option<journal::UserHandling>,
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
        grok: (host == "grok").then(|| grok::Chats::new(native)),
    };
    write(&path, &route)?;
    cmd.env(KEY, path);
    Ok(())
}

// Pi is spawned, whereas Claude, Codex and Grok replace the launcher with exec.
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
    Ok(known.clone().map(Route::serving))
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

    /// The only decision which turn an event comes from.
    ///
    /// Claude can start a turn without a prompt hook: for a shell command of the
    /// user and for a message queued during the previous turn, which was reported
    /// under the ID of that turn. It launches hooks in the order of events, but
    /// they can come here in any other. So an event is old if its hook was
    /// launched before the last accepted one, and an unknown turn is otherwise a
    /// new one. Both handlers of a Stop belong together, so only later work makes
    /// them old. Other CLIs announce every turn.
    fn origin(&self, h: &Hook) -> Origin {
        let claude = self.host == "claude";
        // Only a prompt or a new start attaches the chat again.
        if claude && (self.pending || self.phase == Phase::Detached) {
            return Origin::Old;
        }
        let Some(id) = turn_id_hash(h.input) else {
            return Origin::Current;
        };
        let active = self.turn.active_turn_id == Some(id);
        let last = match h.event {
            "Stop" if active => self.turn.worked,
            // Linux gives equal times to processes started within 10 ms. Then the
            // end of a turn is the last one, because it starts the listening.
            "PreToolUse" if active && matches!(self.phase, Phase::Stopped(_)) => {
                self.turn.changed.saturating_add(1)
            }
            _ => self.turn.changed,
        };
        if self.turn.replaced.contains(&id) || (claude && h.born.is_some_and(|born| born < last)) {
            return Origin::Old;
        }
        match self.turn.active_turn_id {
            _ if active => Origin::Current,
            _ if claude => Origin::New(id),
            Some(_) if h.event != "PreToolUse" => Origin::Old,
            _ => Origin::Current,
        }
    }

    /// Whether an event is old and must have no effect. Otherwise its turn is
    /// the current one afterwards.
    fn is_old(&mut self, h: &Hook) -> bool {
        let origin = self.origin(h);
        if let Origin::New(id) = origin {
            self.turn.advance(false, Some(id));
            self.turn.mark(h);
            // Unprompted turns (e.g. Claude shell commands or queued follow-ups)
            // have no reliable prompt timestamp and are not Parley wakeups.
            self.turn.handling = None;
            if h.born.is_none() && self.turn.private_gen.is_some() {
                // It can also be an earlier turn with a private message.
                self.turn.hide();
            }
            self.phase = Phase::Working(Some(id));
        }
        origin == Origin::Old
    }

    fn begin_handling(&mut self, now: u64, allow_async_final: bool) {
        self.turn.begin_handling(now, allow_async_final);
    }

    fn resume_handling(&mut self, now: u64) {
        self.turn.resume_handling(now);
    }

    fn finish_handling(
        &mut self,
        now: u64,
        agents_busy: bool,
        pending_wake: bool,
        aborted: bool,
    ) -> Option<journal::UserHandling> {
        self.turn.finish_handling(
            now,
            self.wake,
            self.pending,
            agents_busy,
            pending_wake,
            aborted,
        )
    }

    fn foreign(&self, native: &str) -> bool {
        !self.current.native.is_empty() && self.current.native != native
    }

    /// An asynchronous Stop handler starts waiting for the synchronous one.
    fn claim(&mut self, h: &Hook) -> Option<End> {
        if self.foreign(h.native) || self.is_old(h) {
            return None;
        }
        self.hooked = true;
        self.turn.mark(h);
        self.turn.async_count = self.turn.async_count.saturating_add(1);
        Some((self.turn.turn_gen, self.turn.async_count))
    }

    /// What the synchronous handler has decided, if it has already run.
    fn verdict(&self, h: &Hook, (turn_gen, seq): End) -> Option<AsyncStop> {
        if self.turn.turn_gen != turn_gen
            || self.pending
            || self.foreign(h.native)
            || self.origin(h) != Origin::Current
            || self.turn.sync_count > seq
        {
            return Some(AsyncStop::Skip);
        }
        (self.turn.sync_count == seq).then(|| {
            if self.turn.last_sync_continue {
                return AsyncStop::Skip;
            }
            AsyncStop::Wake {
                id: self.current.id.clone(),
                unavailable: self.current.unavailable.is_some(),
                finalize: false,
                metric: None,
            }
        })
    }

    /// The synchronous handler has not answered in time, so Claude has ended the
    /// turn without it.
    fn give_up(&mut self, h: &Hook, end: End, activity: Option<&Activity>) -> AsyncStop {
        self.give_up_at(h, end, activity, super::project::now())
    }

    fn give_up_at(
        &mut self,
        h: &Hook,
        end: End,
        activity: Option<&Activity>,
        now: u64,
    ) -> AsyncStop {
        if let Some(outcome) = self.verdict(h, end) {
            return outcome;
        }
        self.turn.expect_continuation = false;
        // Later Stops of this turn count on from here.
        self.turn.sync_count = end.1;
        self.turn.last_sync_continue = false;
        self.turn.timed_out_ms = now;
        self.observe(h);
        self.active = now;
        let finalize = self.turn.finish();
        let metric = if finalize {
            self.finish_handling(
                now,
                activity.is_some_and(Activity::working),
                activity.is_some_and(Activity::has_pending_wake),
                false,
            )
        } else {
            None
        };
        AsyncStop::Wake {
            id: self.current.id.clone(),
            unavailable: self.current.unavailable.is_some(),
            finalize,
            metric,
        }
    }

    /// Change the route after an event of the coordinator. None asks to wait for
    /// the hook that announces this chat.
    fn apply(&mut self, path: &Path, h: &Hook, expired: bool) -> Result<Option<Option<Seen>>> {
        self.apply_at(path, h, expired, super::project::now())
    }

    fn apply_at(
        &mut self,
        path: &Path,
        h: &Hook,
        expired: bool,
        now: u64,
    ) -> Result<Option<Option<Seen>>> {
        let Hook {
            native,
            event,
            input,
            ..
        } = *h;
        let claude = self.host == "claude";
        let start = event == "SessionStart";
        let prompt = event == "UserPromptSubmit";
        self.hooked = true;
        let mut notice = None;
        let mut switched = false;
        let mut continuation = false;
        let mut finalize = false;
        let mut stale_turn = false;
        let mut queued = false;
        let mut metric = None;
        if self.current.native != native {
            if !start && !(prompt && self.current.native.is_empty()) {
                let wait = prompt || event == "PreToolUse";
                return Ok((!wait || expired).then_some(None));
            }
            let team = self.current.id.clone();
            let was_empty = self.current.native.is_empty();
            notice = self.select(native)?;
            switched = true;
            if self.current.id != team {
                let _ = monitor::retarget(self.launcher, &self.current.id, path);
            }
            if was_empty && (prompt || (start && input["source"] != "compact")) {
                let signal = prompt
                    && super::wake::is_signal(&self.host, input["prompt"].as_str().unwrap_or(""));
                self.turn.advance(!signal, turn_id_hash(input));
            } else if prompt {
                self.turn.active_turn_id = turn_id_hash(input);
            }
            if prompt {
                let text = input["prompt"].as_str().unwrap_or("");
                if !super::wake::is_signal(&self.host, text)
                    && !is_synthetic_prompt(&self.host, text)
                {
                    let pre_existing = !path.as_os_str().is_empty()
                        && activity_at(path, &self.current.id).is_some_and(|a| a.pending_work());
                    self.begin_handling(now, !pre_existing);
                } else {
                    self.turn.handling = None;
                }
            } else {
                self.turn.handling = None;
            }
        } else if event == "SessionEnd"
            && matches!(input["reason"].as_str(), Some("clear" | "resume"))
        {
            self.pending = true;
            self.turn.handling = None;
        } else if prompt {
            let text = input["prompt"].as_str().unwrap_or("");
            let is_wake = super::wake::is_signal(&self.host, text);
            let synthetic = !is_wake && is_synthetic_prompt(&self.host, text);
            let expected = std::mem::take(&mut self.turn.expect_continuation);
            let incoming_tid = turn_id_hash(input);
            let forced = expected && text.trim() == CONTINUE_REASON;
            continuation =
                forced && (incoming_tid.is_none() || incoming_tid == self.turn.active_turn_id);
            let was_working = matches!(self.phase, Phase::Working(_));
            self.pending = false;
            self.leaving = None;
            if self.phase == Phase::Detached {
                self.phase = Phase::Unknown;
            }
            if forced && !continuation {
                // Under a new ID this is a new turn for the phase and memory,
                // but it must not reset the limit of forced continuations.
                let count = self.turn.forced;
                self.turn.advance(false, incoming_tid);
                self.turn.forced = count;
                if let Some(h) = self
                    .turn
                    .handling
                    .as_mut()
                    .filter(|h| h.user_gen == self.turn.user_gen)
                {
                    h.active_turn_gen = self.turn.turn_gen;
                } else {
                    self.turn.handling = None;
                }
            } else if !continuation {
                // A turn can be over before the hook of a queued message.
                queued =
                    claude && incoming_tid.is_some() && !matches!(self.origin(h), Origin::New(_));
                if !queued {
                    let same_turn_repeat = !claude
                        && incoming_tid.is_some()
                        && incoming_tid == self.turn.active_turn_id
                        && was_working;
                    let pre_existing_work = self
                        .turn
                        .handling
                        .as_ref()
                        .is_some_and(|h| h.first_response_ms.is_some())
                        || (!path.as_os_str().is_empty()
                            && activity_at(path, &self.current.id)
                                .is_some_and(|a| a.pending_work()));
                    self.turn.advance(!is_wake, incoming_tid);
                    self.turn.mark(h);
                    if same_turn_repeat {
                        // Repeated Codex UserPromptSubmit in the same turn_id must not
                        // reset the clock or double-count a wake resumption.
                        self.turn.keep_handling_same_turn(is_wake);
                    } else if is_wake {
                        self.resume_handling(now);
                    } else if synthetic || (was_working && incoming_tid.is_none()) {
                        // Overlapping prompt without a turn ID or synthetic reminder:
                        // cannot reliably attribute the next Stop.
                        self.turn.handling = None;
                    } else {
                        self.begin_handling(now, !pre_existing_work);
                    }
                } else {
                    if !is_wake {
                        self.turn.user_gen = self.turn.user_gen.saturating_add(1).max(1);
                        self.turn.forced = 0;
                    }
                    // Overlapping/queued prompt under the same turn ID is ambiguous.
                    self.turn.handling = None;
                }
                stale_turn = queued
                    && (incoming_tid != self.turn.active_turn_id
                        || !matches!(self.phase, Phase::Working(_)));
            }
        } else if event == "Quota" {
            self.pending = false;
            self.leaving = None;
            self.turn.advance(true, turn_id_hash(input));
            self.turn.handling = None;
        } else if start {
            self.pending = false;
            self.leaving = None;
            if input["source"] != "compact" {
                self.turn.advance(true, None);
                self.turn.mark(h);
                self.turn.handling = None;
            }
        } else if event == "PreToolUse" {
            stale_turn = self.is_old(h);
            if self.turn.active_turn_id.is_none() && !stale_turn {
                self.turn.active_turn_id = turn_id_hash(input);
            }
        } else if event == "BeforeSwitch" {
            let busy = status(&self.current.id).is_some_and(|(_, busy)| busy);
            self.leaving = Some(busy || self.leaving == Some(true));
        } else if event == "SwitchCancelled" {
            self.leaving = None;
        } else if matches!(event, "Interrupt" | "StopFailure") {
            stale_turn = self.is_old(h);
            if !stale_turn {
                self.turn.ended_gen = Some(self.turn.turn_gen);
                self.turn.expect_continuation = false;
                self.turn.interrupted |= event == "Interrupt";
                self.turn.handling = None;
            }
        } else if event == "Stop" {
            stale_turn = self.is_old(h);
            if !stale_turn {
                let aborted = input["aborted"] == true;
                if aborted {
                    self.turn.ended_gen = Some(self.turn.turn_gen);
                }
                self.turn.expect_continuation = false;
                finalize = self.turn.finish();
                if finalize {
                    let act =
                        (!aborted && self.turn.handling.is_some() && !path.as_os_str().is_empty())
                            .then(|| activity_at(path, &self.current.id))
                            .flatten();
                    metric = self.finish_handling(
                        now,
                        act.as_ref().is_some_and(Activity::working),
                        act.as_ref().is_some_and(Activity::has_pending_wake),
                        aborted,
                    );
                }
            }
        }
        if !continuation && !stale_turn {
            self.observe(h);
        }
        if !stale_turn {
            self.active = now;
        }
        Ok(Some(Some(Seen {
            id: self.current.id.clone(),
            notice,
            switched,
            unavailable: self.current.unavailable.is_some(),
            continuation,
            finalize,
            stale: stale_turn,
            hidden: queued,
            metric,
        })))
    }

    /// The synchronous Stop handler decides whether the turn goes on.
    fn end_sync(&mut self, h: &Hook, activity: Option<&Activity>, started: u64) -> SyncStop {
        self.end_sync_at(h, activity, started, super::project::now())
    }

    fn end_sync_at(
        &mut self,
        h: &Hook,
        activity: Option<&Activity>,
        started: u64,
        now: u64,
    ) -> SyncStop {
        if self.foreign(h.native) || self.is_old(h) {
            return SyncStop::Foreign;
        }
        self.hooked = true;
        if started <= self.turn.timed_out_ms {
            return SyncStop::End {
                id: self.current.id.clone(),
                unavailable: self.current.unavailable.is_some(),
                finalize: false,
                metric: None,
            };
        }
        let decision = should_continue(self, activity, &self.current.id, h.native, false, now);
        self.turn.sync_count = self.turn.sync_count.saturating_add(1);
        self.turn.last_sync_continue = matches!(decision, StopDecision::Continue);
        self.active = now;
        match decision {
            StopDecision::Continue => {
                let waits = activity.map_or(0, |a| a.waits);
                if waits != self.turn.forced_waits {
                    self.turn.forced = 0;
                    self.turn.forced_waits = waits;
                }
                self.turn.forced = self.turn.forced.saturating_add(1);
                self.turn.expect_continuation = true;
                if let Some(h) = self
                    .turn
                    .handling
                    .as_mut()
                    .filter(|h| h.active_turn_gen == self.turn.turn_gen)
                {
                    h.continuations = h.continuations.saturating_add(1);
                }
                SyncStop::Continue
            }
            StopDecision::End(_) => {
                self.turn.expect_continuation = false;
                self.observe(h);
                let finalize = self.turn.finish();
                let metric = if finalize {
                    self.finish_handling(
                        now,
                        activity.is_some_and(Activity::working),
                        activity.is_some_and(Activity::has_pending_wake),
                        false,
                    )
                } else {
                    None
                };
                SyncStop::End {
                    id: self.current.id.clone(),
                    unavailable: self.current.unavailable.is_some(),
                    finalize,
                    metric,
                }
            }
        }
    }

    fn observe(&mut self, h: &Hook) {
        if h.event == "PreToolUse" && matches!(self.phase, Phase::Stopped(_)) {
            // Another Stop hook made the turn go on. It will end once more.
            (self.turn.sync_count, self.turn.async_count) = (0, 0);
        }
        self.phase.observe(h.event, h.input);
        self.turn.mark(h);
    }

    /// Whether the message of a hook may change what the server listens to. The
    /// hook has changed the route before, and the window must still be as it has
    /// left it. Only a turn at work, an interrupt or a detached chat ends the
    /// listening. The end of a turn replaces the listener with its own.
    pub fn reflects(&self, event: &str, turn: &str) -> bool {
        let id = turn_id_hash(&serde_json::json!({"turn_id":turn}));
        if self.host != "claude" {
            return (event != "Stop" || !self.turn.interrupted)
                && id.is_none_or(|id| !self.turn.replaced.contains(&id));
        }
        (id.is_none() || id == self.turn.active_turn_id)
            && match event {
                // After an interrupt only the user starts the next turn.
                "Stop" => {
                    matches!(self.phase, Phase::Stopped(_))
                        && !self.pending
                        && !self.turn.interrupted
                }
                "UserPromptSubmit" | "PreToolUse" => matches!(self.phase, Phase::Working(_)),
                event => event != "StopFailure",
            }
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
        let back = notice_for(&self.host, &self.current.id);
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
        self.turn.handling = None;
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
    private: bool,
) -> Result<Option<Seen>> {
    let path = env_path()?;
    let deadline = Instant::now() + Duration::from_millis(500);
    let prompt = event == "UserPromptSubmit";
    let claude = host == "claude";
    let h = Hook::new(native, event, input);
    // Whether to save a message is decided when it comes.
    let hidden = claude
        && prompt
        && !private
        && !memory::enabled()
        && !super::wake::is_signal(host, input["prompt"].as_str().unwrap_or(""));
    loop {
        // None asks to wait for the hook that announces this chat.
        let seen = edit(&path, |r| {
            if !r.own(host) {
                return Ok(Some(None));
            }
            let expired = Instant::now() >= deadline;
            let mut seen = r.apply(&path, &h, expired)?;
            if hidden {
                r.turn.hide();
                if let Some(Some(seen)) = &mut seen {
                    seen.hidden = true;
                }
            }
            Ok(seen)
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
        Ok(r.clone().serving())
    })
}

/// Whether memory may save the turn that ends. See `Turn::is_public`.
pub(super) fn is_public(input: &serde_json::Value, memory: bool, typed: bool) -> Result<bool> {
    edit(&env_path()?, |r| Ok(r.turn.is_public(input, memory, typed)))
}

/// A server other than this one owns the current chat of Codex or Grok.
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
    let h = Hook::new(native, "Stop", input);
    if read(&path).is_ok_and(|r| !r.wake) {
        maybe_confirm_stale(&path);
    }
    edit(&path, |r| {
        if !r.own(host) {
            return Ok(SyncStop::Foreign);
        }
        let activity = activity_at(&path, &r.current.id);
        Ok(r.end_sync(&h, activity.as_ref(), started))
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
        let (event, born) = ("Stop", None);
        let h = Hook {
            native,
            event,
            input,
            born,
        };
        (r.origin(&h) != Origin::Current).then_some(&r.current)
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
    let h = Hook::new(native, "Stop", input);
    let Some(end) = edit(&path, |r| Ok(r.own(host).then(|| r.claim(&h)).flatten()))? else {
        return Ok(AsyncStop::Skip);
    };
    let deadline = Instant::now() + SYNC_STOP_WAIT;
    loop {
        if let Ok(r) = read(&path)
            && let Some(outcome) = r.verdict(&h, end)
        {
            return Ok(outcome);
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // Sync handler exceeded its 2 s timeout (killed by Claude) or never ran:
    // Claude ended the turn, so mark Stopped, finalize memory once and arm wake.
    edit(&path, |r| {
        let activity = r
            .turn
            .handling
            .is_some()
            .then(|| activity_at(&path, &r.current.id))
            .flatten();
        Ok(r.give_up(&h, end, activity.as_ref()))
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
    let h = Hook::new(native, "BeforeSettle", input);
    edit(&path, |r| {
        if !r.own(host) || r.foreign(native) || r.is_old(&h) {
            return Ok(StopDecision::End("foreign"));
        }
        r.hooked = true;
        let now = super::project::now();
        r.active = now;
        if aborted {
            r.turn.ended_gen = Some(r.turn.turn_gen);
            r.turn.handling = None;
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
            if let Some(handling) = r
                .turn
                .handling
                .as_mut()
                .filter(|handling| handling.active_turn_gen == r.turn.turn_gen)
            {
                handling.continuations = handling.continuations.saturating_add(1);
            }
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
    /// True when uncollected team events await a future wake even if no agent is busy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_wake: bool,
}

impl Activity {
    // A crashed MCP process must not leave Pi waiting on a stale flag.
    fn alive(&self) -> bool {
        self.pid > 0 && unsafe { libc::kill(self.pid as i32, 0) } == 0
    }

    pub(super) fn working(&self) -> bool {
        self.busy && self.alive()
    }

    pub(super) fn has_pending_wake(&self) -> bool {
        self.pending_wake && self.alive()
    }

    pub(super) fn pending_work(&self) -> bool {
        self.alive() && (self.busy || self.pending_wake)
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
    let Ok(Some(path)) = monitor::existing_directory() else {
        return false;
    };
    let Ok(dir) = std::fs::read_dir(path) else {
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

fn notice_for(host: &str, id: &str) -> Option<String> {
    let (true, busy) = status(id)? else {
        return None;
    };
    let message = if busy {
        "Agenci nadal pracują. Wyniki zostaną w poprzednim zespole."
    } else {
        "Poprzedni zespół został zapisany."
    };
    let hint = super::notify::return_hint(host, id);
    Some(format!("Parley · {message} Aby sprawdzić wyniki, {hint}."))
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
        grok: None,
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
            phase: super::Phase::Working(None),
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
            grok: None,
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
            pending_wake: false,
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
    fn only_replaced_or_earlier_turns_are_old() {
        use serde_json::json;
        let event = |id: &str| json!({"prompt_id":id});
        for host in ["claude", "codex", "pi"] {
            // Only Claude starts turns that it does not announce.
            let claude = host == "claude";
            for phase in [Phase::Working(None), Phase::Stopped(1), Phase::Unknown] {
                for (name, id, born, old) in [
                    ("Stop", "one", 4, true),
                    ("PreToolUse", "one", 4, true),
                    ("Stop", "two", 4, false),
                    ("PreToolUse", "two", 2, claude),
                    ("Stop", "two", 2, false),
                    ("Stop", "two", 0, claude),
                    ("Stop", "new", 4, !claude),
                    ("PreToolUse", "new", 4, false),
                    ("Interrupt", "new", 4, !claude),
                    ("Stop", "new", 2, true),
                    ("PreToolUse", "new", 2, claude),
                ] {
                    let mut r = sample_route();
                    r.host = host.into();
                    r.turn.advance(true, turn_id_hash(&event("one")));
                    r.turn.advance(true, turn_id_hash(&event("two")));
                    r.turn.worked = 1;
                    r.turn.changed = 3;
                    r.phase = phase;
                    let user = r.turn.user_gen;
                    let case = format!("{host} {name} {id} {born}");
                    assert_eq!(
                        r.is_old(&Hook {
                            native: "",
                            event: name,
                            input: &event(id),
                            born: Some(born)
                        }),
                        old,
                        "{case}"
                    );
                    assert_eq!(r.turn.user_gen, user);
                }
            }
        }
        let mut r = sample_route();
        for n in 0..100 {
            r.turn.advance(true, turn_id_hash(&event(&n.to_string())));
        }
        assert_eq!(r.turn.replaced.len(), REPLACED_TURNS);
        for change in [
            |r: &mut Route| r.pending = true,
            |r: &mut Route| r.phase = Phase::Detached,
        ] {
            change(&mut r);
            assert!(r.is_old(&Hook {
                native: "",
                event: "Stop",
                input: &event("new"),
                born: None
            }));
            (r.pending, r.phase) = (false, Phase::Unknown);
        }
    }

    /// A short name of a state that the models have already checked.
    fn fingerprint(route: &mut Route, rest: impl std::hash::Hash) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        if let Phase::Stopped(at) = &mut route.phase {
            *at = 1;
        }
        // Nothing else of the route changes there.
        let saved_handling = route.turn.handling.take();
        let mut h = DefaultHasher::new();
        (&route.turn, &route.phase, route.pending, rest).hash(&mut h);
        route.turn.handling = saved_handling;
        h.finish()
    }

    /// Every order in which the hooks of two turns can reach the route and the
    /// server. Claude launches them in the order of events, and each one changes
    /// the route before it sends its message.
    mod orders {
        use super::*;
        use serde_json::json;
        use std::collections::HashMap;

        #[derive(Clone, Copy, PartialEq)]
        struct Event {
            event: &'static str,
            turn: &'static str,
            /// The asynchronous handler of a Stop, which can listen for a signal.
            listens: bool,
        }

        #[derive(Clone, Debug, Hash, PartialEq)]
        enum Step {
            Launched,
            /// The asynchronous handler waits for the synchronous one.
            Claimed(End),
            Sends,
            Done,
        }

        #[derive(Clone)]
        struct World {
            route: Route,
            steps: Vec<Step>,
            /// The hook that listens for a signal.
            listener: Option<usize>,
            /// The order of steps so far, for a failed test.
            order: Vec<usize>,
            /// How many hooks in a row get the same time of start. 0 means that the
            /// system does not tell it.
            tied: u64,
        }

        /// One step of a hook, as in `hook`, `stop_sync` and `stop_async_wait`.
        /// `quiet` means that the other hooks have nothing more to do.
        fn step(w: &mut World, hooks: &[Event], i: usize, quiet: bool) -> bool {
            let hook = &hooks[i];
            let input = json!({"prompt_id":hook.turn,"prompt":"text"});
            let h = Hook {
                native: "chat-1",
                event: hook.event,
                input: &input,
                born: (i as u64 + w.tied).checked_div(w.tied),
            };
            let r = &mut w.route;
            w.steps[i] = match w.steps[i] {
                Step::Launched if hook.listens => match r.claim(&h) {
                    Some(end) => Step::Claimed(end),
                    None => Step::Done,
                },
                Step::Claimed(end) => match r.verdict(&h, end) {
                    None if !quiet => return false,
                    None => {
                        r.give_up(&h, end, None);
                        r.turn.timed_out_ms = 0;
                        Step::Sends
                    }
                    Some(AsyncStop::Skip) => Step::Done,
                    Some(AsyncStop::Wake { .. }) => Step::Sends,
                },
                Step::Launched if hook.event == "Stop" => {
                    r.end_sync(&h, None, 1);
                    Step::Done
                }
                Step::Launched => {
                    if matches!(r.apply(Path::new(""), &h, true), Ok(Some(Some(seen))) if seen.stale)
                    {
                        Step::Done
                    } else {
                        Step::Sends
                    }
                }
                Step::Sends => {
                    if r.reflects(hook.event, hook.turn) {
                        w.listener = hook.listens.then_some(i);
                    }
                    Step::Done
                }
                Step::Done => return false,
            };
            true
        }

        /// Try every order and return their number. Different orders often lead to
        /// the same state, which is checked once.
        fn all(
            mut w: World,
            hooks: &[Event],
            expected: Option<&str>,
            seen: &mut HashMap<u64, u128>,
        ) -> u128 {
            let key = fingerprint(&mut w.route, (&w.steps, w.listener));
            if let Some(orders) = seen.get(&key) {
                return *orders;
            }
            let mut orders = 0;
            for (quiet, i) in (0..2 * hooks.len()).map(|n| (n >= hooks.len(), n % hooks.len())) {
                if quiet && i == 0 && orders > 0 {
                    break;
                }
                // Claude waits for a prompt hook before anything else happens.
                let waits = |(h, s): (&Event, &Step)| {
                    h.event == "UserPromptSubmit" && !matches!(s, Step::Done)
                };
                if w.steps[i] == Step::Done || hooks[..i].iter().zip(&w.steps).any(waits) {
                    continue;
                }
                let mut next = w.clone();
                next.order.push(i);
                if step(&mut next, hooks, i, quiet) {
                    orders += all(next, hooks, expected, seen);
                }
            }
            if orders == 0 {
                let events = hooks.iter().map(|h| (h.event, h.turn));
                let case = (events.collect::<Vec<_>>(), &w.order);
                let done = w.steps.iter().all(|s| matches!(s, Step::Done));
                assert!(done, "{case:?} {:?}", w.steps);
                // With equal times a needless signal is better than a lost one.
                if expected.is_some() || w.tied < 2 {
                    assert_eq!(w.listener.map(|i| hooks[i].turn), expected, "{case:?}");
                }
                orders = 1;
            }
            seen.insert(key, orders);
            orders
        }

        fn check(every: bool) {
            let hooks_of = |event, turn| match event {
                "Stop" => vec![(event, turn, false), (event, turn, true)],
                "" => vec![],
                event => vec![(event, turn, false)],
            };
            let mut cases = vec![];
            // Esc can come during the handlers of a Stop, and a Stop hook of the
            // user can make the turn go on.
            let ends: [&[&str]; 6] = [
                &["Stop"],
                &["Interrupt"],
                &[],
                &["Stop", "Interrupt"],
                &["Stop", "PreToolUse"],
                &["Stop", "PreToolUse", "Stop"],
            ];
            // A turn without a prompt hook before both, and the same for the second.
            for earlier in ["", "Stop"] {
                for prompt in ["", "UserPromptSubmit"] {
                    for tools in [
                        ["", ""],
                        ["PreToolUse", ""],
                        ["", "PreToolUse"],
                        ["PreToolUse"; 2],
                    ] {
                        for (first, second) in ends.iter().flat_map(|a| ends.map(|b| (*a, b))) {
                            if [prompt, tools[1]] == [""; 2] && second.is_empty() {
                                continue;
                            }
                            let one = ["UserPromptSubmit", tools[0]]
                                .into_iter()
                                .chain(first.iter().copied());
                            let two = [prompt, tools[1]].into_iter().chain(second.iter().copied());
                            let hooks: Vec<Event> = [(earlier, "zero")]
                                .into_iter()
                                .chain(one.map(|e| (e, "one")))
                                .chain(two.map(|e| (e, "two")))
                                .flat_map(|(event, turn)| hooks_of(event, turn))
                                .map(|(event, turn, listens)| Event {
                                    event,
                                    turn,
                                    listens,
                                })
                                .collect();
                            // More hooks only repeat the same and take minutes.
                            let resumed = first.iter().chain(second).any(|e| *e == "PreToolUse");
                            let most = match (every, resumed) {
                                (false, _) => 7,
                                (true, true) => 9,
                                (true, false) => 10,
                            };
                            if hooks.len() > most {
                                continue;
                            }
                            // Without the start of a hook its ID has to be enough for
                            // the ends of turns.
                            let simple = [earlier, tools[0], tools[1]] == [""; 3];
                            for tied in [1, 2, 3, 0] {
                                if tied == 0 && !(simple && [first, second] == [["Stop"]; 2]) {
                                    continue;
                                }
                                if tied > 1 && hooks.len() > 7 {
                                    continue;
                                }
                                let mut route = sample_route();
                                (route.wake, route.phase) = (true, Phase::Unknown);
                                let w = World {
                                    route,
                                    steps: vec![Step::Launched; hooks.len()],
                                    listener: None,
                                    order: vec![],
                                    tied,
                                };
                                let expected = (second.last() == Some(&"Stop")).then_some("two");
                                cases.push((w, hooks.clone(), expected));
                            }
                        }
                    }
                }
            }
            let run = &|part| {
                let cases = cases.iter().skip(part).step_by(4);
                cases
                    .map(|(w, hooks, expected)| {
                        all(w.clone(), hooks, *expected, &mut HashMap::new())
                    })
                    .sum::<u128>()
            };
            let total: u128 = std::thread::scope(|s| {
                let parts = [0, 1, 2, 3].map(|part| s.spawn(move || run(part)));
                parts.map(|t| t.join().unwrap()).iter().sum()
            });
            println!("{} cases, {total} orders", cases.len());
        }

        #[test]
        fn a_stopped_manager_always_listens_and_a_busy_or_interrupted_one_never() {
            check(false);
        }

        /// Run it with --release, a debug build needs minutes.
        #[test]
        #[ignore = "all cases, slow"]
        fn a_stopped_manager_listens_in_every_case() {
            check(true);
        }
    }

    /// Every order of the handlers of Stop while the user sends three messages and
    /// switches the memory on and off. No answer to a message sent with memory off
    /// may ever be saved.
    mod privacy {
        use super::*;
        use serde_json::json;
        use std::collections::HashSet;

        #[derive(Clone, Copy, Debug)]
        enum Act {
            Switch,
            /// A message reported under the ID of this turn.
            Message(usize, usize),
            /// The end of a turn, for the synchronous or the other handler.
            Stop(usize, bool),
        }

        #[derive(Clone, Debug, Hash, PartialEq)]
        enum Step {
            Waits,
            Claimed(End),
            /// As in `late_stop`.
            Late,
            Finishes,
            /// The transcript is read after the memory switch.
            Judges(bool),
            Done,
        }

        #[derive(Clone)]
        struct World {
            route: Route,
            steps: Vec<Step>,
            memory: bool,
            private: [bool; 3],
            /// Turns whose end has found the memory off.
            ended: [bool; 3],
            saved: [bool; 3],
        }

        struct Case {
            acts: Vec<Act>,
            /// The turn that answers each message.
            turns: [usize; 3],
            /// Whether the user has typed the first message of each turn.
            typed: [bool; 3],
            ids: bool,
            born: bool,
        }

        fn step(w: &mut World, case: &Case, i: usize, quiet: bool) -> bool {
            let (event, turn) = match case.acts[i] {
                Act::Switch => {
                    w.memory = !w.memory;
                    w.steps[i] = Step::Done;
                    return true;
                }
                Act::Message(_, turn) => ("UserPromptSubmit", turn),
                Act::Stop(turn, _) => ("Stop", turn),
            };
            let input = match case.ids {
                true => json!({"prompt_id":turn.to_string(),"prompt":"text"}),
                false => json!({"prompt":"text"}),
            };
            let h = Hook {
                native: "chat-1",
                event,
                input: &input,
                born: case.born.then_some(i as u64 + 1),
            };
            let r = &mut w.route;
            w.steps[i] = match (&w.steps[i], case.acts[i]) {
                (Step::Waits, Act::Message(message, _)) => {
                    let _ = r.apply(Path::new(""), &h, true).unwrap();
                    if !w.memory {
                        r.turn.hide();
                        w.private[message] = true;
                    }
                    Step::Done
                }
                (Step::Waits, Act::Stop(_, true)) => match r.end_sync(&h, None, 1) {
                    SyncStop::End { finalize: true, .. } => Step::Finishes,
                    SyncStop::Foreign => Step::Late,
                    _ => Step::Done,
                },
                (Step::Waits, _) => r.claim(&h).map_or(Step::Late, Step::Claimed),
                (Step::Claimed(end), _) => match r.verdict(&h, *end) {
                    None if !quiet => return false,
                    None => {
                        let outcome = r.give_up(&h, *end, None);
                        r.turn.timed_out_ms = 0;
                        match outcome {
                            AsyncStop::Wake { finalize: true, .. } => Step::Finishes,
                            _ => Step::Done,
                        }
                    }
                    Some(AsyncStop::Wake { .. }) => Step::Done,
                    Some(AsyncStop::Skip) => Step::Late,
                },
                (Step::Late, _) => {
                    let h = Hook { born: None, ..h };
                    match case.ids && r.origin(&h) != Origin::Current {
                        true => Step::Finishes,
                        false => Step::Done,
                    }
                }
                (Step::Finishes, _) => Step::Judges(w.memory),
                (Step::Judges(memory), _) => {
                    let typed = case.ids && case.typed[turn];
                    let saved = r.turn.is_public(&input, *memory, typed);
                    assert!(!(saved && w.ended[turn]), "{:?} {turn}", case.acts);
                    w.saved[turn] |= saved;
                    w.ended[turn] |= !*memory;
                    Step::Done
                }
                (Step::Done, _) => return false,
            };
            true
        }

        fn leaks(w: &World, case: &Case) -> bool {
            (0..3).any(|m| w.private[m] && w.saved[case.turns[m]])
        }

        fn all(mut w: World, case: &Case, seen: &mut HashSet<u64>) {
            let key = fingerprint(&mut w.route, (&w.steps, w.private, w.ended, w.saved));
            if !seen.insert(key) {
                return;
            }
            let (acts, turns, typed) = (&case.acts, case.turns, case.typed);
            let mode = (case.ids, case.born, &w.steps);
            assert!(!leaks(&w, case), "{acts:?} {turns:?} {typed:?} {mode:?}");
            let mut moved = false;
            for (quiet, i) in (0..2 * acts.len()).map(|n| (n >= acts.len(), n % acts.len())) {
                if quiet && moved && i == 0 {
                    break;
                }
                // The user does one thing after another. Only a Stop can be late.
                let done = |(a, s): (&Act, &Step)| matches!(a, Act::Stop(..)) || *s == Step::Done;
                if w.steps[i] == Step::Done || !acts[..i].iter().zip(&w.steps).all(done) {
                    continue;
                }
                let mut next = w.clone();
                if step(&mut next, case, i, quiet) {
                    moved = true;
                    all(next, case, seen);
                }
            }
        }

        /// Messages as (the turn during which it was typed, the turn that answers it).
        fn cases(every: bool) -> Vec<Case> {
            let mut cases = vec![];
            for second in [(None, 1), (Some(0), 1), (Some(0), 0)] {
                let last = second.1;
                let mut thirds = vec![(None, last + 1), (Some(last), last + 1), (Some(last), last)];
                if second == (Some(0), 1) {
                    // Both wait for the end of the first turn, or get one answer.
                    thirds.extend([(Some(0), 2), (Some(0), 1)]);
                }
                for third in thirds {
                    let messages = [(None, 0), second, third];
                    let turns = messages.map(|(_, turn)| turn);
                    let typed = [0, 1, 2].map(|turn| messages.contains(&(None, turn)));
                    // How many times the memory is switched before each message.
                    for switches in (0..27).map(|n| [n / 9, n / 3 % 3, n % 3]) {
                        if !every && switches.contains(&2) {
                            continue;
                        }
                        let mut acts = vec![];
                        for turn in 0..=third.1 {
                            for (i, (during, answer)) in messages.into_iter().enumerate() {
                                if during.unwrap_or(answer) == turn {
                                    acts.extend([Act::Switch].repeat(switches[i]));
                                    acts.push(Act::Message(i, turn));
                                }
                            }
                            acts.push(Act::Stop(turn, true));
                            // Most often only the first turn is late.
                            if every || turn == 0 {
                                acts.push(Act::Stop(turn, false));
                            }
                        }
                        // At the end it is on, sometimes after a break.
                        let odd = switches.iter().sum::<usize>() % 2;
                        acts.extend([Act::Switch].repeat(if every { 2 - odd } else { odd }));
                        for (ids, born) in [(true, true), (true, false), (false, true)] {
                            let queued = second == (Some(0), 1) && third == (None, 2);
                            if !every && !(ids && (born || queued)) {
                                continue;
                            }
                            let acts = acts.clone();
                            cases.push(Case {
                                acts,
                                turns,
                                typed,
                                ids,
                                born,
                            });
                        }
                    }
                }
            }
            cases
        }

        fn start(case: &Case) -> World {
            let mut route = sample_route();
            (route.wake, route.phase) = (true, Phase::Unknown);
            World {
                route,
                steps: vec![Step::Waits; case.acts.len()],
                memory: true,
                private: [false; 3],
                ended: [false; 3],
                saved: [false; 3],
            }
        }

        fn check(every: bool) {
            let cases = cases(every);
            let states: usize = std::thread::scope(|s| {
                let parts = [0, 1, 2, 3].map(|part| {
                    let cases = cases.iter().skip(part).step_by(4);
                    s.spawn(|| {
                        cases
                            .map(|case| {
                                let mut seen = HashSet::new();
                                all(start(case), case, &mut seen);
                                seen.len()
                            })
                            .sum::<usize>()
                    })
                });
                parts.map(|t| t.join().unwrap()).iter().sum()
            });
            println!("{} cases, {states} states", cases.len());
        }

        #[test]
        fn no_order_of_hooks_saves_a_message_sent_with_memory_off() {
            check(false);
        }

        /// Run it with --release, a debug build needs several minutes.
        #[test]
        #[ignore = "all cases, slow"]
        fn no_order_of_hooks_saves_such_a_message_in_any_case() {
            check(true);
        }

        #[test]
        fn a_typed_message_with_memory_on_is_saved_also_after_a_private_one() {
            for case in cases(true).iter().filter(|case| case.ids) {
                let mut w = start(case);
                let mut on = [false; 3];
                for i in 0..case.acts.len() {
                    if let Act::Stop(turn, true) = case.acts[i] {
                        on[turn] = w.memory;
                    }
                    while w.steps[i] != Step::Done {
                        step(&mut w, case, i, true);
                    }
                }
                for turn in (0..=case.turns[2]).filter(|turn| case.typed[*turn] && on[*turn]) {
                    // Also a private one that still waits for its turn.
                    let during = |m: usize| {
                        case.turns[m] == turn
                            || case
                                .acts
                                .iter()
                                .any(|a| matches!(a, Act::Message(n, t) if (*n, *t) == (m, turn)))
                    };
                    let private = (0..3).any(|m| w.private[m] && during(m));
                    assert_eq!(w.saved[turn], !private, "{:?} {turn}", case.acts);
                }
            }
        }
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
                pending_wake: false,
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
                    pending_wake: false,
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
                pending_wake: false,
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
                pending_wake: false,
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

    #[test]
    fn user_handling_distinguishes_sync_and_async_wake_responses() {
        use serde_json::json;
        let mut r = sample_route();
        r.wake = true;
        r.phase = Phase::Unknown;
        let prompt = |id: &str, text: &str| json!({"prompt_id": id, "prompt": text});
        let stop = |id: &str| json!({"prompt_id": id});

        // 1. Synchronous turn with no busy agents -> single final metric.
        let p1 = prompt("p1", "hello");
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &p1,
                born: Some(1),
            },
            true,
            1_000,
        )
        .unwrap();
        let s1 = stop("p1");
        let SyncStop::End {
            finalize, metric, ..
        } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &s1,
                born: Some(2),
            },
            None,
            2_400,
            2_500,
        )
        else {
            panic!("expected End");
        };
        assert!(finalize);
        assert_eq!(
            metric,
            Some(journal::UserHandling {
                stage: "final",
                first_response_ms: 1_500,
                final_response_ms: Some(1_500),
                last_turn_ms: None,
                async_resumed: Some(false),
                agents_busy: false,
                pending_wake: false,
                wake_resumes: 0,
                continuations: 0,
            })
        );

        // 2. Async wake flow: first response while busy -> intermediate busy wake (no final)
        //    -> second wake when idle -> final response with both first and final durations.
        let p2 = prompt("p2", "spawn team");
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &p2,
                born: Some(3),
            },
            true,
            10_000,
        )
        .unwrap();
        let busy = sample_activity(12_000);
        let s2 = stop("p2");
        let SyncStop::End {
            finalize, metric, ..
        } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &s2,
                born: Some(4),
            },
            Some(&busy),
            11_900,
            12_000,
        )
        else {
            panic!("expected End");
        };
        assert!(finalize);
        assert_eq!(
            metric,
            Some(journal::UserHandling {
                stage: "first_response",
                first_response_ms: 2_000,
                final_response_ms: None,
                last_turn_ms: None,
                async_resumed: None,
                agents_busy: true,
                pending_wake: false,
                wake_resumes: 0,
                continuations: 0,
            })
        );

        // Wake 1 arrives, manager spawns another agent -> still busy at Stop -> no final yet.
        let w1 = prompt("w1", super::super::wake::SIGNAL);
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &w1,
                born: Some(5),
            },
            true,
            30_000,
        )
        .unwrap();
        let sw1 = stop("w1");
        let SyncStop::End {
            finalize, metric, ..
        } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &sw1,
                born: Some(6),
            },
            Some(&busy),
            32_900,
            33_000,
        )
        else {
            panic!("expected End");
        };
        assert!(finalize);
        assert_eq!(metric, None);

        // Wake 2 arrives, all agents done -> final metric emitted.
        let w2 = prompt("w2", super::super::wake::SIGNAL);
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &w2,
                born: Some(7),
            },
            true,
            50_000,
        )
        .unwrap();
        let mut idle = busy.clone();
        idle.busy = false;
        let sw2 = stop("w2");
        let SyncStop::End {
            finalize, metric, ..
        } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &sw2,
                born: Some(8),
            },
            Some(&idle),
            53_400,
            53_500,
        )
        else {
            panic!("expected End");
        };
        assert!(finalize);
        assert_eq!(
            metric,
            Some(journal::UserHandling {
                stage: "final",
                first_response_ms: 2_000,
                final_response_ms: Some(43_500),
                last_turn_ms: Some(3_500),
                async_resumed: Some(true),
                agents_busy: false,
                pending_wake: false,
                wake_resumes: 2,
                continuations: 0,
            })
        );

        // 3. A stray wake after finalization is NOT attributed to the finished prompt.
        let w3 = prompt("w3", super::super::wake::SIGNAL);
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &w3,
                born: Some(9),
            },
            true,
            60_000,
        )
        .unwrap();
        let sw3 = stop("w3");
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &sw3,
                born: Some(10),
            },
            Some(&idle),
            61_000,
            61_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(metric, None);
    }

    #[test]
    fn user_handling_rejects_cancellations_overlaps_unprompted_and_duplicates() {
        use serde_json::json;
        let prompt = |id: &str, text: &str| json!({"prompt_id": id, "prompt": text});
        let stop = |id: &str| json!({"prompt_id": id});

        // 1. Forced continuation (Codex fallback with new turn_id) preserves start time
        //    and counts continuations without premature emission.
        let mut r = sample_route();
        r.host = "codex".into();
        r.wake = false;
        r.phase = Phase::Unknown;
        let p1 = json!({"turn_id": "t1", "prompt": "work"});
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &p1,
                born: Some(1),
            },
            true,
            1_000,
        )
        .unwrap();
        let busy = sample_activity(3_000);
        let s1 = json!({"turn_id": "t1"});
        assert!(matches!(
            r.end_sync_at(
                &Hook {
                    native: "chat-1",
                    event: "Stop",
                    input: &s1,
                    born: Some(2),
                },
                Some(&busy),
                2_900,
                3_000,
            ),
            SyncStop::Continue
        ));
        let cont = json!({"turn_id": "t2", "prompt": CONTINUE_REASON});
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &cont,
                born: Some(3),
            },
            true,
            3_100,
        )
        .unwrap();
        let mut idle = busy.clone();
        idle.busy = false;
        let s2 = json!({"turn_id": "t2"});
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &s2,
                born: Some(4),
            },
            Some(&idle),
            7_900,
            8_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(
            metric,
            Some(journal::UserHandling {
                stage: "final",
                first_response_ms: 7_000,
                final_response_ms: Some(7_000),
                last_turn_ms: None,
                async_resumed: Some(false),
                agents_busy: false,
                pending_wake: false,
                wake_resumes: 0,
                continuations: 1,
            })
        );

        // 2. Fallback mode ending while agents are still busy (e.g. asked) emits only
        //    first_response and clears state so no later wake can attach.
        let p2 = json!({"turn_id": "t3", "prompt": "ask"});
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &p2,
                born: Some(5),
            },
            true,
            10_000,
        )
        .unwrap();
        let mut asked = sample_activity(12_000);
        asked.asked = true;
        let s3 = json!({"turn_id": "t3"});
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &s3,
                born: Some(6),
            },
            Some(&asked),
            11_900,
            12_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(
            metric,
            Some(journal::UserHandling {
                stage: "first_response",
                first_response_ms: 2_000,
                final_response_ms: None,
                last_turn_ms: None,
                async_resumed: None,
                agents_busy: true,
                pending_wake: false,
                wake_resumes: 0,
                continuations: 0,
            })
        );
        assert!(r.turn.handling.is_none());

        // 3. Interrupt / StopFailure / aborted cancels measurement; subsequent Stop emits None.
        let mut r = sample_route();
        r.wake = true;
        r.phase = Phase::Unknown;
        for cancel_event in ["Interrupt", "StopFailure"] {
            let pid = format!("cancel-{cancel_event}");
            let p = prompt(&pid, "do thing");
            r.apply_at(
                Path::new(""),
                &Hook {
                    native: "chat-1",
                    event: "UserPromptSubmit",
                    input: &p,
                    born: Some(10),
                },
                true,
                20_000,
            )
            .unwrap();
            let c = stop(&pid);
            r.apply_at(
                Path::new(""),
                &Hook {
                    native: "chat-1",
                    event: cancel_event,
                    input: &c,
                    born: Some(11),
                },
                true,
                21_000,
            )
            .unwrap();
            let SyncStop::End { metric, .. } = r.end_sync_at(
                &Hook {
                    native: "chat-1",
                    event: "Stop",
                    input: &c,
                    born: Some(12),
                },
                None,
                21_900,
                22_000,
            ) else {
                panic!("expected End");
            };
            assert_eq!(metric, None, "{cancel_event}");
        }

        // 4. Overlapping queued prompt on Claude invalidates measurement.
        let p = prompt("q1", "first");
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &p,
                born: Some(20),
            },
            true,
            30_000,
        )
        .unwrap();
        let queued = prompt("q1", "second while working");
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &queued,
                born: Some(21),
            },
            true,
            31_000,
        )
        .unwrap();
        let sq = stop("q1");
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &sq,
                born: Some(22),
            },
            None,
            31_900,
            32_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(metric, None);

        // 5. Dual Stop race (async give_up wins, then zombie sync Stop arrives) -> at most one metric.
        let p = prompt("race1", "check race");
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &p,
                born: Some(30),
            },
            true,
            40_000,
        )
        .unwrap();
        let sr = stop("race1");
        let h_async = Hook {
            native: "chat-1",
            event: "Stop",
            input: &sr,
            born: Some(31),
        };
        let end = r.claim(&h_async).unwrap();
        let AsyncStop::Wake {
            finalize, metric, ..
        } = r.give_up_at(&h_async, end, None, 43_000)
        else {
            panic!("expected Wake");
        };
        assert!(finalize);
        assert_eq!(metric.as_ref().map(|m| m.first_response_ms), Some(3_000));
        // Zombie sync Stop started before timeout -> finalize=false, metric=None.
        let SyncStop::End {
            finalize, metric, ..
        } = r.end_sync_at(&h_async, None, 40_500, 43_500)
        else {
            panic!("expected End");
        };
        assert!(!finalize);
        assert_eq!(metric, None);

        // 6. Unprompted Claude turn (Origin::New on Stop) emits None.
        let su = stop("unprompted-1");
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &su,
                born: Some(40),
            },
            None,
            50_000,
            50_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(metric, None);

        // 7. Synthetic Claude <task-notification> prompt is not measured as a user prompt.
        let syn = prompt("syn-1", "<task-notification>done</task-notification>");
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &syn,
                born: Some(50),
            },
            true,
            60_000,
        )
        .unwrap();
        let ss = stop("syn-1");
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &ss,
                born: Some(51),
            },
            None,
            61_000,
            61_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(metric, None);
    }

    #[test]
    fn user_handling_rejects_cross_prompt_wake_pending_result_final_and_codex_repeat() {
        use serde_json::json;
        let prompt = |id: &str, text: &str| json!({"prompt_id": id, "prompt": text});
        let stop = |id: &str| json!({"prompt_id": id});

        // 1. Prompt A spawns agents -> independent prompt B arrives while A is working ->
        //    B gets first_response only and clears state; A's later wake is NOT attributed to B.
        let mut r = sample_route();
        r.wake = true;
        r.phase = Phase::Unknown;
        let pa = prompt("a1", "start agents");
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &pa,
                born: Some(1),
            },
            true,
            1_000,
        )
        .unwrap();
        let busy = sample_activity(2_000);
        let sa = stop("a1");
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &sa,
                born: Some(2),
            },
            Some(&busy),
            1_900,
            2_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(metric.as_ref().map(|m| m.stage), Some("first_response"));

        // Independent prompt B arrives while A's agents are still working.
        let pb = prompt("b1", "quick unrelated question");
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &pb,
                born: Some(3),
            },
            true,
            5_000,
        )
        .unwrap();
        let sb = stop("b1");
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &sb,
                born: Some(4),
            },
            Some(&busy),
            6_400,
            6_500,
        ) else {
            panic!("expected End");
        };
        assert_eq!(
            metric,
            Some(journal::UserHandling {
                stage: "first_response",
                first_response_ms: 1_500,
                final_response_ms: None,
                last_turn_ms: None,
                async_resumed: None,
                agents_busy: true,
                pending_wake: false,
                wake_resumes: 0,
                continuations: 0,
            })
        );
        // A's wake arrives later -> must NOT be attributed to B.
        let wa = prompt("wa1", super::super::wake::SIGNAL);
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &wa,
                born: Some(5),
            },
            true,
            20_000,
        )
        .unwrap();
        let mut idle = busy.clone();
        idle.busy = false;
        let swa = stop("wa1");
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &swa,
                born: Some(6),
            },
            Some(&idle),
            21_000,
            21_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(metric, None);

        // 2. Ready uncollected result (busy=false, pending_wake=true) at Stop excludes final
        //    until the wake collects it.
        let p2 = prompt("p-pending", "fast agent");
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &p2,
                born: Some(10),
            },
            true,
            30_000,
        )
        .unwrap();
        let mut pending_only = idle.clone();
        pending_only.pending_wake = true;
        let sp2 = stop("p-pending");
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &sp2,
                born: Some(11),
            },
            Some(&pending_only),
            31_400,
            31_500,
        ) else {
            panic!("expected End");
        };
        assert_eq!(
            metric,
            Some(journal::UserHandling {
                stage: "first_response",
                first_response_ms: 1_500,
                final_response_ms: None,
                last_turn_ms: None,
                async_resumed: None,
                agents_busy: false,
                pending_wake: true,
                wake_resumes: 0,
                continuations: 0,
            })
        );
        // Wake collects result -> now pending_wake=false -> emits final.
        let wp2 = prompt("w-pending", super::super::wake::SIGNAL);
        r.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &wp2,
                born: Some(12),
            },
            true,
            35_000,
        )
        .unwrap();
        let swp2 = stop("w-pending");
        let SyncStop::End { metric, .. } = r.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &swp2,
                born: Some(13),
            },
            Some(&idle),
            36_900,
            37_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(
            metric,
            Some(journal::UserHandling {
                stage: "final",
                first_response_ms: 1_500,
                final_response_ms: Some(7_000),
                last_turn_ms: Some(2_000),
                async_resumed: Some(true),
                agents_busy: false,
                pending_wake: false,
                wake_resumes: 1,
                continuations: 0,
            })
        );

        // 3. Repeated Codex UserPromptSubmit in the same turn_id (both initial and wake)
        //    preserves the original start timestamp and wake_resumes count.
        let mut rc = sample_route();
        rc.host = "codex".into();
        rc.wake = true;
        rc.phase = Phase::Unknown;
        let cp1 = json!({"turn_id": "ct1", "prompt": "codex task"});
        rc.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &cp1,
                born: Some(1),
            },
            true,
            100_000,
        )
        .unwrap();
        // Repeated UserPromptSubmit in same turn_id 3s later must NOT reset started_ms!
        rc.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &cp1,
                born: Some(2),
            },
            true,
            103_000,
        )
        .unwrap();
        let cs1 = json!({"turn_id": "ct1"});
        let SyncStop::End { metric, .. } = rc.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &cs1,
                born: Some(3),
            },
            Some(&busy),
            104_900,
            105_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(metric.as_ref().map(|m| m.first_response_ms), Some(5_000));

        // Wake turn with repeated UserPromptSubmit in same turn_id must NOT reset turn_started_ms
        // or increment wake_resumes twice!
        let cw1 = json!({"turn_id": "cw1", "prompt": super::super::wake::SIGNAL});
        rc.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &cw1,
                born: Some(4),
            },
            true,
            120_000,
        )
        .unwrap();
        rc.apply_at(
            Path::new(""),
            &Hook {
                native: "chat-1",
                event: "UserPromptSubmit",
                input: &cw1,
                born: Some(5),
            },
            true,
            122_000,
        )
        .unwrap();
        let csw1 = json!({"turn_id": "cw1"});
        let SyncStop::End { metric, .. } = rc.end_sync_at(
            &Hook {
                native: "chat-1",
                event: "Stop",
                input: &csw1,
                born: Some(6),
            },
            Some(&idle),
            123_900,
            124_000,
        ) else {
            panic!("expected End");
        };
        assert_eq!(
            metric,
            Some(journal::UserHandling {
                stage: "final",
                first_response_ms: 5_000,
                final_response_ms: Some(24_000),
                last_turn_ms: Some(4_000),
                async_resumed: Some(true),
                agents_busy: false,
                pending_wake: false,
                wake_resumes: 1,
                continuations: 0,
            })
        );
    }
}
