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

/// Whether the settings Claude will use turn off the hooks of Parley. What
/// cannot be read here (MDM, remote policy) shows up as a missing first hook.
pub(super) fn hooks_off(opts: &[String]) -> bool {
    let system = Path::new(if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else {
        "/etc/claude-code"
    });
    let user = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".claude")));
    let sources = opts.iter().enumerate().rev().find_map(|(i, arg)| {
        let value = arg.strip_prefix("--setting-sources")?;
        match value.strip_prefix('=') {
            Some(list) => Some(list.to_owned()),
            None => value.is_empty().then(|| opts.get(i + 1).cloned())?,
        }
    });
    hooks_off_in(
        opts,
        system,
        user.as_deref(),
        Path::new(""),
        sources.as_deref(),
    )
}

fn hooks_off_in(
    opts: &[String],
    system: &Path,
    user: Option<&Path>,
    project: &Path,
    sources: Option<&str>,
) -> bool {
    let read = |path: PathBuf| super::access::settings(path.to_str()?);
    // Later files of the policy win over the earlier ones.
    let mut policy = vec![system.join("managed-settings.json")];
    if let Ok(dir) = system.join("managed-settings.d").read_dir() {
        let mut extra: Vec<_> = dir.flatten().map(|e| e.path()).collect();
        extra.retain(|p| p.extension().is_some_and(|e| e == "json"));
        extra.sort();
        policy.extend(extra);
    }
    let policy: Vec<_> = policy.into_iter().rev().filter_map(read).collect();
    let managed = |key: &str| policy.iter().find_map(|s| s[key].as_bool());
    if managed("allowManagedHooksOnly") == Some(true) {
        return true;
    }
    let used = |name: &str| sources.is_none_or(|s| s.split(',').any(|s| s.trim() == name));
    let file = |name: &str, path: Option<PathBuf>| {
        path.filter(|_| used(name)).and_then(read)?["disableAllHooks"].as_bool()
    };
    managed("disableAllHooks")
        .or_else(|| {
            let (i, start) = super::access::settings_value(opts)?;
            super::access::settings(&opts[i][start..])?["disableAllHooks"].as_bool()
        })
        .or_else(|| file("local", Some(project.join(".claude/settings.local.json"))))
        .or_else(|| file("project", Some(project.join(".claude/settings.json"))))
        .or_else(|| file("user", user.map(|d| d.join("settings.json"))))
        .unwrap_or(false)
}

#[test]
fn hooks_are_off_by_the_strongest_settings_file() {
    let dir = tempfile::tempdir().unwrap();
    let [system, user, project] = ["system", "user", "project"].map(|d| dir.path().join(d));
    std::fs::create_dir_all(system.join("managed-settings.d")).unwrap();
    std::fs::create_dir_all(&user).unwrap();
    std::fs::create_dir_all(project.join(".claude")).unwrap();
    let off = |opts: &[&str], sources: Option<&str>| {
        let opts: Vec<_> = opts.iter().map(|s| s.to_string()).collect();
        hooks_off_in(&opts, &system, Some(&user), &project, sources)
    };
    let set = |path: PathBuf, value: bool| {
        std::fs::write(path, format!(r#"{{"disableAllHooks":{value}}}"#)).unwrap()
    };
    assert!(!off(&[], None));
    set(user.join("settings.json"), true);
    assert!(off(&[], None));
    assert!(!off(&[], Some("project,local")));
    set(project.join(".claude/settings.json"), false);
    assert!(!off(&[], None));
    set(project.join(".claude/settings.local.json"), true);
    assert!(off(&[], None));
    assert!(!off(&["--settings", r#"{"disableAllHooks":false}"#], None));
    set(system.join("managed-settings.json"), false);
    assert!(!off(&["--settings", r#"{"disableAllHooks":true}"#], None));
    set(system.join("managed-settings.d/10.json"), true);
    assert!(off(&[], None));
    set(system.join("managed-settings.d/10.json"), false);
    std::fs::write(
        system.join("managed-settings.d/20.json"),
        r#"{"allowManagedHooksOnly":true}"#,
    )
    .unwrap();
    assert!(off(&[], None));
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
