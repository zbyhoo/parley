//! One Grok window can show many chats over a single MCP connection, which says
//! nothing about the calling chat. The hook that runs before a team tool admits
//! the call, and the server answers from the team of the admitted chat. Nothing
//! here ever holds back a message or another tool.
use super::{
    Phase, Route, Turn, activity_at, edit, env_path, journal, monitor, read, shell, turn_id_hash,
};
use crate::team::{grok, launcher::access::Access, project, requests, session, wake};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(in crate::team) const UNAVAILABLE: &str = "Parley team unavailable for this conversation.";
const DRAINING: &str = "Another conversation of this window still waits for its Parley call. Retry in 15 seconds. If it repeats, tell the user to finish or cancel that call.";
const ELSEWHERE: &str = "The user now works in another conversation of this window. The results of this one wait until the user writes here again. End your turn.";

/// How long a started helper may take to report, and a request sent before the
/// end of its turn to arrive.
const LATE_MS: u64 = 15_000;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(in crate::team) struct Chats {
    /// Chats that this window has started or opened.
    known: Vec<String>,
    /// The turns of the chats that are not selected.
    #[serde(default)]
    parked: BTreeMap<String, (Turn, Phase)>,
    #[serde(default)]
    batch: Option<Batch>,
    /// By chat: the tool call that starts the waiting helper, its turn and time.
    #[serde(default)]
    arming: BTreeMap<String, (String, u64, u64)>,
    /// When the hook with the last permission mode was launched, and whether
    /// that mode has been saved.
    #[serde(default)]
    mode: Option<(u64, bool)>,
}

/// Team calls of one chat that have not ended yet, by the ID of the tool call.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Batch {
    native: String,
    calls: BTreeMap<String, Call>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Call {
    tool: String,
    /// The server has its request.
    received: bool,
    /// The turn has ended, but the request can still be on its way.
    until: Option<u64>,
}

impl Call {
    fn expected(&self, now: u64) -> bool {
        !self.received && self.until.is_none_or(|until| now < until)
    }
}

pub(in crate::team) struct Event<'a> {
    pub name: &'a str,
    pub native: &'a str,
    /// With the field names that the other hosts use.
    pub input: &'a Value,
    /// The team tool that is being called.
    pub tool: Option<&'a str>,
    /// Grok has written this prompt itself.
    pub automatic: bool,
}

#[derive(Default)]
pub(in crate::team) struct Seen {
    pub id: String,
    pub notice: Option<String>,
    pub unavailable: bool,
    pub deny: Option<String>,
    /// A message has started a turn.
    pub begun: bool,
    /// A turn has just ended, and whether it had no prompt.
    pub ended: Option<bool>,
    /// Reliable user-handling latency metric emitted when a turn finalizes.
    pub metric: Option<journal::UserHandling>,
}

impl Chats {
    pub fn new(native: Option<&str>) -> Self {
        Self {
            known: native.map(String::from).into_iter().collect(),
            ..Self::default()
        }
    }

    /// The turn of this chat has ended. A request without an answer may still
    /// arrive and must not reach the team of another chat.
    fn drain(&mut self, native: &str) {
        if let Some(batch) = self.batch.as_mut().filter(|b| b.native == native) {
            batch.calls.retain(|_, call| !call.received);
            let until = project::now() + LATE_MS;
            for call in batch.calls.values_mut() {
                call.until.get_or_insert(until);
            }
        }
        self.batch.take_if(|b| b.calls.is_empty());
    }

    /// A tool call has ended. One that was denied has sent no request.
    fn close(&mut self, native: &str, id: &str, sent: bool) {
        if let Some(batch) = self.batch.as_mut().filter(|b| b.native == native)
            && let Some(done) = batch.calls.remove(id)
            && done.received != sent
            // The server cannot tell parallel calls of one tool apart, so the
            // request counted for this one belongs to another, or the reverse.
            && let Some(other) = batch
                .calls
                .values_mut()
                .find(|c| c.received == sent && c.tool == done.tool)
        {
            other.received = done.received;
        }
        self.batch.take_if(|b| b.calls.is_empty());
    }
}

pub(in crate::team) fn hook(e: &Event) -> Result<Option<Seen>> {
    let path = env_path()?;
    let born = monitor::process::born();
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let seen = edit(&path, |r| {
            if !r.own(grok::BACKEND) {
                return Ok(None);
            }
            // Grok starts hooks in the root of the repository.
            std::env::set_current_dir(&r.cwd)?;
            r.event(&path, e, born, &Access::grok_observe)
        });
        match seen {
            // The server puts back a marker removed from /tmp.
            Err(_) if Instant::now() < deadline && !path.exists() => {
                std::thread::sleep(Duration::from_millis(10));
            }
            seen => return seen,
        }
    }
}

type Observe<'a> = &'a dyn Fn(&str, &str) -> Result<()>;

impl Route {
    fn event(
        &mut self,
        path: &Path,
        e: &Event,
        born: Option<u64>,
        observe: Observe,
    ) -> Result<Option<Seen>> {
        self.event_at(path, e, born, observe, project::now())
    }

    fn event_at(
        &mut self,
        path: &Path,
        e: &Event,
        born: Option<u64>,
        observe: Observe,
        now: u64,
    ) -> Result<Option<Seen>> {
        let mut chats = self.grok.take().unwrap_or_default();
        let seen = self.change(&mut chats, path, e, born, observe, now);
        self.grok = Some(chats);
        seen
    }

