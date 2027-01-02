//! Only a successful, complete native table replaces the previous catalog.
use super::{BACKEND, FIXED};
use crate::team::{
    config::{self, Registry},
    journal, project,
    quota::Reason,
    session,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize)]
struct Catalog {
    models: Vec<String>,
    version: String,
    at: u64,
}

fn id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && !s.starts_with('-')
        && !s.eq_ignore_ascii_case("default")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-:".contains(&c))
        && crate::team::diagnostics::clean(s, 200) == s
}

fn rows(bytes: &[u8]) -> Result<Vec<String>> {
    let lines: Vec<_> = std::str::from_utf8(bytes)?.lines().map(str::trim).collect();
    let table = lines.iter().position(|l| *l == "Available models:");
    let (intro, table) = lines.split_at(table.context("Brak tabeli modeli Groka.")?);
    let mut models: Vec<String> = vec![];
    for line in table {
        let marked = ["* ", "★ ", "- "].iter().find_map(|m| line.strip_prefix(m));
        let Some(name) = marked else { continue };
        let name = name.strip_suffix("(default)").unwrap_or(name).trim();
        // The alias of the default model and anything new are no models.
        if id(name) && !models.iter().any(|m| m == name) {
            models.push(name.into());
        }
    }
    // Without a login the table has only the alias, and the exit code is zero.
    let anonymous = |l: &&str| l.contains("not authenticated") || l.contains("Not signed in");
    if !models.iter().any(|m| m == FIXED) && intro.iter().any(anonymous) {
        return Err(Reason::GrokNoLogin.into());
    }
    ensure!(!models.is_empty(), "Pusty katalog modeli Groka.");
    Ok(models)
}

pub(in crate::team) fn source() -> Result<PathBuf> {
    let mut cmd = Command::new(BACKEND);
    super::original(&mut cmd)?;
    let source = std::env::var_os("PARLEY_GROK_SOURCE")
        .or_else(|| std::env::var_os("GROK_HOME"))
        .map(PathBuf::from)
        .unwrap_or(config::home()?.join(".grok"));
    super::resolved(&source)
}

fn file() -> Result<PathBuf> {
    let mut key = DefaultHasher::new();
    source()?.hash(&mut key);
    Ok(config::home()?
        .join(".local/state/parley/catalog")
        .join(format!("grok-{:016x}.json", key.finish())))
}

fn load(path: &Path) -> Option<Catalog> {
    let data: Catalog =
        serde_json::from_reader(journal::open(path, false).ok()?.take(1 << 20)).ok()?;
    (data.version.starts_with("2.")
        && super::release(&data.version)
        && !data.models.is_empty()
        && data.models.iter().all(|m| id(m))
        && data.at <= project::now())
    .then_some(data)
}

fn fresh(data: &Catalog) -> bool {
    project::now().saturating_sub(data.at) < 300_000
}

fn usable(path: &Path) -> Option<Catalog> {
    load(path).filter(|c| c.models.iter().any(|m| m == FIXED))
}

fn describe(data: Option<Catalog>, installed: bool) -> Value {
    let mut entry = json!({"source":"grok models","models":[],"available":false});
    if installed {
        // Clients read the schema of spawn once, maybe before any catalog.
        entry["without_effort"] = json!([FIXED]);
    } else {
        entry["reason"] = json!("missing_cli");
    }
    let Some(data) = data else {
        if installed {
            entry["reason"] = json!("catalog_unavailable");
        }
        return entry;
    };
    entry["age_seconds"] = json!(project::now().saturating_sub(data.at) / 1000);
    entry["version"] = json!(data.version);
    if data.models.iter().any(|m| m == FIXED) {
        entry["available"] = json!(installed);
    }
    entry["models"] = json!(
        data.models
            .iter()
            .map(|m| if m == FIXED {
                json!(m)
            } else {
                json!({"id":m,"available":false,"reason":"unknown_effort"})
            })
            .collect::<Vec<_>>()
    );
    entry
}

pub(in crate::team) fn entry() -> Result<Value> {
    let exe = super::executable().ok();
    let path = file()?;
    let mut entry = describe(load(&path), exe.is_some());
    // Another process may have checked the version.
    let noted = std::fs::read_to_string(path.with_extension("lock"));
    let bad = [
        *super::UNSUPPORTED.lock().unwrap(),
        noted.ok().and_then(|key| key.parse().ok()),
    ];
    if let Some(key) = exe.and_then(|exe| super::program(&exe).ok())
        && bad.contains(&Some(key))
    {
        entry["reason"] = json!("unsupported_version");
        entry["available"] = json!(false);
    }
    Ok(entry)
}

fn store(path: &Path, version: String, raw: &[u8]) -> Result<()> {
    let data = Catalog {
        models: rows(raw)?,
        version,
        at: project::now(),
    };
    let tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer(tmp.as_file(), &data)?;
    tmp.persist(path)?;
    Ok(())
}

/// Before an agent is chosen or started. Only a missing catalog is worth a
/// longer wait. An old one still serves when Grok does not answer.
pub(in crate::team) fn ready(reg: &Registry) -> Result<()> {
    let path = file()?;
    let old = usable(&path);
    if old.as_ref().is_some_and(fresh) {
        return Ok(());
    }
    let limit = Duration::from_secs(if old.is_some() { 2 } else { 5 });
    match refresh(reg, limit, old.is_some()) {
        Err(e) if usable(&path).is_none() => Err(e),
        _ => Ok(()),
    }
}

