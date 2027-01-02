//! Local snapshots keyed by the coordinator's session, never just
//! the working directory. Native conversation contents stay with each CLI.
use super::{Job, Usage, events::Events, monitor::sessions as screen, project, topic};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub(super) fn private() -> bool {
    std::env::var("PARLEY_PRIVATE").as_deref() == Ok("1")
}

/// Only the public manager of this launch may share data with other sessions.
pub(super) fn shared(id: &str) -> bool {
    valid_id(id)
        && super::route::public(id)
        && !private()
        && std::env::var_os("PARLEY_WORKER").is_none()
}

fn directory() -> Result<PathBuf> {
    private_dir("teams")
}

pub(super) fn private_dir(subdir: &str) -> Result<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").context("missing HOME")?);
    ensure!(home.is_absolute(), "HOME must be absolute");
    let dir = home.join(".local/state/parley").join(subdir);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "unsafe Parley state directory"
    );
    Ok(dir)
}

// Check the envelope before interpreting jobs, which may have a newer schema.
#[derive(Deserialize)]
struct Header<E = serde::de::IgnoredAny> {
    version: u64,
    cwd: PathBuf,
    id: String,
    parley_id: Option<String>,
    #[serde(default = "default_coordinator")]
    coordinator: String,
    #[serde(default)]
    private: bool,
    updated_ms: Option<u64>,
    events: Option<E>,
    /// The personal Grok home that has the history of this chat.
    grok_source: Option<PathBuf>,
}

impl<E> Header<E> {
    fn check(&self, native: &str, cwd: &Path) -> Result<()> {
        self.check_team(native, cwd)?;
        self.check_source(super::grok::catalog::source)
    }

    fn check_team(&self, native: &str, cwd: &Path) -> Result<()> {
        ensure!(self.cwd == cwd, "wrong project for this team");
        ensure!(self.id == native, "wrong team session ID");
        ensure!(
            self.version <= 1,
            "newer Parley team snapshot version {}. Update Parley to resume",
            self.version
        );
        ensure!(self.version == 1, "invalid Parley team snapshot version");
        Ok(())
    }

    fn check_source(&self, source: impl Fn() -> Result<PathBuf>) -> Result<()> {
        if let Some(saved) = &self.grok_source {
            ensure!(
                *saved == source()?,
                "Ta rozmowa Groka należy do innego katalogu. Ustaw GROK_HOME={}.",
                saved.display()
            );
        }
        Ok(())
    }
}

// Inspect the opened descriptor so a path replacement cannot bypass the check.
fn open_snapshot(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0,
        "unsafe Parley team snapshot"
    );
    Ok(file)
}

#[derive(Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub private: bool,
    pub parley_id: Option<String>,
    #[serde(default = "default_coordinator")]
    pub coordinator: String,
    #[serde(default)]
    pub custom_limits: bool,
    /// True in snapshots written with `Job::results` FIFO delivery tracking.
    #[serde(default)]
    pub delivery_queue: bool,
    pub parallel: Option<usize>,
    pub depth: Option<usize>,
    /// The last work of the team. Missing in older snapshots.
    pub updated_ms: Option<u64>,
    pub jobs: Vec<Job>,
    #[serde(default)]
    pub events: Events,
    pub archived_usage: Option<Usage>,
}

fn default_coordinator() -> String {
    "codex".into()
}

// Hooks must not acquire the writer lock or load worker conversations.
pub(super) fn pending_events(team: &str, native: &str) -> Result<Events> {
    ensure!(
        valid_id(team) && valid_id(native),
        "invalid team or session ID"
    );
    let file = open_snapshot(&directory()?.join(format!("{native}.json")))?;
    let preview: Header<Events> = serde_json::from_reader(std::io::BufReader::new(file))?;
    // A shell of Grok may not know the personal home.
    preview.check_team(native, &std::env::current_dir()?.canonicalize()?)?;
    ensure!(
        !preview.private && preview.parley_id.as_deref() == Some(team),
        "wrong team"
    );
    Ok(preview.events.unwrap_or_default())
}