    fn change(
        &mut self,
        chats: &mut Chats,
        path: &Path,
        e: &Event,
        born: Option<u64>,
        observe: Observe,
        now: u64,
    ) -> Result<Option<Seen>> {
        let native = e.native;
        let id = turn_id_hash(e.input);
        let call = e.input["tool_use_id"].as_str().unwrap_or_default();
        // This hook was launched before the last one that started or ended a turn.
        let before = |turn: &Turn| born.is_some_and(|at| at < turn.changed);
        let known = chats.known.iter().any(|n| n == native);
        let mut seen = Seen::default();
        match e.name {
            "SessionStart" => {
                if !known {
                    chats.known.push(native.into());
                }
                // A repeated start must not touch a running turn.
                if let Some((turn, phase)) = self.turn_of(chats, native)
                    && *phase == Phase::Detached
                {
                    turn.changed = born.unwrap_or(turn.changed);
                    turn.clear_handling();
                    *phase = Phase::Unknown;
                }
            }
            _ if !known => return Ok(None),
            "UserPromptSubmit" => {
                let old = self.turn_of(chats, native).is_some_and(|(turn, _)| {
                    before(turn)
                        || id.is_some_and(|id| {
                            turn.active_turn_id == Some(id) || turn.replaced.contains(&id)
                        })
                });
                let elsewhere = self.current.native != native;
                // Only the user can move the window to another chat.
                if old || (elsewhere && e.automatic) {
                    return Ok(None);
                }
                if elsewhere {
                    seen.notice = self.switch(chats, path, native)?;
                }
                let was_working = matches!(self.phase, Phase::Working(_));
                let turn = &mut self.turn;
                turn.advance(!e.automatic, id);
                turn.changed = born.unwrap_or(turn.changed);
                if e.automatic || (was_working && id.is_none()) {
                    // Grok resumes from background helpers via PARLEY_READY rather than
                    // a verifiable UserPromptSubmit wake boundary, so automatic prompts
                    // and overlapping prompts without an ID are not attributed.
                    turn.clear_handling();
                } else {
                    // Grok reliably measures synchronous completion and first_response
                    // (when background work or uncollected results remain), never an
                    // inferred async final across background helper output.
                    turn.begin_handling(now, false);
                }
                self.phase = Phase::Working(id);
                chats.drain(native);
                seen.begun = true;
            }
            "PreToolUse" => {
                // Only the selected chat can use a team.
                if self.current.native != native {
                    seen.deny = e.tool.map(|_| ELSEWHERE.into());
                    return Ok(Some(seen));
                }
                if before(&self.turn) {
                    return Ok(None);
                }
                if !matches!(self.phase, Phase::Working(_)) {
                    // Grok goes on by itself, e.g. after work in the background.
                    // Without a prompt hook we cannot reliably distinguish a Parley
                    // wake from another background command or know its start time.
                    self.turn.advance(false, None);
                    self.turn.clear_handling();
                    self.phase = Phase::Working(None);
                }
                seen.deny = self.start_helper(chats, path, e.input, call)?;
            }
            "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
                chats.close(native, call, e.name != "PermissionDenied");
                if e.name != "PostToolUse" {
                    chats.arming.retain(|_, (id, ..)| id != call);
                }
            }
            "Stop" | "StopCancelled" | "StopFailure" => {
                let done = e.name == "Stop";
                let reason = e.input["reason"].as_str().unwrap_or("end_turn");
                // Grok repeats Stop when a session closes.
                if done && reason != "end_turn" {
                    return Ok(None);
                }
                let chat_id = std::iter::once(&self.current)
                    .chain(&self.previous)
                    .find(|c| c.native == native)
                    .map(|c| c.id.clone());
                let Some((turn, phase)) = self.turn_of(chats, native) else {
                    return Ok(None);
                };
                let working = matches!(phase, Phase::Working(_));
                let active = turn.active_turn_id;
                match id {
                    Some(id) if turn.replaced.contains(&id) => return Ok(None),
                    Some(id) if working && active.is_none() => turn.active_turn_id = Some(id),
                    Some(id) if working && active == Some(id) => {}
                    // A turn that used no tools and had no prompt.
                    Some(id) if !working && done && active != Some(id) => {
                        turn.advance(false, Some(id));
                        turn.clear_handling();
                    }
                    None if working && !before(turn) => {}
                    _ => return Ok(None),
                }
                if !done {
                    turn.ended_gen = Some(turn.turn_gen);
                    turn.clear_handling();
                }
                turn.changed = born.unwrap_or(turn.changed);
                *phase = if e.name == "StopCancelled" {
                    Phase::GrokCancelled(now)
                } else {
                    Phase::Stopped(now)
                };
                let finalized = turn.finish() && done;
                seen.ended = finalized.then_some(id.is_some() && active != id);
                if finalized && turn.has_handling() {
                    let act = (!path.as_os_str().is_empty())
                        .then(|| chat_id.as_deref().and_then(|team| activity_at(path, team)))
                        .flatten();
                    seen.metric = turn.finish_handling(
                        now,
                        false,
                        false,
                        act.as_ref().is_some_and(super::Activity::working),
                        act.as_ref().is_some_and(super::Activity::has_pending_wake),
                        false,
                    );
                }
                if !done {
                    chats.arming.remove(native);
                }
                chats.drain(native);
            }
            "SessionEnd" => {
                if let Some((turn, phase)) = self.turn_of(chats, native) {
                    if before(turn) {
                        return Ok(None);
                    }
                    turn.changed = born.unwrap_or(turn.changed);
                    turn.clear_handling();
                    *phase = Phase::Detached;
                }
                // Opening the chat again reports its start.
                chats.known.retain(|n| n != native);
                chats.arming.remove(native);
                chats.drain(native);
            }
            _ => return Ok(None),
        }
        self.hooked = true;
        let Some(chat) = std::iter::once(&self.current)
            .chain(&self.previous)
            .find(|c| c.native == native)
        else {
            return Ok(None);
        };
        seen.id = chat.id.clone();
        seen.unavailable = chat.unavailable.is_some();
        if self.current.native != native {
            return Ok(Some(seen));
        }
        self.active = project::now();
        let mode = e.input["permission_mode"].as_str();
        let newer = chats
            .mode
            .filter(|(at, _)| born.is_some_and(|born| born < *at));
        // Hooks can end in any order. The last launched one knows the mode.
        let observed = match mode {
            _ if newer.is_some() => newer
                .filter(|(_, saved)| *saved)
                .map(|_| ())
                .context("The permission mode could not be saved."),
            Some(mode) if matches!(e.name, "SessionStart" | "UserPromptSubmit" | "PreToolUse") => {
                let out = observe(&seen.id, mode);
                chats.mode = born.map(|at| (at, out.is_ok()));
                out
            }
            // An unknown mode also takes back the one saved for queued agents.
            None if matches!(e.name, "SessionStart" | "UserPromptSubmit" | "PreToolUse") => {
                chats.mode = born.map(|at| (at, false));
                match observe(&seen.id, "") {
                    Err(e) => Err(e.context("missing permission mode")),
                    Ok(()) => Err(anyhow::anyhow!("missing permission mode")),
                }
            }
            _ => Ok(()),
        };
        if let Some(tool) = e.tool.filter(|_| e.name == "PreToolUse") {
            let (batch, now) = (&mut chats.batch, project::now());
            // Calls that the server has or that got lost hold nobody back.
            batch.take_if(|b| b.native != native && !b.calls.values().any(|c| c.expected(now)));
            seen.deny = if let Some(reason) = &self.current.unavailable {
                Some(format!("{UNAVAILABLE} {reason} Work without it."))
            } else if let Err(e) = observed {
                Some(format!("{UNAVAILABLE} {e:#}"))
            } else if batch.as_ref().is_some_and(|b| b.native != native) {
                Some(DRAINING.into())
            } else if call.is_empty() {
                Some(UNAVAILABLE.into())
            } else {
                batch
                    .get_or_insert_with(|| Batch {
                        native: native.into(),
                        calls: BTreeMap::new(),
                    })
                    .calls
                    .entry(call.into())
                    .or_insert_with(|| Call {
                        tool: tool.into(),
                        received: false,
                        until: None,
                    });
                None
            };
        } else if let Err(e) = observed
            && mode.is_some()
        {
            eprintln!("parley: {e:#}");
        }
        Ok(Some(seen))
    }

    fn turn_of<'a>(
        &'a mut self,
        chats: &'a mut Chats,
        native: &str,
    ) -> Option<(&'a mut Turn, &'a mut Phase)> {
        if self.current.native == native {
            return Some((&mut self.turn, &mut self.phase));
        }
        chats.parked.get_mut(native).map(|(t, p)| (t, p))
    }

    /// The user writes in another chat of this window.
    fn switch(&mut self, chats: &mut Chats, path: &Path, native: &str) -> Result<Option<String>> {
        let (team, left) = (self.current.id.clone(), self.current.native.clone());
        chats.parked.insert(left, (self.turn.clone(), self.phase));
        let notice = self.select(native)?;
        let users = self.turn.user_gen;
        (self.turn, self.phase) = chats
            .parked
            .remove(native)
            .unwrap_or_else(|| (Turn::initial(), Phase::Unknown));
        self.turn.user_gen = users;
        if self.current.id != team {
            let _ = monitor::retarget(self.launcher, &self.current.id, path);
        }
        Ok(notice)
    }

    /// The route as the server has to see it. Calls admitted before the user
    /// went to another chat still belong to the team of their own chat.
    pub(super) fn serving(mut self) -> Self {
        let Some(chats) = &self.grok else {
            return self;
        };
        let now = project::now();
        if let Some(batch) = &chats.batch
            && batch.calls.values().any(|c| c.received || c.expected(now))
            && let Some(i) = self.previous.iter().position(|c| c.native == batch.native)
        {
            if let Some((turn, phase)) = chats.parked.get(&batch.native) {
                (self.turn, self.phase) = (turn.clone(), *phase);
            }
            std::mem::swap(&mut self.current, &mut self.previous[i]);
        }
        self
    }

    /// Whether a hook has admitted a call of this tool from the served chat.
    pub fn admits(&self, tool: &str) -> bool {
        let batch = self.grok.as_ref().and_then(|c| c.batch.as_ref());
        let now = project::now();
        batch.is_some_and(|b| {
            b.native == self.current.native
                && b.calls.values().any(|c| c.tool == tool && c.expected(now))
        })
    }

    /// Each admission lets in one request. After the end of its turn nothing
    /// reports the end of the call, so it no longer keeps the window here.
    fn receive(&mut self, team: &str, tool: &str) -> bool {
        let native = self.native(team).map(String::from);
        let now = project::now();
        let Some(chats) = &mut self.grok else {
            return false;
        };
        let batch = chats
            .batch
            .as_mut()
            .filter(|b| native.as_ref() == Some(&b.native));
        let call = batch.and_then(|b| {
            b.calls
                .values_mut()
                .find(|c| c.tool == tool && c.expected(now))
        });
        let found = call.map(|c| c.received = true).is_some();
        if let Some(batch) = &mut chats.batch {
            batch
                .calls
                .retain(|_, c| !(c.received && c.until.is_some()));
        }
        chats.batch.take_if(|b| b.calls.is_empty());
        found
    }

    fn helper(&self, native: &str) -> Option<String> {
        let helper = wake::grok_helper(&crate::team::exe_paths().ok()?)?;
        let chat = std::iter::once(&self.current)
            .chain(&self.previous)
            .find(|c| c.native == native)?;
        // Grok can run a command in any directory, so name the project too.
        let project = monitor::path_key(&self.cwd);
        Some(format!(
            "{helper} {project} {} {native} {}",
            self.launch, chat.id
        ))
    }

    /// Judge only the waiting helper of Parley. Any other command goes on.
    fn start_helper(
        &self,
        chats: &mut Chats,
        path: &Path,
        input: &Value,
        call: &str,
    ) -> Result<Option<String>> {
        let args = &input["tool_input"];
        let Some(command) = args["command"].as_str().map(str::trim) else {
            return Ok(None);
        };
        let native = &self.current.native;
        let Some(expected) = self.helper(native) else {
            return Ok(None);
        };
        // Also through another path or after cd, but only for this window.
        // Without the background it would hold the turn until the agents end.
        let (name, ids) = expected.split_once(" team wake-grok ").unwrap_or_default();
        let ids = format!(
            "team wake-grok {}",
            ids.rsplitn(3, ' ').last().unwrap_or_default()
        );
        if !command.starts_with(&format!("{name} team wake-grok")) && !command.contains(&ids) {
            return Ok(None);
        }
        if !wake::grok_enabled() {
            return Ok(Some(format!("Do not run this command. {}", wake::GROK_OFF)));
        }
        // Both report the line and then the end, so the result would come twice.
        let watched = !args["notify_on_output"].is_null()
            || input["tool_name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("monitor"));
        let now = project::now();
        let turn = self.turn.turn_gen;
        if chats.arming.get(native).is_some_and(|(id, ..)| id == call) && !call.is_empty() {
            return Ok(None);
        }
        Ok(if command != expected {
            Some(format!("Run exactly this command: {expected}"))
        } else if watched || (args["block_until_ms"] != 0 && args["is_background"] != true) {
            Some("Run this command only with run_terminal_command and block_until_ms=0, without notify_on_output.".into())
        } else if armed(path, native) || chats.starting(native, turn, now) {
            Some("The Parley helper already waits. End your turn.".into())
        } else {
            chats
                .arming
                .insert(native.clone(), (call.into(), turn, now));
            None
        })
    }

    /// The state of the helper of this chat, and the command that starts it.
    fn wake_state(&mut self, path: &Path, native: &str) -> (&'static str, Option<String>) {
        if !wake::grok_enabled() {
            return ("manual", None);
        }
        if armed(path, native) {
            return ("armed", None);
        }
        let mut chats = self.grok.take().unwrap_or_default();
        let turn = self.turn_of(&mut chats, native).map(|(t, _)| t.turn_gen);
        let starting = turn.is_some_and(|turn| chats.starting(native, turn, project::now()));
        self.grok = Some(chats);
        if starting {
            return ("starting", None);
        }
        match self.helper(native) {
            Some(command) => ("off", Some(command)),
            None => ("manual", None),
        }
    }

    /// The helper runs in a shell of this very window.
    fn hosts(&self, mut pid: u32) -> bool {
        for _ in 0..16 {
            if self.coordinator == Some(pid) || (self.coordinator.is_some() && self.pid == pid) {
                return true;
            }
            match monitor::process::parent(pid) {
                Some((next, name)) if shell(&name) => pid = next,
                _ => return false,
            }
        }
        false
    }
}

