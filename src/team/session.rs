//! Local snapshots keyed by the coordinator's session, never just
//! the working directory. Native conversation contents stay with each CLI.
use super::{Job, Usage, events::Events};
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
    events: Option<E>,
}

impl<E> Header<E> {
    fn check(&self, native: &str, cwd: &Path) -> Result<()> {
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
    pub parallel: Option<usize>,
    pub depth: Option<usize>,
    #[serde(default)]
    pub read_only: bool,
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
    preview.check(native, &std::env::current_dir()?.canonicalize()?)?;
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
    let open = File::open(dir.join(format!("{native}.lock")))
        .is_ok_and(|lock| matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)));
    Ok(Some(Found { id, open }))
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
                    job.history.clear();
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
                    json!(j)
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
        data["custom_limits"] = json!(true);
        data["jobs"] = json!(records);
        serde_json::to_writer(&mut file, &data)?;
        file.flush()?;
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
            let mut matching = sessions()?
                .into_iter()
                .filter(|s| s.short.as_deref() == Some(id));
            let hit = matching
                .next()
                .context("unknown session in this directory")?;
            ensure!(matching.next().is_none(), "ambiguous session ID");
            hit.native
        }
        None => {
            sessions()?
                .into_iter()
                .next()
                .context("no saved team in this directory")?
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

struct Summary {
    native: String,
    short: Option<String>,
    roles: String,
}

fn sessions() -> Result<Vec<Summary>> {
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
        let mut bytes = Vec::new();
        if (&file).read_to_end(&mut bytes).is_err() {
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
        let roles = if header.version > 1 {
            format!("nowszy format v{} · zaktualizuj Parley", header.version)
        } else {
            let Ok(state) = serde_json::from_slice::<Snapshot>(&bytes) else {
                continue;
            };
            let roles = state
                .jobs
                .iter()
                .map(|j| j.profile.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("{}  {roles}", state.coordinator)
        };
        list.push((
            file.metadata()?.modified()?,
            Summary {
                native: header.id,
                short: header.parley_id.filter(|id| valid_id(id)),
                roles,
            },
        ));
    }
    list.sort_by_key(|item| std::cmp::Reverse(item.0));
    Ok(list.into_iter().map(|(_, item)| item).collect())
}

pub fn list() -> Result<()> {
    let list = sessions()?;
    if list.is_empty() {
        println!("Brak zapisanych zespołów w tym katalogu.");
    }
    for s in list {
        if let Some(id) = s.short {
            print!("{id}  ");
        }
        println!("{}  {}", s.native, s.roles);
    }
    Ok(())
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
