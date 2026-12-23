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
    let home = PathBuf::from(std::env::var_os("HOME").context("missing HOME")?);
    ensure!(home.is_absolute(), "HOME must be absolute");
    let dir = home.join(".local/state/parley/teams");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "unsafe Parley sessions directory"
    );
    Ok(dir)
}

#[derive(Deserialize)]
pub struct Snapshot {
    version: u8,
    cwd: PathBuf,
    id: String,
    #[serde(default = "default_coordinator")]
    pub coordinator: String,
    pub parallel: usize,
    pub depth: usize,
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
        jobs: &[Job],
        parallel: usize,
        depth: usize,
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
                    json!(role)
                }
            })
            .collect::<Vec<_>>();
        let data = json!({"version":1,"coordinator":coordinator,"id":self.id,"cwd":self.cwd,"parallel":parallel,"depth":depth,"jobs":records,"archived_usage":archived_usage});
        serde_json::to_writer(&mut file, &data)?;
        file.flush()?;
        file.persist(&self.path)?;
        Ok(())
    }
}

pub fn select(id: Option<&str>) -> Result<(String, String)> {
    let id = match id {
        Some(id) => id.to_owned(),
        None => {
            sessions()?
                .into_iter()
                .next()
                .context("no saved team in this directory")?
                .0
        }
    };
    let (_, state) = Store::open(&id, true)?;
    Ok((id, state.context("missing session")?.coordinator))
}

fn sessions() -> Result<Vec<(String, String)>> {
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
                state.id,
                format!("{}  {roles}", state.coordinator),
            ));
        }
    }
    list.sort_by_key(|item| std::cmp::Reverse(item.0));
    Ok(list.into_iter().map(|(_, id, roles)| (id, roles)).collect())
}

pub fn list() -> Result<()> {
    let list = sessions()?;
    if list.is_empty() {
        println!("Brak zapisanych zespołów w tym katalogu.");
    }
    for (id, roles) in list {
        println!("{id}  {roles}");
    }
    Ok(())
}
