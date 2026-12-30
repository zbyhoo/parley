//! Pick hook names before the first turn. Older Claude releases can ignore
//! every configured hook if even one event name is unknown.
use crate::team::{project, quota, session};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufReader, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

type Version = [u32; 3];

fn parse(version: &str) -> Option<Version> {
    let mut parts = version.split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        let part = parts.next()?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *n = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    serde_json::from_reader(BufReader::new(file.take(64 * 1024))).ok()
}

fn native(path: &Path) -> Option<Version> {
    let dir = path.parent()?;
    if dir.ends_with("versions") {
        return parse(path.file_name()?.to_str()?);
    }
    if path.ends_with("claude") && dir.parent()?.ends_with("Caskroom/claude-code") {
        return parse(dir.file_name()?.to_str()?);
    }
    None
}

fn installed_version(exe: &Path, canonical: &Path) -> Option<Version> {
    if let Some(version) = native(canonical) {
        return Some(version);
    }
    // versions/X.Y.Z can itself be a link into a macOS application bundle.
    let mut path = exe.to_owned();
    for _ in 0..16 {
        let Ok(next) = path.read_link() else { break };
        path = path.parent()?.join(next);
        if let Some(version) = native(&path) {
            return Some(version);
        }
    }
    let package = canonical
        .ancestors()
        .find(|p| p.ends_with("@anthropic-ai/claude-code"))?;
    let manifest: serde_json::Value = read_json(&package.join("package.json"))?;
    parse(manifest["version"].as_str()?)
}

#[derive(Serialize, Deserialize)]
struct Cached {
    key: u64,
    at: u64,
    version: Option<Version>,
}

fn cache_key(exe: &Path, path: &Path) -> Option<u64> {
    let meta = path.metadata().ok()?;
    let mut hash = DefaultHasher::new();
    // A shim may select a different installation per working directory.
    (
        exe,
        path,
        std::env::current_dir().ok()?,
        meta.dev(),
        meta.ino(),
        meta.size(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
        .hash(&mut hash);
    Some(hash.finish())
}

fn probe(exe: &Path, key: Option<u64>) -> Result<Option<Version>> {
    let cache = session::private_dir("cli").ok().zip(key);
    let at = project::now();
    if let Some((dir, key)) = &cache
        && let Some(old) = read_json::<Cached>(&dir.join("claude-version.json"))
        && old.key == *key
        && let Some(age) = at.checked_sub(old.at)
    {
        // Shims can switch targets without touching the executable.
        let ttl_ms = if old.version.is_some() {
            300_000
        } else {
            30_000
        };
        if age < ttl_ms {
            return Ok(old.version);
        }
    }
    let mut cmd = Command::new(exe);
    cmd.arg("--version");
    let bytes =
        quota::guarded(|| Ok(quota::read_catalog(&mut cmd, Duration::from_millis(450)).ok()))?;
    let version = bytes.as_deref().and_then(|bytes| {
        let line = std::str::from_utf8(bytes).ok()?.trim();
        parse(line.strip_suffix(" (Claude Code)").unwrap_or(line))
    });
    if let Some((dir, key)) = cache
        && let Ok(file) = tempfile::NamedTempFile::new_in(&dir)
        && serde_json::to_writer(&file, &Cached { key, at, version }).is_ok()
    {
        let _ = file.persist(dir.join("claude-version.json"));
    }
    Ok(version)
}

fn executable() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("claude"))
        .find(|path| {
            path.is_file()
                && std::ffi::CString::new(path.as_os_str().as_bytes())
                    .is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::X_OK) } == 0)
        })
}

pub(super) fn version(allow_probe: bool) -> Result<Option<Version>> {
    let Some(exe) = executable() else {
        return Ok(None);
    };
    let Ok(path) = exe.canonicalize() else {
        return Ok(None);
    };
    if let Some(version) = installed_version(&exe, &path) {
        return Ok(Some(version));
    }
    if !allow_probe {
        return Ok(None);
    }
    probe(&exe, cache_key(&exe, &path))
}