pub(super) struct Found {
    /// Missing in snapshots older than Parley IDs.
    pub id: Option<String>,
    /// Another window holds this team.
    pub open: bool,
}

/// The team saved for a chat selected inside a running CLI. An error is a
/// message for the user: this window cannot open that team.
pub(super) fn find(native: &str, host: &str, cwd: &Path) -> Result<Option<Found>> {
    let dir = directory()?;
    let path = dir.join(format!("{native}.json"));
    if !path.try_exists()? {
        return Ok(None);
    }
    let saved: Header = open_snapshot(&path)
        .and_then(|file| Ok(serde_json::from_reader(std::io::BufReader::new(file))?))
        .ok()
        .filter(|h: &Header| h.id == native && h.coordinator == host && h.version > 0)
        .context("Nie można odczytać zespołu zapisanego dla tej rozmowy.")?;
    saved.check_source(super::grok::catalog::source)?;
    let id = saved.parley_id.filter(|id| valid_id(id));
    let name = id.as_deref().unwrap_or(native);
    ensure!(
        saved.version == 1,
        "Zespół tej rozmowy zapisała nowsza wersja Parley. Zaktualizuj Parley."
    );
    ensure!(
        saved.cwd == cwd,
        "Zespół tej rozmowy należy do innego katalogu. Uruchom w nim `parley resume {name}`."
    );
    ensure!(
        !saved.private || private(),
        "Ta rozmowa ma prywatny zespół. Otwórz ją w nowym oknie przez `parley resume {name}`."
    );
    let open = is_open(&dir, native);
    Ok(Some(Found { id, open }))
}

/// A shared lock, so that two readers do not take each other for a window.
fn is_open(dir: &Path, native: &str) -> bool {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(format!("{native}.lock")))
        .is_ok_and(|lock| {
            lock.metadata().is_ok_and(|m| m.is_file())
                && matches!(lock.try_lock_shared(), Err(fs::TryLockError::WouldBlock))
        })
}

pub struct Store {
    pub id: String,
    cwd: PathBuf,
    path: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(id: &str, existing: bool) -> Result<(Self, Option<Snapshot>)> {
        Self::open_with_wait(id, existing, Duration::ZERO)
    }