impl Chats {
    /// A signal always starts another turn, so a later one needs a new helper.
    fn starting(&self, native: &str, turn_gen: u64, now: u64) -> bool {
        self.arming
            .get(native)
            .is_some_and(|(_, turn, at)| *turn == turn_gen && now.saturating_sub(*at) < LATE_MS)
    }
}

/// The server has got a call of this team. False if no hook has admitted it.
pub(in crate::team) fn receive(team: &str, tool: &str) -> Result<bool> {
    edit(&env_path()?, |r| Ok(r.receive(team, tool)))
}

/// The user can already be in another chat of the window.
pub(in crate::team) fn state(team: &str) -> Result<(&'static str, Option<String>)> {
    let path = env_path()?;
    let mut route = read(&path)?;
    let native = route.native(team).context("unknown team")?.to_owned();
    Ok(route.wake_state(&path, &native))
}

fn lock_path(route: &Path, native: &str) -> PathBuf {
    route.with_extension(format!("{native}.wake"))
}

fn signal_path(route: &Path, native: &str) -> PathBuf {
    route.with_extension(format!("{native}.signal"))
}

/// A live helper waits for this chat. It writes its PID once it is ready.
fn armed(route: &Path, native: &str) -> bool {
    let Ok(file) = journal::open(&lock_path(route, native), false) else {
        return false;
    };
    let pid = std::io::read_to_string(&file).ok();
    pid.and_then(|pid| pid.trim().parse().ok())
        .is_some_and(|pid| monitor::process::parent(pid).is_some())
        && matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
}

