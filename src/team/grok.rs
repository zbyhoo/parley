//! Shared by the Grok worker, plan reader and interactive manager.
pub(in crate::team) mod catalog;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

pub(in crate::team) const BACKEND: &str = "grok";
pub(in crate::team) const LABEL: &str = "Grok Build · MCP";
pub(in crate::team) const FIXED: &str = "grok-4.7";
pub(in crate::team) const DENY: &str = "MCPTool(parley_team__*)";

pub(in crate::team) fn uuid() -> Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    bytes[6] = (bytes[6] & 15) | 64;
    bytes[8] = (bytes[8] & 63) | 128;
    let s = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &s[..8],
        &s[8..12],
        &s[12..16],
        &s[16..20],
        &s[20..]
    ))
}

pub(in crate::team) fn valid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

const BAD_BRIDGE: &str = "Nieprawidłowe środowisko profilu Groka.";

// The original home or auth file might not exist yet. Resolve links in its
// existing prefix without creating anything in the user's profile.
fn resolved(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_absolute()
            && !path.to_string_lossy().contains("${")
            && !path
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        BAD_BRIDGE
    );
    for base in path.ancestors() {
        match base.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => return Ok(base.canonicalize()?.join(path.strip_prefix(base)?)),
        }
    }
    anyhow::bail!(BAD_BRIDGE)
}

pub(in crate::team) fn original(cmd: &mut Command) -> Result<()> {
    restore(cmd, std::env::vars_os())
}

fn restore(cmd: &mut Command, vars: impl Iterator<Item = (OsString, OsString)>) -> Result<()> {
    let internal = |key: &OsStr| key.as_encoded_bytes().starts_with(b"PARLEY_GROK_");
    let env: BTreeMap<_, _> = vars.filter(|(k, _)| internal(k) || k == "HOME").collect();
    let explicit: Vec<_> = cmd
        .get_envs()
        .filter(|(k, _)| internal(k))
        .map(|(k, _)| k.to_owned())
        .collect();
    for key in env.keys().filter(|k| internal(k)).chain(&explicit) {
        cmd.env_remove(key);
    }
    if Path::new(cmd.get_program()).file_name() == Some(OsStr::new(BACKEND)) {
        cmd.env("GROK_DISABLE_AUTOUPDATER", "1");
    }
    let fields = [
        ("GROK_HOME", "PARLEY_GROK_SOURCE", "PARLEY_GROK_HOME_SET"),
        (
            "GROK_AUTH_PATH",
            "PARLEY_GROK_AUTH_PATH",
            "PARLEY_GROK_AUTH_SET",
        ),
    ];
    let present = |key: &str| env.contains_key(OsStr::new(key));
    if !present("PARLEY_GROK_MANAGER")
        && !present("PARLEY_GROK_NATIVE")
        && !fields
            .iter()
            .any(|&(_, path, flag)| present(path) || present(flag))
    {
        return Ok(());
    }
    let get = |key: &str| env.get(OsStr::new(key)).context(BAD_BRIDGE);
    let profiles = resolved(&Path::new(get("HOME")?).join(".local/state/parley/grok"))?;
    for (key, path, flag) in fields {
        let value = get(path)?;
        let target = resolved(Path::new(value))?;
        ensure!(
            !target.starts_with(&profiles) && !profiles.starts_with(&target),
            BAD_BRIDGE
        );
        match get(flag)?.as_encoded_bytes() {
            b"0" => cmd.env_remove(key),
            b"1" => cmd.env(key, value),
            _ => anyhow::bail!(BAD_BRIDGE),
        };
    }
    Ok(())
}

fn release(s: &str) -> bool {
    let mut parts = s.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u32>().is_ok())
    }) && parts.next().is_none()
}

// grok 2.0.31 (6601fc1d2a9d, public 1.0.122) [unified]
fn banner(bytes: &[u8]) -> Option<&str> {
    let line = std::str::from_utf8(bytes)
        .ok()?
        .trim_end_matches(['\r', '\n']);
    let body = line.strip_prefix("grok ")?.strip_suffix(" [unified]")?;
    let version = if let Some((version, build)) = body.split_once(" (") {
        let (hash, public) = build.strip_suffix(')')?.split_once(", public ")?;
        if hash.is_empty() || !hash.bytes().all(|b| b.is_ascii_hexdigit()) || !release(public) {
            return None;
        }
        version
    } else {
        body
    };
    (version.starts_with("2.") && release(version)).then_some(version)
}