/// An automatic refresh gives way to another one and to a recent failure.
pub(in crate::team) fn refresh(reg: &Registry, timeout: Duration, automatic: bool) -> Result<()> {
    if !config::installed(BACKEND, reg) {
        return Ok(());
    }
    let until = Instant::now() + timeout;
    let path = file()?;
    session::private_dir("catalog")?;
    let result = refresh_locked(&path, (!automatic).then_some(until), || {
        let remaining = || {
            until
                .checked_duration_since(Instant::now())
                .ok_or(std::io::Error::from(ErrorKind::TimedOut))
        };
        let version = super::verified(remaining()?)?;
        let mut cmd = Command::new(BACKEND);
        super::original(&mut cmd)?;
        let raw =
            crate::team::quota::read_catalog(cmd.arg("models").env("NO_COLOR", "1"), remaining()?)
                .context("Polecenie grok models nie powiodło się")?;
        store(&path, version, &raw)
    });
    result.map_err(|e| {
        let late = |e: &std::io::Error| e.kind() == ErrorKind::TimedOut;
        if e.chain()
            .any(|cause| cause.downcast_ref().is_some_and(late))
        {
            return anyhow::anyhow!("Grok nie odpowiedział w ciągu {} s.", timeout.as_secs());
        }
        if e.is::<Reason>() {
            // What an account could use says nothing after a logout.
            let _ = std::fs::remove_file(&path);
        }
        e
    })
}

fn refresh_locked(
    path: &Path,
    wait: Option<Instant>,
    probe: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let mut lock = journal::open(&path.with_extension("lock"), true)?;
    let mut waited = false;
    while let Err(e) = lock.try_lock() {
        match (e, wait) {
            (std::fs::TryLockError::Error(e), _) => return Err(e.into()),
            (_, None) => return Ok(()),
            (_, Some(until)) if Instant::now() >= until => {
                return Err(std::io::Error::from(ErrorKind::TimedOut).into());
            }
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
        waited = true;
    }
    // A nonempty lock marks a failed probe across processes. Manual refresh
    // ignores the cooldown and a failed probe never replaces the last catalog.
    let meta = lock.metadata()?;
    let failed = meta.len() != 0
        && meta
            .modified()?
            .elapsed()
            .is_ok_and(|age| age < Duration::from_secs(30));
    let automatic = wait.is_none();
    if (automatic && failed) || ((automatic || waited) && load(path).is_some_and(|c| fresh(&c))) {
        return Ok(());
    }
    lock.set_len(0)?;
    let result = probe();
    if result.is_err() {
        // The program with a wrong version, or 0.
        let key = super::UNSUPPORTED.lock().unwrap().unwrap_or(0);
        write!(lock, "{key}")?;
    }
    result
}

#[test]
fn grok_worker_catalog_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("models");
    let fail = || anyhow::bail!("offline");
    assert!(refresh_locked(&path, None, fail).is_err());
    refresh_locked(&path, None, || panic!("retried too soon"))?;
    let soon = || Some(Instant::now() + Duration::from_millis(100));
    assert!(refresh_locked(&path, soon(), fail).is_err());
    let lock = journal::open(&path.with_extension("lock"), true)?;
    lock.set_modified(std::time::SystemTime::now() - Duration::from_secs(31))?;
    // A process forked by a parallel test holds the inherited lock until exec,
    // and an automatic refresh then rightly skips its turn.
    let until = Instant::now() + Duration::from_secs(5);
    let mut probed = false;
    while !probed && Instant::now() < until {
        refresh_locked(&path, None, || {
            probed = true;
            Ok(())
        })?;
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(probed, "no retry after the cooldown");
    assert_eq!(lock.metadata()?.len(), 0);
    // Another process is reading it.
    lock.lock()?;
    refresh_locked(&path, None, || panic!("two at once"))?;
    let e = refresh_locked(&path, soon(), || panic!("two at once")).unwrap_err();
    assert!(e.downcast_ref::<std::io::Error>().unwrap().kind() == ErrorKind::TimedOut);
    Ok(())
}

#[test]
fn grok_worker_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models");
    let store_rows = |raw: &[u8]| store(&path, "2.0.31".into(), raw);
    store_rows(b"You are logged in with x.com.\n\nDefault model: grok-4.7\n\nAvailable models:\n  - default\n  * grok-4.7 (default)\n  - other\n  - grok-4.7\n  a new kind of row\n")
        .unwrap();
    let anonymous = b"You are not authenticated.\n\nAvailable models:\n  * default (default)\n";
    assert!(store_rows(anonymous).unwrap_err().is::<Reason>());
    for bad in [
        "Default: grok-4.7",
        "Available models:\n",
        "Available models:\n--bad",
    ] {
        assert!(store_rows(bad.as_bytes()).is_err());
    }
    let mut old = load(&path).unwrap();
    old.at -= 301000;
    let entry = describe(Some(old), true);
    assert!(entry["age_seconds"].as_u64().unwrap() >= 301);
    assert_eq!(
        entry["models"],
        json!(["grok-4.7",{"id":"other","available":false,"reason":"unknown_effort"}])
    );
    assert_eq!(entry["without_effort"], json!([FIXED]));
    assert!(super::banner(b"grok 2 [unified]").is_none());
}