    fn open_with_wait(
        id: &str,
        existing: bool,
        wait: Duration,
    ) -> Result<(Self, Option<Snapshot>)> {
        ensure!(valid_id(id), "invalid coordinator session ID");
        let dir = directory()?;
        let path = dir.join(format!("{id}.json"));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join(format!("{id}.lock")))?;
        let deadline = Instant::now() + wait;
        loop {
            match lock.try_lock() {
                Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(
                        Duration::from_millis(25)
                            .min(deadline.saturating_duration_since(Instant::now())),
                    );
                }
                result => {
                    break result.with_context(|| {
                        if super::route::finishing(id) {
                            "Agenci tego zespołu kończą jeszcze pracę rozpoczętą przed zmianą rozmowy. Poczekaj, aż skończą, i spróbuj ponownie."
                        } else {
                            "team already open in another session"
                        }
                    })?;
                }
            }
        }
        let cwd = std::env::current_dir()?.canonicalize()?;
        let state = if existing || path.try_exists()? {
            let mut bytes = Vec::new();
            open_snapshot(&path)?.read_to_end(&mut bytes)?;
            let header: Header =
                serde_json::from_slice(&bytes).context("invalid Parley team snapshot")?;
            header.check(id, &cwd)?;
            let mut saved: Snapshot =
                serde_json::from_slice(&bytes).context("invalid Parley team snapshot")?;
            let mut last = 0;
            for entry in &saved.events.pending {
                let id = entry.event.id;
                ensure!(
                    id > last && id < saved.events.next_id,
                    "invalid team event sequence"
                );
                last = id;
            }
            ensure!(
                saved.events.next_id > 0 && saved.events.next_id < u64::MAX,
                "invalid team event counter"
            );
            // Older writers may have kept turn numbers without the queue.
            for job in &mut saved.jobs {
                saved.events.next_turn = saved.events.next_turn.max(
                    job.turn
                        .checked_add(1)
                        .context("team turn counter exhausted")?,
                );
                if !job.profile.persistent {
                    job.clear_ephemeral_snapshot_fields();
                } else {
                    let mut last_turn = 0;
                    for entry in &job.results {
                        ensure!(
                            entry.turn > last_turn
                                && entry.turn <= job.turn
                                && entry.payload.is_object()
                                && (entry.result.is_some() || entry.turn == job.turn),
                            "invalid saved pending result"
                        );
                        last_turn = entry.turn;
                    }
                }
                job.history.drain(..job.history.len().saturating_sub(20));
            }
            ensure!(
                saved.events.next_turn < u64::MAX,
                "team turn counter exhausted"
            );
            Some(saved)
        } else {
            None
        };
        Ok((
            Self {
                id: id.into(),
                cwd,
                path,
                _lock: lock,
            },
            state,
        ))
    }

    pub fn save(&self, jobs: &[Job], mut data: Value) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        let records = jobs
            .iter()
            .map(|j| {
                if j.profile.persistent {
                    j.snapshot_json()
                } else {
                    let mut role = Job::new(j.next_profile().clone());
                    role.turn = j.turn;
                    if let Some(code) = j.info.get("unavailable") {
                        role.info["unavailable"] = code.clone();
                    }
                    role.prior_usage = j.usage();
                    role.info["work_ms"] = j.info["work_ms"].clone();
                    json!(role)
                }
            })
            .collect::<Vec<_>>();
        data["version"] = json!(1);
        data["private"] = json!(private());
        data["id"] = json!(self.id);
        data["cwd"] = json!(self.cwd);
        if data["coordinator"] == super::grok::BACKEND {
            data["grok_source"] = json!(super::grok::catalog::source()?);
        }
        data["custom_limits"] = json!(true);
        data["delivery_queue"] = json!(true);
        data["jobs"] = json!(records);
        {
            let mut writer = std::io::BufWriter::new(&mut file);
            serde_json::to_writer(&mut writer, &data)?;
            writer.flush()?;
        }
        // An old team may have no other time of its last work. Opening it must
        // not replace that one.
        if data["updated_ms"].is_null()
            && let Ok(old) = fs::symlink_metadata(&self.path).and_then(|m| m.modified())
        {
            file.as_file().set_modified(old)?;
        }
        file.persist(&self.path)?;
        Ok(())
    }
}

pub struct Resume {
    pub private: bool,
    pub id: String,
    pub parley_id: Option<String>,
    pub coordinator: String,
}

pub fn select(id: Option<&str>) -> Result<Resume> {
    let native = match id {
        Some(id) if valid_id(id) && directory()?.join(format!("{id}.json")).try_exists()? => {
            id.to_owned()
        }
        Some(id) => {
            let mut matching = saved()?
                .into_iter()
                .filter(|s| s.short.as_deref() == Some(id));
            let hit = matching
                .next()
                .context("unknown session in this directory")?;
            ensure!(matching.next().is_none(), "ambiguous session ID");
            hit.native
        }
        None => {
            recent()?
                .into_iter()
                .next()
                .context("no saved team in this directory")?
                .team
                .native
        }
    };
    // The previous server may still be flushing its final checkpoint.
    let (_, state) = Store::open_with_wait(&native, true, super::wake::RECONNECT)?;
    let saved = state.context("missing session")?;
    Ok(Resume {
        private: saved.private,
        id: native,
        parley_id: saved.parley_id,
        coordinator: saved.coordinator,
    })
}

struct Saved {
    native: String,
    short: Option<String>,
    coordinator: String,
    private: bool,
    /// The version of a format that this Parley cannot open.
    newer: Option<u64>,
    agents: String,
    updated_ms: Option<u64>,
    modified_ms: u64,
}

