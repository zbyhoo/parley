//! One terminal can host several native chats. Only a hook launched directly
//! by that terminal can move the binding. MCP and hooks read the same atomic
//! snapshot. Never infer a switch from a prompt or a model-supplied argument.
use super::{journal, launcher, monitor, service, session};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub(super) const KEY: &str = "PARLEY_HOOK_ROUTE";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Chat {
    pub native: String,
    pub id: String,
    token: Option<String>,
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
    pub current: Chat,
    previous: Vec<Chat>,
}

pub(super) struct Seen {
    pub id: String,
    pub notice: Option<String>,
    pub switched: bool,
    pub unavailable: bool,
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
        current: Chat {
            native: native.unwrap_or_default().into(),
            id: id.into(),
            token: None,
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
            let mut token = None;
            if unavailable.is_none() {
                if new && self.limited {
                    launcher::save_limit(&id)?;
                }
                if std::env::var_os("PARLEY_LAUNCH").is_some() {
                    token = service::events::attach(&self.host, &id, Some(native))
                        .ok()
                        .flatten();
                }
            }
            Chat {
                native: native.into(),
                id,
                token,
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

pub(super) fn token(id: &str) -> Result<String> {
    if let Some(r) = current()?
        && r.launch != id
    {
        return std::iter::once(r.current)
            .chain(r.previous)
            .find(|c| c.id == id)
            .and_then(|c| c.token)
            .context("no observation token");
    }
    Ok(std::env::var("PARLEY_LAUNCH")?)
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
            if r.current.native != native {
                if !start && !(prompt && r.current.native.is_empty()) {
                    let wait = prompt || event == "PreToolUse";
                    return Ok((!wait || Instant::now() >= deadline).then_some(None));
                }
                let team = r.current.id.clone();
                notice = r.select(native)?;
                switched = true;
                if r.current.id != team {
                    let _ = monitor::retarget(r.launcher, &r.current.id, &path);
                }
            } else if event == "SessionEnd"
                && matches!(input["reason"].as_str(), Some("clear" | "resume"))
            {
                r.pending = true;
            } else if start || prompt || event == "Quota" {
                r.pending = false;
                r.leaving = None;
            } else if event == "BeforeSwitch" {
                let busy = status(&r.current.id).is_some_and(|(_, busy)| busy);
                r.leaving = Some(busy || r.leaving == Some(true));
            } else if event == "SwitchCancelled" {
                r.leaving = None;
            }
            r.phase.observe(event, input);
            r.active = super::project::now();
            Ok(Some(Some(Seen {
                id: r.current.id.clone(),
                notice,
                switched,
                unavailable: r.current.unavailable.is_some(),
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
    serde_json::from_reader(journal::open(path, false).ok()?).ok()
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
        token: None,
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
        phase: Default::default(),
        active: 0,
        current: chat(current, false),
        previous: left.iter().map(|id| chat(id, true)).collect(),
    };
    write(&env_path()?, &route)
}
