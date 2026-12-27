//! Limited editor linked into the app. No CLI/IPC export or generic file access.
use super::*;
use std::ffi::{CStr, CString, c_char};
use std::io::{Read, Write};
use std::os::fd::IntoRawFd;
use std::path::Path;
use std::sync::Mutex;

const LIMIT: usize = 1024 * 1024;
type Policy = BTreeMap<String, Project>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    project: String,
    name: String,
    folder: PathBuf,
    host: String,
    model: String,
    prompt: String,
    remove: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    revision: String,
    edit: Edit,
}

// Each read returns an opaque ticket. A save compares actual bytes, including
// whitespace, to the matching snapshot. Never return the prompts to Swift.
static LAST: Mutex<Option<(String, Option<Vec<u8>>)>> = Mutex::new(None);

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn checked_dir(create: bool) -> Result<PathBuf> {
    let d = root()?;
    let home = d.ancestors().nth(4).context("home")?;
    for p in d.ancestors().take(5) {
        if exists(p)? {
            let m = fs::symlink_metadata(p)?;
            ensure!(
                m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o022 == 0,
                "directory"
            );
            if p == home {
                ensure!(p.canonicalize()? == p, "home");
            }
        }
    }
    if create {
        session::private_dir("service")?;
    }
    if exists(&d)? {
        dir()?;
    }
    Ok(d)
}

fn load(path: &Path) -> Result<Option<Vec<u8>>> {
    if !exists(path)? {
        // A crash between moving the policy aside and publishing a new
        // one must not let the next edit silently start an empty policy.
        if let Some(dir) = path.parent()
            && exists(dir)?
        {
            for item in fs::read_dir(dir)? {
                ensure!(
                    !item?
                        .file_name()
                        .as_encoded_bytes()
                        .starts_with(b"policy.backup-"),
                    "missing policy"
                );
            }
        }
        return Ok(None);
    }
    let f = journal::open(path, false)?;
    ensure!(f.metadata()?.mode() & 0o7777 == 0o600, "mode");
    let mut data = Vec::new();
    f.take((LIMIT + 1) as u64).read_to_end(&mut data)?;
    ensure!(data.len() <= LIMIT, "size");
    Ok(Some(data))
}