/// Far above any real team. A bigger file only leaves the list. Its full ID
/// still opens it.
const LARGEST: u64 = 256 << 20;

/// Teams of this directory, in any order.
fn saved() -> Result<Vec<Saved>> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let mut list = vec![];
    for entry in fs::read_dir(directory()?)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|s| s != "json") || !entry.file_type()?.is_file() {
            continue;
        }
        let Ok(file) = open_snapshot(&path) else {
            continue;
        };
        let meta = file.metadata()?;
        let mut bytes = Vec::new();
        if meta.len() > LARGEST || (&file).read_to_end(&mut bytes).is_err() {
            continue;
        }
        let Ok(header) = serde_json::from_slice::<Header>(&bytes) else {
            continue;
        };
        if header.cwd != cwd
            || !valid_id(&header.id)
            || header.version == 0
            || path.file_stem().and_then(|v| v.to_str()) != Some(&header.id)
        {
            continue;
        }
        let newer = (header.version > 1).then_some(header.version);
        let short = header.parley_id.filter(|id| valid_id(id));
        let mut updated_ms = header.updated_ms;
        if updated_ms.is_none()
            && let Some(id) = &short
        {
            updated_ms = topic::worked(id, &header.id);
        }
        let agents = if newer.is_some() {
            String::new()
        } else {
            let Ok(state) = serde_json::from_slice::<Snapshot>(&bytes) else {
                continue;
            };
            if header.updated_ms.is_none() {
                updated_ms = updated_ms.max(state.events.worked_ms());
            }
            let names: Vec<_> = state.jobs.iter().map(|j| &*j.profile.name).collect();
            topic::clean(&names.join(", ")).unwrap_or_default()
        };
        let modified_ms = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        list.push(Saved {
            native: header.id,
            short,
            coordinator: header.coordinator,
            private: header.private,
            newer,
            agents,
            updated_ms,
            modified_ms,
        });
    }
    Ok(list)
}

struct Recent {
    team: Saved,
    topic: String,
    updated_ms: u64,
}

/// Teams of this directory with what the conversation is about, from the last
/// answer of the manager or the last work of an agent. A file saved only
/// because the session was opened does not count.
fn recent() -> Result<Vec<Recent>> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let topics = topic::Topics::default();
    let mut list: Vec<_> = saved()?
        .into_iter()
        .map(|team| {
            let mut talk = topics.read(&team.coordinator, &team.native, &cwd);
            if !team.private && (talk.title.is_none() || talk.active_ms.is_none()) {
                let memory = topic::remembered(&team.native);
                talk.title = talk.title.or(memory.title);
                talk.active_ms = talk.active_ms.or(memory.active_ms);
            }
            let topic = if let Some(version) = team.newer {
                format!("nowszy format v{version}, zaktualizuj Parley")
            } else if team.private {
                "prywatna".into()
            } else {
                talk.title.unwrap_or_else(|| "bez tematu".into())
            };
            let updated_ms = talk
                .active_ms
                .max(team.updated_ms)
                .unwrap_or(team.modified_ms);
            Recent {
                team,
                topic,
                updated_ms,
            }
        })
        .collect();
    list.sort_by_key(|s| std::cmp::Reverse((s.updated_ms, s.team.modified_ms)));
    Ok(list)
}

fn rows(list: &[Recent]) -> Result<Vec<screen::Row>> {
    let (dir, now) = (directory()?, project::now());
    Ok(list
        .iter()
        .map(|s| {
            // Any ID shown here must select exactly this session.
            let short = s.team.short.as_ref().filter(|id| {
                let same = |o: &&Recent| o.team.short.as_ref() == Some(*id);
                list.iter().filter(same).count() == 1
            });
            screen::Row {
                time: topic::when(s.updated_ms, now),
                topic: s.topic.clone(),
                cli: topic::clean(&s.team.coordinator).unwrap_or_default(),
                id: short.unwrap_or(&s.team.native).clone(),
                agents: s.team.agents.clone(),
                open: is_open(&dir, &s.team.native),
            }
        })
        .collect())
}