pub(in crate::team) fn is_armed(native: &str) -> bool {
    env_path().is_ok_and(|path| armed(&path, native))
}

/// Let the helper end, which makes Grok start a turn.
pub(in crate::team) fn signal(native: &str) -> Result<()> {
    signal_at(&env_path()?, native)
}

fn signal_at(path: &Path, native: &str) -> Result<()> {
    ensure!(armed(path, native), "no helper");
    journal::open(&signal_path(path, native), true)?;
    Ok(())
}

/// Take back a signal that the helper has left alone because of another turn.
pub(in crate::team) fn unsignal(native: &str) -> bool {
    env_path().is_ok_and(|path| std::fs::remove_file(signal_path(&path, native)).is_ok())
}

pub(in crate::team) struct Helper {
    path: PathBuf,
    native: String,
    team: String,
    parent: u32,
    window: u32,
    _lock: File,
}

#[derive(Debug, PartialEq)]
pub(in crate::team) enum Wait {
    Ready,
    Waiting,
    Closed,
}

fn find(project: &str, launch: &str, native: &str, team: &str) -> Result<(PathBuf, Route)> {
    let fits = |r: &Route| {
        r.host == grok::BACKEND && r.wake && r.launch == launch && r.native(team) == Some(native)
    };
    // A shell may not get our variables, so the window is found by its ID.
    if let Ok(path) = env_path() {
        let route = read(&path)?;
        ensure!(fits(&route), "foreign Parley window");
        return Ok((path, route));
    }
    let dir = monitor::directory_for(project)?;
    let mut found = std::fs::read_dir(dir)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|s| s == "route"))
        .filter_map(|path| read(&path).ok().map(|r| (path, r)))
        .filter(|(_, r)| fits(r) && monitor::process::parent(r.pid).is_some());
    let one = found.next().context("no Parley window")?;
    ensure!(found.next().is_none(), "ambiguous Parley window");
    Ok(one)
}

impl Helper {
    pub fn arm(project: &str, launch: &str, native: &str, team: &str) -> Result<Self> {
        ensure!(
            session::valid_id(project)
                && session::valid_id(launch)
                && grok::valid(native)
                && session::valid_id(team),
            "invalid helper arguments"
        );
        let (path, route) = find(project, launch, native, team)?;
        let parent = unsafe { libc::getppid() } as u32;
        ensure!(route.hosts(parent), "foreign Parley window");
        // The saved team belongs to this window and its directory.
        std::env::set_current_dir(&route.cwd)?;
        unsafe {
            std::env::set_var(super::KEY, &path);
            std::env::set_var("PARLEY_RUN", launch);
        }
        Self::lock(path, &route, native, team, parent)
    }

    fn lock(path: PathBuf, route: &Route, native: &str, team: &str, parent: u32) -> Result<Self> {
        use std::io::Write;
        let mut lock = journal::open(&lock_path(&path, native), true)?;
        match lock.try_lock() {
            Err(TryLockError::WouldBlock) => anyhow::bail!("the helper already waits"),
            result => result?,
        }
        // A signal for an earlier helper. The server writes none before our PID.
        let _ = std::fs::remove_file(signal_path(&path, native));
        lock.set_len(0)?;
        write!(lock, "{}", std::process::id())?;
        Ok(Self {
            path,
            native: native.into(),
            team: team.into(),
            parent,
            window: route.pid,
            _lock: lock,
        })
    }

    /// The server decides what should wake the manager. The signal is a file, so
    /// it survives a crash of the server. It waits for the end of a turn that
    /// the user has started meanwhile, and then the server can take it back.
    pub fn check(&self) -> Wait {
        let orphan = unsafe { libc::getppid() } as u32 != self.parent;
        if orphan || monitor::process::parent(self.window).is_none() {
            return Wait::Closed;
        }
        // The system can clean /tmp. Then the server puts the route back.
        let Ok(mut route) = read(&self.path) else {
            return Wait::Waiting;
        };
        let mut chats = route.grok.take().unwrap_or_default();
        let quiet = project::now().saturating_sub(route.active);
        let known = route.native(&self.team) == Some(&self.native);
        let busy = match route.turn_of(&mut chats, &self.native) {
            Some((_, phase)) if known && *phase != Phase::Detached => match *phase {
                Phase::Working(_) => quiet < wake::QUIET_MS,
                phase => wake::grok_hold(phase, project::now()),
            },
            _ => return Wait::Closed,
        };
        // A parked chat cannot start a turn. Its signal waits until it is back.
        let parked = route.current.native != self.native;
        let signal = signal_path(&self.path, &self.native);
        if !busy && !parked && std::fs::remove_file(signal).is_ok() && self.unread() {
            return Wait::Ready;
        }
        Wait::Waiting
    }

    /// One turn too many is better than a lost result.
    fn unread(&self) -> bool {
        session::pending_events(&self.team, &self.native).map_or(true, |e| !e.pending.is_empty())
            || requests::notices(&self.team).map_or(true, |n| !n.is_empty())
            || project::mail_status(&self.team).map_or(true, |mail| mail.unseen > 0)
    }
}

/// A Grok window run by this very process, with a second chat left earlier.
#[cfg(test)]
pub(in crate::team) fn fixture(dir: &Path, team: &str, native: &str) -> Result<PathBuf> {
    let pid = std::process::id();
    let path = dir.join(format!("{pid}-fixture.route"));
    super::write(&path, &tests::window(team, native))?;
    Ok(path)
}