/// The installed program, the same for every project.
fn program(exe: &Path) -> Result<u64> {
    let meta = exe.metadata()?;
    let mut hash = DefaultHasher::new();
    (
        exe.canonicalize()?,
        meta.dev(),
        meta.ino(),
        meta.size(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
        .hash(&mut hash);
    Ok(hash.finish())
}

/// The program as started here. A wrapper may choose its version by folder.
fn identity(exe: &Path) -> Result<u64> {
    let mut hash = DefaultHasher::new();
    (exe, std::env::current_dir()?, program(exe)?).hash(&mut hash);
    Ok(hash.finish())
}

pub(in crate::team) fn version() -> Result<()> {
    verified(Duration::from_secs(3)).map(drop)
}

pub(in crate::team) fn version_with(
    run: impl FnOnce(&mut Command) -> Result<Vec<u8>>,
) -> Result<()> {
    verified_with(run).map(drop)
}

// Keep a negative observation for display only. Each new probe may retry.
static UNSUPPORTED: Mutex<Option<u64>> = Mutex::new(None);

fn executable() -> Result<PathBuf> {
    super::find_argv0(
        Some(OsStr::new(BACKEND)),
        std::env::var_os("PATH").as_deref(),
        Some(&std::env::current_dir()?),
    )
    .context("Nie znaleziono programu grok.")
}

fn verified(timeout: Duration) -> Result<String> {
    verified_with(|cmd| super::quota::read_catalog(cmd, timeout.min(Duration::from_secs(3))))
}

fn verified_with(run: impl FnOnce(&mut Command) -> Result<Vec<u8>>) -> Result<String> {
    static VERIFIED: Mutex<Option<(u64, String)>> = Mutex::new(None);
    let exe = executable()?;
    let mut cmd = Command::new(&exe);
    original(&mut cmd)?;
    let key = identity(&exe)?;
    if let Some((id, version)) = &*VERIFIED.lock().unwrap()
        && *id == key
    {
        return Ok(version.clone());
    }
    let installed = program(&exe)?;
    let bytes = run(cmd.arg("--version")).context("Nie udało się sprawdzić wersji Groka.")?;
    let version = banner(&bytes);
    *UNSUPPORTED.lock().unwrap() = version.is_none().then_some(installed);
    let version = version.context("Parley wymaga Grok Build 2.x [unified].")?;
    ensure!(
        identity(&exe)? == key,
        "Parley wymaga Grok Build 2.x [unified]."
    );
    *VERIFIED.lock().unwrap() = Some((key, version.into()));
    Ok(version.into())
}

pub(in crate::team) fn parley_tool(name: &str, input: &Value) -> bool {
    let qualified = |name: &str| {
        name.strip_prefix("parley_team__")
            .or_else(|| name.strip_prefix("mcp__parley_team__"))
            .is_some_and(|suffix| !suffix.is_empty() && !suffix.contains(char::is_whitespace))
    };
    qualified(name)
        || (name == "use_tool"
            && ["tool_name", "toolName"]
                .iter()
                .any(|key| input[*key].as_str().is_some_and(qualified)))
}

#[cfg(test)]
mod grok_contract {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_uuid() {
        let id = uuid().unwrap();
        assert!(valid(&id));
        assert_eq!(id.as_bytes()[14], b'4');
        assert!(b"89ab".contains(&id.as_bytes()[19]));
        assert!(valid("ABCDEF12-3456-789A-BCDE-F0123456789A"));
        assert!(!valid("abcdef123456"));
        assert!(!valid(&id.replace('-', "0")));
        assert!(!valid(&format!("{}g", &id[..35])));
        assert!(!valid(&format!("{}ą", &id[..34])));
    }

    #[test]
    fn unified_banner() {
        assert_eq!(
            banner(b"grok 2.0.31 (6601fc1d2a9d, public 1.0.122) [unified]\n"),
            Some("2.0.31")
        );
        assert_eq!(banner(b"grok 2.10.0 [unified]\r\n"), Some("2.10.0"));
        for line in [
            "other 2.0.31 [unified]",
            "grok 1.0.122 [unified]",
            "grok 3.0.0 [unified]",
            "grok 2.0.31",
            "grok 2.0 [unified]",
            "grok 2.0.x [unified]",
            "grok 2.0.31 (broken) [unified]",
            "grok 2.0.31 [unified]\nextra",
        ] {
            assert!(banner(line.as_bytes()).is_none());
        }
    }

    fn bridge(home: &Path) -> BTreeMap<OsString, OsString> {
        BTreeMap::from([
            ("HOME".into(), home.into()),
            ("PARLEY_GROK_MANAGER".into(), "1".into()),
            ("PARLEY_GROK_SOURCE".into(), home.join("source $1").into()),
            (
                "PARLEY_GROK_AUTH_PATH".into(),
                home.join("auth.json").into(),
            ),
            ("PARLEY_GROK_HOME_SET".into(), "1".into()),
            ("PARLEY_GROK_AUTH_SET".into(), "0".into()),
        ])
    }

    #[test]
    fn restore_only_original_overrides() {
        let home = tempfile::tempdir().unwrap();
        let mut vars = bridge(home.path());
        for explicit in [true, false] {
            let mut cmd = Command::new("grok");
            cmd.env("PARLEY_GROK_EXTRA", "mock");
            restore(&mut cmd, vars.clone().into_iter()).unwrap();
            let env: BTreeMap<_, _> = cmd.get_envs().collect();
            assert!(!env.contains_key(OsStr::new("HOME")));
            assert_eq!(
                env[OsStr::new("GROK_DISABLE_AUTOUPDATER")],
                Some(OsStr::new("1"))
            );
            assert_eq!(
                env[OsStr::new("GROK_HOME")],
                explicit.then_some(home.path().join("source $1").as_os_str())
            );
            assert_eq!(
                env[OsStr::new("GROK_AUTH_PATH")],
                (!explicit).then_some(home.path().join("auth.json").as_os_str())
            );
            assert!(env.iter().all(|(k, v)| !k.as_encoded_bytes().starts_with(b"PARLEY_GROK_") || v.is_none()));
            vars.insert("PARLEY_GROK_HOME_SET".into(), "0".into());
            vars.insert("PARLEY_GROK_AUTH_SET".into(), "1".into());
        }
        let mut cmd = Command::new("other");
        restore(&mut cmd, std::iter::empty()).unwrap();
        assert_eq!(cmd.get_envs().count(), 0);
    }

    #[test]
    fn invalid_bridge() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let rejected = |vars: BTreeMap<_, _>| {
            assert!(restore(&mut Command::new("other"), vars.into_iter()).is_err());
        };
        let profiles = home.join(".local/state/parley/grok");
        std::fs::create_dir_all(&profiles).unwrap();
        std::os::unix::fs::symlink(&profiles, home.join("link")).unwrap();
        for (key, value) in [
            ("PARLEY_GROK_HOME_SET", OsString::from("true")),
            ("PARLEY_GROK_AUTH_SET", "2".into()),
            ("PARLEY_GROK_SOURCE", "relative".into()),
            ("PARLEY_GROK_AUTH_PATH", home.join("${UNRESOLVED}").into()),
            ("PARLEY_GROK_SOURCE", profiles.join("window").into()),
            ("PARLEY_GROK_AUTH_PATH", home.join("link/auth.json").into()),
        ] {
            let mut vars = bridge(home);
            vars.insert(key.into(), value);
            rejected(vars);
        }
        let mut vars = bridge(home);
        vars.remove(OsStr::new("PARLEY_GROK_AUTH_PATH"));
        rejected(vars);
    }

    #[test]
    fn direct_or_one_wrapper() {
        for name in ["parley_team__list", "mcp__parley_team__spawn"] {
            assert!(parley_tool(name, &Value::Null));
            assert!(parley_tool("use_tool", &json!({"toolName":name})));
            assert!(parley_tool("use_tool", &json!({"tool_name":name})));
            assert!(!parley_tool("search_tool", &json!({"tool_name":name})));
            assert!(!parley_tool(
                "use_tool",
                &json!({"tool_name":"use_tool","tool_input":{"toolName":name}})
            ));
            assert!(!parley_tool(
                "use_tool",
                &json!({"result":{"tool_name":name}})
            ));
        }
        for name in [
            "parley_team__",
            "mcp__parley_team__",
            "other__parley_team__list",
            "parley_team__list now",
        ] {
            assert!(!parley_tool(name, &Value::Null));
        }
    }
}