pub fn list() -> Result<()> {
    let list = recent()?;
    if list.is_empty() {
        println!("Brak zapisanych zespołów w tym katalogu.");
    } else {
        screen::print(&rows(&list)?);
    }
    Ok(())
}

/// The session chosen in this terminal, or None if the user left the list.
pub fn choose() -> Result<Option<String>> {
    let mut list = recent()?;
    ensure!(!list.is_empty(), "no saved team in this directory");
    let pick = if list.len() == 1 {
        Some(0)
    } else {
        let dir = directory()?;
        screen::choose(&rows(&list)?, |i| {
            let team = &list[i].team;
            if team.newer.is_some() {
                Some("Tę sesję zapisała nowsza wersja Parley. Zaktualizuj Parley.".into())
            } else if !is_open(&dir, &team.native) {
                None
            } else if super::route::finishing(&team.native) {
                Some("Agenci tej sesji kończą jeszcze pracę. Spróbuj za chwilę.".into())
            } else {
                Some("Ta sesja jest otwarta w innym oknie.".into())
            }
        })?
    };
    Ok(pick.map(|i| list.swap_remove(i).team.native))
}

#[test]
fn failed_reservations_roll_back_only_new_marks_and_retry_after_recovery() {
    use super::Team;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("snapshots");
    fs::create_dir(&dir).unwrap();
    let path = dir.join("session.json");
    let mut team = Team::default();
    team.store = Some(Store {
        id: "session".into(),
        cwd: tmp.path().into(),
        path: path.clone(),
        _lock: tempfile::tempfile().unwrap(),
    });
    team.events.push(None, "result", "completed");
    team.events.push(None, "result", "completed");
    assert!(team.reserve_wake(&[1], false).unwrap());
    assert!(!team.reserve_wake(&[1], false).unwrap());
    let saved = fs::read(&path).unwrap();
    let moved = tmp.path().join("moved");
    fs::rename(&dir, &moved).unwrap();
    assert!(team.save_failed().is_none());
    assert!(team.reserve_wake(&[1, 2], false).is_err());
    let since = team.save_failed().expect("first failed checkpoint");
    assert!(team.reserve_wake(&[1, 2], true).is_err());
    assert_eq!(team.save_failed(), Some(since));
    assert!(team.events.pending[0].woken);
    assert!(!team.events.pending[1].woken);
    assert!(team.events.pending.iter().all(|p| !p.notified));
    assert_eq!(team.events.pending.len(), 3);
    assert_eq!(team.events.pending[2].event.kind, "save_error");
    fs::rename(moved, &dir).unwrap();
    assert_eq!(fs::read(&path).unwrap(), saved);
    assert!(team.reserve_wake(&[1, 2], false).unwrap());
    assert!(team.save_failed().is_none());
    assert_eq!(team.events.pending[2].event.kind, "save_error");
    assert!(team.reserve_wake(&[1, 2], true).unwrap());
    let saved: Snapshot = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(
        saved
            .events
            .pending
            .iter()
            .take(2)
            .all(|p| p.woken && p.notified)
    );
}

#[test]
fn grok_profile_keeps_the_home_of_a_saved_chat() {
    let header = |extra: Value| -> Header {
        let mut data = json!({"version":1,"cwd":"/p","id":"n","coordinator":"grok"});
        data.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(data).unwrap()
    };
    let source = || Ok(PathBuf::from("/home/.grok"));
    let same = header(json!({"grok_source":"/home/.grok/"}));
    same.check_source(source).unwrap();
    let other = header(json!({"grok_source":"/work/grok"}));
    let e = other.check_source(source).unwrap_err().to_string();
    assert!(e.contains("GROK_HOME=/work/grok"), "{e}");
    // Chats of other hosts never ask for the Grok home.
    let unknown = || -> Result<PathBuf> { anyhow::bail!("no Grok") };
    header(json!({})).check_source(unknown).unwrap();
}