/// Report an event to the route of this process.
#[cfg(test)]
pub(in crate::team) fn report(name: &str, native: &str, input: &Value) -> Result<Option<Seen>> {
    let path = env_path()?;
    edit(&path, |r| {
        r.event(&path, &tests::event(name, native, input), None, &|_, _| {
            Ok(())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::super::Chat;
    use super::*;
    use serde_json::json;

    const A: &str = "00000000-0000-4000-8000-00000000000a";
    const B: &str = "00000000-0000-4000-8000-00000000000b";

    pub fn event<'a>(name: &'a str, native: &'a str, input: &'a Value) -> Event<'a> {
        Event {
            name,
            native,
            input,
            tool: input["team_tool"].as_str(),
            automatic: false,
        }
    }

    pub fn window(team: &str, native: &str) -> Route {
        let chat = |native: &str, id: &str| Chat {
            native: native.into(),
            id: id.into(),
            unavailable: None,
            left: false,
            told: vec![],
        };
        Route {
            host: "grok".into(),
            pid: std::process::id(),
            coordinator: Some(std::process::id()),
            launcher: std::process::id(),
            cwd: std::env::current_dir().unwrap().canonicalize().unwrap(),
            launch: team.into(),
            limited: false,
            pending: false,
            leaving: None,
            phase: Phase::Unknown,
            active: 0,
            hooked: false,
            server: None,
            turn: Turn::initial(),
            wait_limit_ms: None,
            wake: true,
            tty: None,
            current: chat(native, team),
            previous: vec![chat(B, "team-b")],
            grok: Some(Chats {
                known: vec![native.into(), B.into()],
                ..Chats::default()
            }),
        }
    }

    /// Events with rising birth times.
    struct Window {
        route: Route,
        born: u64,
        mode_fails: bool,
        /// The saved ones.
        modes: Vec<String>,
    }

    impl Window {
        fn new() -> Self {
            Self {
                route: window("team-a", A),
                born: 0,
                mode_fails: false,
                modes: vec![],
            }
        }

        fn at(&mut self, born: u64, name: &str, native: &str, input: Value) -> Option<Seen> {
            let mut input = input;
            if input["permission_mode"].is_null() {
                input["permission_mode"] = json!("default");
            }
            let fails = self.mode_fails;
            let modes = std::cell::RefCell::new(vec![]);
            let observe = |_: &str, mode: &str| {
                ensure!(!fails, "disk full");
                modes.borrow_mut().push(mode.to_owned());
                Ok(())
            };
            let path = Path::new("/nonexistent/1-x.route");
            let out = self
                .route
                .event(path, &event(name, native, &input), Some(born), &observe);
            self.modes.extend(modes.into_inner());
            out.unwrap()
        }

        fn send(&mut self, name: &str, native: &str, input: Value) -> Option<Seen> {
            self.born += 10;
            self.at(self.born, name, native, input)
        }

        fn prompt(&mut self, native: &str, id: &str) -> Option<Seen> {
            self.send("UserPromptSubmit", native, json!({"prompt_id":id}))
        }

        fn stop(&mut self, native: &str, id: &str) -> Option<bool> {
            self.send("Stop", native, json!({"prompt_id":id,"reason":"end_turn"}))
                .and_then(|seen| seen.ended)
        }

        /// None if the call was admitted.
        fn call(&mut self, native: &str, id: &str, tool: &str) -> Option<String> {
            let input = json!({"tool_use_id":id,"team_tool":tool});
            self.send("PreToolUse", native, input)
                .map_or(Some("no team".into()), |seen| seen.deny)
        }

        fn served(&self) -> Route {
            self.route.clone().serving()
        }

        fn arming(&mut self, native: &str, id: &str) -> Option<String> {
            let command = self.route.helper(native).unwrap();
            let input = json!({"tool_use_id":id,
                "tool_input":{"command":command,"block_until_ms":0}});
            self.send("PreToolUse", native, input).unwrap().deny
        }

        fn wake_state(&mut self, native: &str) -> &'static str {
            let path = Path::new("/nonexistent/1-x.route");
            self.route.wake_state(path, native).0
        }

        /// The time for late requests is over.
        fn expire(&mut self) {
            let batch = self.route.grok.as_mut().unwrap().batch.as_mut().unwrap();
            for call in batch.calls.values_mut() {
                assert!(call.until.take().is_some());
                call.until = Some(0);
            }
        }
    }

    #[test]
    fn grok_route_dashboard_returns_without_a_new_start() {
        let mut w = Window::new();
        assert!(w.prompt(A, "a1").unwrap().begun);
        assert_eq!(w.call(A, "1", "spawn"), None);
        w.send("PostToolUse", A, json!({"tool_use_id":"1"}));
        assert_eq!(w.stop(A, "a1"), Some(false));
        let users = w.route.turn.user_gen;
        let seen = w.prompt(B, "b1").unwrap();
        assert!(seen.begun && seen.id == "team-b" && w.route.turn.user_gen > users);
        // A late hook of the other chat cannot move the window back.
        assert_eq!(w.stop(A, "a1"), None);
        assert!(w.call(A, "2", "list").is_some());
        assert_eq!(w.served().current.id, "team-b");
        let seen = w.prompt(A, "a2").unwrap();
        assert!(seen.begun && seen.id == "team-a");
        assert_eq!(w.stop(A, "a2"), Some(false));
        // The turn of B still goes on and ends on its own.
        assert_eq!(w.stop(B, "b1"), Some(false));
        assert!(w.prompt("unknown", "x").is_none());
        assert_eq!(w.route.current.id, "team-a");
    }

    #[test]
    fn grok_route_calls_drain_in_their_own_chat() {
        let mut w = Window::new();
        w.prompt(A, "a1");
        // Parallel calls with the same name, and a repeated hook.
        for id in ["1", "2", "2"] {
            assert_eq!(w.call(A, id, "spawn"), None);
        }
        // The user goes to B while a call of A waits for approval.
        assert!(w.prompt(B, "b1").unwrap().begun);
        assert!(w.route.current.id == "team-b" && w.served().current.id == "team-a");
        assert!(w.served().admits("spawn") && !w.served().admits("list"));
        assert_eq!(w.call(B, "9", "list").as_deref(), Some(DRAINING));
        // Other tools of B never wait.
        assert!(
            w.send("PreToolUse", B, json!({"tool_use_id":"8"}))
                .unwrap()
                .deny
                .is_none()
        );
        w.send("PostToolUse", A, json!({"tool_use_id":"1"}));
        assert_eq!(w.served().current.id, "team-a");
        w.send("PermissionDenied", A, json!({"tool_use_id":"2"}));
        assert_eq!(w.served().current.id, "team-b");
        assert_eq!(w.call(B, "9", "list"), None);
        assert!(w.served().admits("list") && !w.served().admits("spawn"));
        // A lost ending is over at the latest with the turn.
        assert!(w.route.receive("team-b", "list"));
        assert_eq!(w.stop(B, "b1"), Some(false));
        assert!(w.route.grok.as_ref().unwrap().batch.is_none());
    }

    #[test]
    fn grok_route_late_request_stays_with_its_chat() {
        for end in ["StopCancelled", "UserPromptSubmit", "SessionEnd"] {
            let mut w = Window::new();
            w.prompt(A, "a1");
            assert_eq!(w.call(A, "1", "spawn"), None);
            // The request is still on its way when the turn ends.
            let id = if end == "StopCancelled" { "a1" } else { "a2" };
            w.send(end, A, json!({"prompt_id":id}));
            w.prompt(B, "b1");
            assert_eq!(w.call(B, "9", "spawn").as_deref(), Some(DRAINING), "{end}");
            // The late one reaches the team of A, and only once.
            assert_eq!(w.served().current.id, "team-a");
            assert!(w.served().admits("spawn") && !w.route.receive("team-b", "spawn"));
            assert!(w.route.receive("team-a", "spawn"));
            // B goes on at once.
            assert_eq!(w.served().current.id, "team-b", "{end}");
            assert!(!w.route.receive("team-a", "spawn"));
            assert_eq!(w.call(B, "9", "spawn"), None);
            assert_eq!(w.served().current.id, "team-b");
            assert!(w.route.receive("team-b", "spawn"));
        }
        // A request that never comes does not block the window.
        let mut w = Window::new();
        w.prompt(A, "a1");
        assert_eq!(w.call(A, "1", "spawn"), None);
        w.send("StopCancelled", A, json!({"prompt_id":"a1"}));
        w.prompt(B, "b1");
        assert!(w.call(B, "9", "spawn").is_some());
        w.expire();
        assert_eq!(w.served().current.id, "team-b");
        assert!(!w.route.receive("team-a", "spawn"));
        assert_eq!(w.call(B, "9", "spawn"), None);
        assert!(w.route.receive("team-b", "spawn"));
    }

    #[test]
    fn grok_route_parallel_calls_need_one_admission_each() {
        let mut w = Window::new();
        w.prompt(A, "a1");
        assert_eq!(w.call(A, "1", "spawn"), None);
        assert_eq!(w.call(A, "2", "spawn"), None);
        assert!(w.route.receive("team-a", "spawn"));
        // The second one waits for approval. Either of them can end first.
        w.send("PostToolUse", A, json!({"tool_use_id":"2"}));
        assert!(w.route.receive("team-a", "spawn"));
        assert!(!w.route.receive("team-a", "spawn"));
        w.send("PostToolUse", A, json!({"tool_use_id":"1"}));
        assert!(w.route.grok.as_ref().unwrap().batch.is_none());
        // The user refuses one of them, and the other has already arrived.
        for denied in ["3", "4"] {
            assert_eq!(w.call(A, "3", "spawn"), None);
            assert_eq!(w.call(A, "4", "spawn"), None);
            assert!(w.route.receive("team-a", "spawn"));
            w.send("PermissionDenied", A, json!({"tool_use_id":denied}));
            assert!(!w.route.receive("team-a", "spawn"), "{denied}");
            for id in ["3", "4"] {
                w.send("PostToolUse", A, json!({"tool_use_id":id}));
            }
        }
    }

    #[test]
    fn grok_route_last_launched_hook_knows_the_mode() {
        let mut w = Window::new();
        w.prompt(A, "a1");
        let call = |id: &str, mode: &str| json!({"tool_use_id":id,"team_tool":"spawn","permission_mode":mode});
        let born = w.born;
        assert!(w.at(born + 9, "PreToolUse", A, call("1", "plan")).is_some());
        // An older hook ends later. Its call goes on under the newer rights.
        let seen = w.at(born + 5, "PreToolUse", A, call("2", "default"));
        assert!(seen.unwrap().deny.is_none());
        assert_eq!(w.modes, ["default", "plan"]);
        // A hook from before the last message belongs to a cancelled turn.
        w.born = born + 20;
        w.prompt(A, "a2");
        assert!(
            w.at(born + 15, "PreToolUse", A, call("3", "default"))
                .is_none()
        );
        // Nobody knows the rights after a failed save, until the next one.
        let born = w.born;
        w.mode_fails = true;
        let seen = w.at(born + 9, "PreToolUse", A, call("4", "plan"));
        assert!(seen.unwrap().deny.is_some());
        w.mode_fails = false;
        let saved = w.modes.len();
        let seen = w.at(born + 5, "PreToolUse", A, call("5", "default"));
        assert!(seen.unwrap().deny.is_some() && w.modes.len() == saved);
        let seen = w.at(born + 10, "PreToolUse", A, call("6", "plan"));
        assert!(seen.unwrap().deny.is_none());
    }

    #[test]
    fn grok_route_only_a_new_message_moves_the_window() {
        let mut w = Window::new();
        w.prompt(A, "a1");
        w.stop(A, "a1");
        w.prompt(B, "b1");
        // A repeated message, one launched before the end of its turn and a
        // turn that Grok starts itself.
        assert!(w.prompt(A, "a1").is_none());
        assert!(
            w.at(15, "UserPromptSubmit", A, json!({"prompt_id":"a0"}))
                .is_none()
        );
        let input = json!({"prompt_id":"a2","permission_mode":"default"});
        let automatic = Event {
            automatic: true,
            ..event("UserPromptSubmit", A, &input)
        };
        let path = Path::new("/nonexistent/1-x.route");
        let none = w
            .route
            .event(path, &automatic, Some(900), &|_, _| Ok(()))
            .unwrap();
        assert!(none.is_none() && w.route.current.id == "team-b");
        assert!(matches!(w.route.phase, Phase::Working(Some(_))));
        // The model of A learns why it has no team now.
        assert_eq!(w.call(A, "1", "wait").as_deref(), Some(ELSEWHERE));
        // After its end the chat comes back only with a new start.
        w.send("SessionEnd", A, json!({}));
        assert!(w.prompt(A, "a3").is_none());
        assert_eq!(w.route.current.id, "team-b");
        w.send("SessionStart", A, json!({}));
        // The report of the earlier end arrives late.
        let late = w.born - 15;
        assert!(w.at(late, "SessionEnd", A, json!({})).is_none());
        assert!(w.prompt(A, "a4").unwrap().begun);
        assert_eq!(w.route.current.id, "team-a");
    }

    #[test]
    fn grok_route_turns_without_a_prompt() {
        let mut w = Window::new();
        w.prompt(A, "a1");
        assert_eq!(w.stop(A, "a1"), Some(false));
        // Both handlers can report a Stop, and Grok repeats it at the end.
        assert_eq!(w.stop(A, "a1"), None);
        let users = w.route.turn.user_gen;
        let turns = w.route.turn.turn_gen;
        // A tool hook launched before the end is not a new turn.
        assert!(
            w.at(5, "PreToolUse", A, json!({"tool_use_id":"0"}))
                .is_none()
        );
        assert!(matches!(w.route.phase, Phase::Stopped(_)));
        assert_eq!(w.call(A, "1", "wait"), None);
        assert_eq!(w.call(A, "2", "list"), None);
        assert_eq!(w.route.turn.turn_gen, turns + 1);
        assert_eq!(w.stop(A, "a2"), Some(true));
        // No tools at all.
        assert_eq!(w.stop(A, "a3"), Some(true));
        // Without its ID nobody knows whether the turn is already saved.
        w.prompt(A, "b0");
        let users = users + 1;
        let turns = turns + 1;
        let end = w.send("Stop", A, json!({"reason":"end_turn"}));
        assert_eq!(end.unwrap().ended, Some(false));
        assert_eq!(w.route.turn.turn_gen, turns + 2);
        assert_eq!(w.route.turn.user_gen, users);
        for reason in ["shutdown", "channel_closed"] {
            let input = json!({"prompt_id":"a4","reason":reason});
            assert!(w.send("Stop", A, input).is_none());
        }
        // Another ID cannot end a turn that has one.
        w.prompt(A, "a5");
        assert_eq!(w.stop(A, "a9"), None);
        // The cancelled turn can report after its replacement has started.
        w.prompt(A, "a6");
        assert!(
            w.send("StopCancelled", A, json!({"prompt_id":"a5"}))
                .is_none()
        );
        assert!(matches!(w.route.phase, Phase::Working(Some(_))));
        let seen = w
            .send("StopCancelled", A, json!({"prompt_id":"a6"}))
            .unwrap();
        assert!(seen.ended.is_none() && matches!(w.route.phase, Phase::GrokCancelled(_)));
    }

    #[test]
    fn grok_route_refuses_only_team_tools() {
        let mut w = Window::new();
        w.prompt(A, "a1");
        w.mode_fails = true;
        assert!(w.call(A, "1", "spawn").unwrap().contains("disk full"));
        assert!(!w.served().admits("spawn"));
        let seen = w.send("PreToolUse", A, json!({"tool_use_id":"2"})).unwrap();
        assert!(seen.deny.is_none());
        assert!(w.prompt(A, "a2").unwrap().begun);
        w.mode_fails = false;
        assert!(w.call(A, "", "spawn").is_some());
        w.route.current.unavailable = Some("busy".into());
        assert!(w.call(A, "3", "spawn").unwrap().contains("busy"));
        assert!(
            w.send("PreToolUse", A, json!({"tool_use_id":"4"}))
                .unwrap()
                .deny
                .is_none()
        );
        // A repeated start leaves the turn alone, and a new one registers.
        w.send("SessionStart", A, json!({}));
        assert!(matches!(w.route.phase, Phase::Working(_)));
        w.send("SessionEnd", A, json!({}));
        assert!(w.route.phase == Phase::Detached);
        w.send("SessionStart", A, json!({}));
        assert!(w.route.phase == Phase::Unknown);
    }

    #[test]
    fn grok_route_survives_a_restart_of_the_server() {
        let mut w = Window::new();
        w.prompt(A, "a1");
        assert_eq!(w.call(A, "1", "wait"), None);
        let text = serde_json::to_string(&w.route).unwrap();
        let back: Route = serde_json::from_str(&text).unwrap();
        assert!(back == w.route && back.serving().admits("wait"));
        // Other hosts keep their old format.
        w.route.grok = None;
        assert!(
            !serde_json::to_string(&w.route)
                .unwrap()
                .contains("grok\":{")
        );
        assert!(!w.route.admits("wait"));
    }

    #[test]
    fn grok_wake_judges_only_its_own_command() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1-x.route");
        let route = window("team-a", A);
        let command = route.helper(A).unwrap();
        let project = monitor::path_key(&route.cwd);
        assert!(command.ends_with(&format!(" team wake-grok {project} team-a {A} team-a")));
        let mut chats = Chats::default();
        let mut judge = |id: &str, args: Value| {
            let input = json!({"tool_input":args});
            route.start_helper(&mut chats, &path, &input, id).unwrap()
        };
        for other in [
            "cargo test",
            "echo PARLEY_READY",
            "sleep 9 &",
            "grep 'parley team wake-grok' src/team/wake.rs",
        ] {
            assert!(judge("0", json!({"command":other})).is_none());
        }
        for bad in [
            json!({"command":format!("{command}; rm x"),"block_until_ms":0}),
            json!({"command":command.replace("team-a", "team-b"),"block_until_ms":0}),
            json!({"command":command}),
            // Another path to the same program, or a shell around it.
            json!({"command":format!("parley{}", &command[command.find(" team").unwrap()..])}),
            json!({"command":format!("cd /x && {command}"),"block_until_ms":0}),
            json!({"command":command,"block_until_ms":1000}),
            json!({"command":command,"block_until_ms":0,"notify_on_output":{"pattern":"PARLEY_READY"}}),
        ] {
            assert!(judge("1", bad).is_some());
        }
        let watch =
            json!({"tool_name":"monitor","tool_input":{"command":command,"block_until_ms":0}});
        let out = route.start_helper(&mut Chats::default(), &path, &watch, "1");
        assert!(out.unwrap().unwrap().contains("run_terminal_command"));
        let good = json!({"command":command,"block_until_ms":0});
        assert!(judge("2", good.clone()).is_none());
        // The same hook can come twice, but a second start cannot.
        assert!(judge("2", good.clone()).is_none());
        assert!(judge("3", good).unwrap().contains("already"));
        assert_eq!(chats.arming[A].0, "2");
        let turn = route.turn.turn_gen;
        assert!(chats.starting(A, turn, project::now()));
        assert!(!chats.starting(A, turn, project::now() + LATE_MS));
        assert!(!chats.starting(A, turn + 1, project::now()));
    }

    #[test]
    fn grok_wake_denied_start_can_be_repeated() {
        let mut w = Window::new();
        w.prompt(A, "a1");
        assert!(w.arming(A, "1").is_none());
        assert_eq!(w.wake_state(A), "starting");
        w.send("PermissionDenied", A, json!({"tool_use_id":"1"}));
        assert_eq!(w.wake_state(A), "off");
        // A start in one chat says nothing about the other.
        assert!(w.arming(A, "2").is_none());
        w.prompt(B, "b1");
        assert_eq!(w.wake_state(B), "off");
        assert!(w.arming(B, "3").is_none());
        assert_eq!((w.wake_state(A), w.wake_state(B)), ("starting", "starting"));
        w.send("StopCancelled", A, json!({"prompt_id":"a1"}));
        assert_eq!((w.wake_state(A), w.wake_state(B)), ("off", "starting"));
        w.send("SessionEnd", B, json!({}));
        assert_eq!(w.wake_state(B), "off");
    }

    #[test]
    fn grok_hook_without_a_mode_takes_back_the_saved_one() {
        let path = Path::new("/nonexistent/1-x.route");
        for name in ["SessionStart", "UserPromptSubmit", "PreToolUse"] {
            let mut route = window("team-a", A);
            let saved = std::cell::RefCell::new(vec![]);
            let observe = |_: &str, mode: &str| {
                saved.borrow_mut().push(mode.to_owned());
                ensure!(!mode.is_empty(), "unknown mode");
                Ok(())
            };
            let mut send = |name: &str, born: u64, input: Value| {
                let mut e = event(name, A, &input);
                e.tool = (name == "PreToolUse").then_some("spawn");
                route.event(path, &e, Some(born), &observe).unwrap()
            };
            send(
                "UserPromptSubmit",
                1,
                json!({"prompt_id":"1","permission_mode":"bypassPermissions"}),
            );
            let seen = send(name, 2, json!({"prompt_id":"2","tool_use_id":"t"}));
            assert_eq!(seen.unwrap().deny.is_some(), name == "PreToolUse");
            // A hook launched earlier cannot bring the old mode back.
            send(
                "UserPromptSubmit",
                1,
                json!({"prompt_id":"1","permission_mode":"auto"}),
            );
            send(
                "UserPromptSubmit",
                3,
                json!({"prompt_id":"3","permission_mode":"plan"}),
            );
            assert_eq!(*saved.borrow(), ["bypassPermissions", "", "plan"], "{name}");
        }
    }

    #[test]
    fn grok_wake_helper_serves_one_chat() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1-x.route");
        let mut route = window("team-a", A);
        super::super::write(&path, &route).unwrap();
        // An old signal is not for the new helper.
        journal::open(&signal_path(&path, A), true).unwrap();
        assert!(signal_at(&path, A).is_err());
        let parent = unsafe { libc::getppid() } as u32;
        let arm = |route: &Route| Helper::lock(path.clone(), route, A, "team-a", parent);
        let helper = arm(&route).unwrap();
        assert!(arm(&route).is_err() && armed(&path, A) && !armed(&path, B));
        assert_eq!(helper.check(), Wait::Waiting);
        signal_at(&path, A).unwrap();
        // The signal waits for the end of a turn, unless nobody reports it.
        let now = project::now();
        for (phase, active, state) in [
            (Phase::Working(None), now, Wait::Waiting),
            (Phase::GrokCancelled(1), now, Wait::Waiting),
            (Phase::Stopped(now + 5000), now, Wait::Waiting),
            (Phase::Stopped(1), now, Wait::Ready),
            (Phase::Stopped(1), now, Wait::Waiting),
            (Phase::Working(None), 1, Wait::Waiting),
        ] {
            (route.phase, route.active) = (phase, active);
            super::super::write(&path, &route).unwrap();
            assert_eq!(helper.check(), state, "{active}");
        }
        // Another chat of this window is open. The signal is still there later.
        signal_at(&path, A).unwrap();
        (route.phase, route.active) = (Phase::Stopped(1), now);
        let mut other = window("team-b", B);
        other.previous.push(route.current.clone());
        other.grok = Some(Chats {
            parked: BTreeMap::from([(A.into(), (Turn::default(), Phase::Stopped(1)))]),
            ..Chats::default()
        });
        super::super::write(&path, &other).unwrap();
        assert_eq!(helper.check(), Wait::Waiting);
        super::super::write(&path, &route).unwrap();
        assert_eq!(helper.check(), Wait::Ready);
        // A cleaned /tmp is not the end of the window.
        std::fs::remove_file(&path).unwrap();
        assert_eq!(helper.check(), Wait::Waiting);
        route.phase = Phase::Detached;
        super::super::write(&path, &route).unwrap();
        assert_eq!(helper.check(), Wait::Closed);
        drop(helper);
        assert!(!armed(&path, A));
        // Only shells can stand between the helper and its window.
        assert!(route.hosts(std::process::id()));
        route.coordinator = Some(1);
        route.pid = 2;
        assert!(!route.hosts(std::process::id()));
    }

    #[test]
    fn grok_user_handling_metrics_respect_boundaries_and_cancellations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1-x.route");
        let mut route = window("team-a", A);
        route.wake = true;
        let ok = |_: &str, _: &str| Ok(());
        let set_activity = |busy: bool, pending_wake: bool| {
            let act = super::super::Activity {
                pid: std::process::id(),
                jobs: true,
                busy,
                worked: true,
                asked: false,
                questions: vec![],
                heartbeat_ms: 100_000,
                waits: 0,
                yielded: None,
                yielded_gen: 0,
                pending_wake,
            };
            let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
            serde_json::to_writer(&file, &act).unwrap();
            file.persist(path.with_extension("team-a.activity"))
                .unwrap();
        };
        let send =
            |route: &mut Route, name: &str, born: u64, now: u64, automatic: bool, input: Value| {
                let mut e = event(name, A, &input);
                e.automatic = automatic;
                route.event_at(&path, &e, Some(born), &ok, now).unwrap()
            };

        // 1. Sync turn -> single final metric; duplicate Stop and non-end_turn Stop emit None.
        set_activity(false, false);
        send(
            &mut route,
            "UserPromptSubmit",
            1,
            1_000,
            false,
            json!({"prompt_id":"p1","prompt":"hello"}),
        );
        let s1 = send(
            &mut route,
            "Stop",
            2,
            2_600,
            false,
            json!({"prompt_id":"p1","reason":"end_turn"}),
        )
        .unwrap();
        assert_eq!(
            s1.metric,
            Some(journal::UserHandling {
                stage: "final",
                first_response_ms: 1_600,
                final_response_ms: Some(1_600),
                last_turn_ms: None,
                async_resumed: Some(false),
                agents_busy: false,
                pending_wake: false,
                wake_resumes: 0,
                continuations: 0,
            })
        );
        assert!(
            send(
                &mut route,
                "Stop",
                3,
                2_700,
                false,
                json!({"prompt_id":"p1","reason":"end_turn"}),
            )
            .is_none()
        );
        assert!(
            send(
                &mut route,
                "Stop",
                4,
                2_800,
                false,
                json!({"prompt_id":"p1","reason":"session_close"}),
            )
            .is_none()
        );

        // 2. First response while busy OR with ready uncollected result (pending_wake):
        //    Grok limits measurement to first_response and does not treat synthetic SIGNAL
        //    as a real Grok wake (Grok helpers wake via PARLEY_READY background output).
        set_activity(false, true);
        send(
            &mut route,
            "UserPromptSubmit",
            5,
            10_000,
            false,
            json!({"prompt_id":"p2","prompt":"spawn"}),
        );
        let first = send(
            &mut route,
            "Stop",
            6,
            12_200,
            false,
            json!({"prompt_id":"p2","reason":"end_turn"}),
        )
        .unwrap();
        assert_eq!(
            first.metric,
            Some(journal::UserHandling {
                stage: "first_response",
                first_response_ms: 2_200,
                final_response_ms: None,
                last_turn_ms: None,
                async_resumed: None,
                agents_busy: false,
                pending_wake: true,
                wake_resumes: 0,
                continuations: 0,
            })
        );
        send(
            &mut route,
            "UserPromptSubmit",
            7,
            30_000,
            true,
            json!({"prompt_id":"w1","prompt":wake::SIGNAL}),
        );
        set_activity(false, false);
        let synthetic_wake_stop = send(
            &mut route,
            "Stop",
            8,
            33_400,
            false,
            json!({"prompt_id":"w1","reason":"end_turn"}),
        )
        .unwrap();
        assert_eq!(synthetic_wake_stop.metric, None);

        // 3. Unprompted background continuation (PreToolUse when not working) clears handling.
        set_activity(true, false);
        send(
            &mut route,
            "UserPromptSubmit",
            9,
            40_000,
            false,
            json!({"prompt_id":"p3","prompt":"bg"}),
        );
        let first3 = send(
            &mut route,
            "Stop",
            10,
            41_000,
            false,
            json!({"prompt_id":"p3","reason":"end_turn"}),
        )
        .unwrap();
        assert_eq!(
            first3.metric.as_ref().map(|m| m.stage),
            Some("first_response")
        );
        send(
            &mut route,
            "PreToolUse",
            11,
            45_000,
            false,
            json!({"tool_use_id":"u1","tool_name":"run_terminal_command"}),
        );
        set_activity(false, false);
        let unprompted = send(
            &mut route,
            "Stop",
            12,
            46_000,
            false,
            json!({"prompt_id":"bg-1","reason":"end_turn"}),
        )
        .unwrap();
        assert_eq!(unprompted.metric, None);

        // 4. StopCancelled and StopFailure clear handling and emit no metric.
        for (idx, cancel) in ["StopCancelled", "StopFailure"].into_iter().enumerate() {
            let b = 20 + (idx as u64) * 5;
            let pid = format!("c-{cancel}");
            send(
                &mut route,
                "UserPromptSubmit",
                b,
                50_000 + (idx as u64) * 5_000,
                false,
                json!({"prompt_id":pid,"prompt":"abort"}),
            );
            let cancelled = send(
                &mut route,
                cancel,
                b + 1,
                51_000 + (idx as u64) * 5_000,
                false,
                json!({"prompt_id":pid}),
            )
            .unwrap();
            assert_eq!(cancelled.metric, None, "{cancel}");
            assert!(
                send(
                    &mut route,
                    "Stop",
                    b + 2,
                    51_500 + (idx as u64) * 5_000,
                    false,
                    json!({"prompt_id":pid,"reason":"end_turn"}),
                )
                .is_none(),
                "{cancel}"
            );
        }

        // 5. Synthetic <task-notification> prompt is not measured as a real user prompt.
        send(
            &mut route,
            "UserPromptSubmit",
            30,
            60_000,
            true,
            json!({"prompt_id":"syn-1","prompt":"<task-notification>done</task-notification>"}),
        );
        let syn_stop = send(
            &mut route,
            "Stop",
            31,
            61_000,
            false,
            json!({"prompt_id":"syn-1","reason":"end_turn"}),
        )
        .unwrap();
        assert_eq!(syn_stop.metric, None);
    }
}
