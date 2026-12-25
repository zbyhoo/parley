//! Local snapshots keyed by the coordinator's session, never just
//! the working directory. Native conversation contents stay with each CLI.
use super::{Job, Usage};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::json;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::PathBuf;

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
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

#[derive(Deserialize)]
pub struct Snapshot {
    version: u8,
    #[serde(default)]
    private: bool,
    cwd: PathBuf,
    pub id: String,
    pub parley_id: Option<String>,
    #[serde(default = "default_coordinator")]
    pub coordinator: String,
    #[serde(default)]
    pub custom_limits: bool,
    pub parallel: Option<usize>,
    pub depth: Option<usize>,
    pub jobs: Vec<Job>,
    pub archived_usage: Option<Usage>,
}

fn default_coordinator() -> String {
    "codex".into()
}

pub struct Store {
    pub id: String,
    cwd: PathBuf,
    path: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(id: &str, existing: bool) -> Result<(Self, Option<Snapshot>)> {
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
        lock.try_lock()
            .context("team already open in another session")?;
        let cwd = std::env::current_dir()?.canonicalize()?;
        let state = if existing || path.try_exists()? {
            let saved: Snapshot = serde_json::from_reader(File::open(&path)?)
                .context("invalid Parley team snapshot")?;
            ensure!(
                saved.version == 1 && saved.id == id && saved.cwd == cwd,
                "wrong project or team snapshot version"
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

    pub fn save(
        &self,
        coordinator: &str,
        parley_id: &str,
        jobs: &[Job],
        parallel: Option<usize>,
        depth: Option<usize>,
        archived_usage: Option<Usage>,
    ) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        let records = jobs
            .iter()
            .map(|j| {
                if j.profile.persistent {
                    json!(j)
                } else {
                    let mut role = Job::new(j.profile.clone());
                    role.prior_usage = j.usage();
                    role.info["work_ms"] = j.info["work_ms"].clone();
                    json!(role)
                }
            })
            .collect::<Vec<_>>();
        let data = json!({"version":1,"private":std::env::var("PARLEY_PRIVATE").as_deref()==Ok("1"),"parley_id":parley_id,"coordinator":coordinator,"id":self.id,"cwd":self.cwd,"custom_limits":true,"parallel":parallel,"depth":depth,"jobs":records,"archived_usage":archived_usage});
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
    let (_, state) = Store::open(&native, true)?;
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
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let Ok(state) = serde_json::from_reader::<_, Snapshot>(file) else {
            continue;
        };
        if state.cwd == cwd
            && state.version == 1
            && path.file_stem().and_then(|v| v.to_str()) == Some(&state.id)
        {
            let roles = state
                .jobs
                .iter()
                .map(|j| j.profile.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            list.push((
                entry.metadata()?.modified()?,
                Summary {
                    native: state.id,
                    short: state.parley_id,
                    roles: format!("{}  {roles}", state.coordinator),
                },
            ));
        }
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