// serde_json::Value normally discards duplicate keys. Count member separators
// outside JSON strings, then compare with the number of retained members.
fn parse(data: &[u8]) -> Result<(Policy, Value)> {
    fn members(v: &Value) -> usize {
        match v {
            Value::Object(m) => m.len() + m.values().map(members).sum::<usize>(),
            Value::Array(a) => a.iter().map(members).sum(),
            _ => 0,
        }
    }
    let raw: Value = serde_json::from_slice(data)?;
    let (mut quote, mut escape, mut count) = (false, false, 0);
    for &b in data {
        if escape {
            escape = false;
        } else if b == b'\\' {
            escape = true;
        } else if b == b'"' {
            quote = !quote;
        } else if !quote && b == b':' {
            count += 1;
        }
    }
    ensure!(members(&raw) == count, "duplicate");
    Ok((serde_json::from_slice(data)?, raw))
}
fn apply(raw: &mut Value, e: Edit) -> Result<()> {
    ensure!(
        session::valid_id(&e.project) && session::valid_id(&e.name),
        "id"
    );
    if e.remove {
        raw[&e.project]["tasks"]
            .as_object_mut()
            .context("missing")?
            .remove(&e.name)
            .context("missing")?;
        return Ok(());
    }
    ensure!(
        e.folder.parent().is_some()
            && e.folder.is_absolute()
            && e.folder.is_dir()
            && e.folder.canonicalize()? == e.folder,
        "folder"
    );
    ensure!(
        !e.prompt.trim().is_empty() && e.prompt.len() <= 64000 && !e.prompt.contains('\0'),
        "prompt"
    );
    ensure!(
        e.model.is_empty()
            || (e.model.len() <= 160
                && e.model.as_bytes()[0].is_ascii_alphanumeric()
                && !e.model.contains("..")
                && e.model
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.:@+/[]-".contains(&c))),
        "model"
    );
    let mut agent = json!({"name":"Ada","backend":e.host,"task":e.prompt});
    if !e.model.is_empty() {
        agent["model"] = json!(e.model);
    }
    tasks(&[serde_json::from_value(agent.clone())?])?;
    let project = raw
        .as_object_mut()
        .context("object")?
        .entry(e.project)
        .or_insert_with(|| json!({"path":e.folder}));
    ensure!(project["path"] == json!(e.folder), "different project");
    let map = project
        .as_object_mut()
        .context("project")?
        .entry("tasks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("tasks")?;
    ensure!(!map.contains_key(&e.name), "exists");
    map.insert(e.name, json!({"agents":[agent]}));
    Ok(())
}

fn idle(require_db: bool) -> Result<File> {
    let d = checked_dir(true)?;
    let lock = file("runner.lock")?;
    lock.try_lock()?;
    if require_db || exists(&d.join("state.sqlite"))? {
        let db = reader()?;
        ensure!(db.rows("PRAGMA user_version", &[])? == ["1"], "schema");
        // The daemon records both queue requests and observed interactive
        // sessions. Only request rows belong to the runner.
        let active = "SELECT 1 FROM jobs WHERE request IS NOT NULL AND
            (status IS NULL OR status NOT IN ('done','cancelled','failed','uncertain',
            'coordinator_finished','needs_decision','limit','denied')) LIMIT 1";
        ensure!(db.rows(active, &[])?.is_empty(), "active");
    }
    Ok(lock)
}
#[unsafe(no_mangle)]
extern "C" fn parley_idle(require_db: i32) -> i32 {
    std::panic::catch_unwind(|| {
        idle(require_db != 0)
            .map(IntoRawFd::into_raw_fd)
            .unwrap_or(-1)
    })
    .unwrap_or(-1)
}

#[cfg(target_os = "macos")]
fn backup(path: &Path, dest: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let a = CString::new(path.as_os_str().as_bytes())?;
    let b = CString::new(dest.as_os_str().as_bytes())?;
    ensure!(
        unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } == 0,
        "backup"
    );
    Ok(())
}
#[cfg(not(target_os = "macos"))]
fn backup(_: &Path, _: &Path) -> Result<()> {
    bail!("macOS")
}

fn publish(d: &Path, path: &Path, old: &Option<Vec<u8>>, data: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(d)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    ensure!(tmp.as_file().metadata()?.mode() & 0o7777 == 0o600, "mode");
    let dest = d.join(format!("policy.backup-{}", launcher::uuid()?));
    let folder = File::open(d)?;
    if old.is_some() {
        backup(path, &dest)?;
        if let Err(error) = folder.sync_all() {
            backup(&dest, path)?;
            return Err(error.into());
        }
    }
    // Never replace a file published by another process, even in the gap
    // between moving the old file aside and making the new one visible.
    let result = (|| -> Result<()> {
        if old.is_some() {
            ensure!(&load(&dest)? == old, "conflict");
        }
        tmp.persist_noclobber(path)?;
        Ok(())
    })();
    if result.is_err() && old.is_some() {
        backup(&dest, path)?;
    }
    folder.sync_all()?;
    result
}
fn handle(bytes: &[u8]) -> Result<Value> {
    let mut last = LAST.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    let request = if bytes == b"list" {
        None
    } else {
        Some(serde_json::from_slice::<Request>(bytes)?)
    };
    let d = checked_dir(request.is_some())?;
    let path = d.join("policy.json");
    let old = load(&path)?;
    let (policy, mut raw) = parse(old.as_deref().unwrap_or(b"{}"))?;
    if let Some(req) = request {
        let daemon = file("daemon.lock")?;
        if daemon.try_lock().is_err() {
            return Ok(json!("active"));
        }
        let Ok(_slot) = idle(false) else {
            return Ok(json!("active"));
        };
        let (ticket, snapshot) = last.as_ref().context("stale")?;
        if ticket != &req.revision || snapshot != &old {
            return Ok(json!("stale"));
        }
        apply(&mut raw, req.edit)?;
        let data = serde_json::to_vec_pretty(&raw)?;
        ensure!(data.len() <= LIMIT, "size");
        parse(&data)?;
        publish(&d, &path, &old, &data)?;
        *last = None;
        return Ok(json!("ok"));
    }
    let mut entries = Vec::new();
    for (project, p) in policy {
        for (name, rule) in p.tasks {
            let (mcp, write) = match rule {
                Plan::Agents { mcp, .. } => (mcp, false),
                Plan::Coordinator { mcp, coordinator } => (mcp, coordinator.write),
            };
            entries.push(
                json!({"project":project,"name":name,"folder":p.path,"write":write,"mcp":mcp}),
            );
        }
    }
    let revision = launcher::uuid()?;
    *last = Some((revision.clone(), old));
    Ok(json!({"entries":entries,"revision":revision}))
}

// SAFETY: Swift provides a live NUL-terminated buffer and releases the
// returned string once via parley_release. Do not propagate file contents.
#[unsafe(no_mangle)]
unsafe extern "C" fn parley_policy(request: *const c_char) -> *mut c_char {
    std::panic::catch_unwind(|| {
        let bytes = unsafe { CStr::from_ptr(request) }.to_bytes();
        let data = handle(bytes).ok()?;
        Some(
            CString::new(serde_json::to_vec(&data).ok()?)
                .ok()?
                .into_raw(),
        )
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

#[test]
fn rejects_ambiguous_policy() {
    assert!(parse(br#"{"a":{"path":"/tmp"},"a":{"path":"/"}}"#).is_err());
    assert!(parse(br#"{"a":{"path":"/tmp/a:\"b"}} "#).is_ok());
    assert!(parse(br#"{"a":{"path":"/tmp","grant":true}}"#).is_err());
}
