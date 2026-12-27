//! Optional user-owned adapters and role templates. Neither MCP nor a project
//! can supply an executable or arguments. Startup uses local catalogs only.
use super::{Task, agent::pi_default};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const BUILTINS: [&str; 4] = ["agy", "claude", "codex", "pi"];
pub type Registry = BTreeMap<String, Adapter>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adapter {
    command: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    write_args: Option<Vec<String>>,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    efforts: Vec<String>,
}
impl Adapter {
    pub fn edits(&self) -> bool {
        self.write_args.is_some()
    }
    pub fn command(&self, task: &Task) -> Result<Command> {
        let args = if task.writable() {
            self.write_args
                .as_ref()
                .context("adapter does not support edits")?
        } else {
            &self.args
        };
        let mut cmd = Command::new(&self.command);
        for arg in args {
            let mut s = arg.clone();
            for (key, value) in [("{model}", &task.model), ("{effort}", &task.effort)] {
                if s.contains(key) {
                    s = s.replace(
                        key,
                        value
                            .as_deref()
                            .with_context(|| format!("adapter requires {key}"))?,
                    );
                }
            }
            cmd.arg(s);
        }
        for (key, value) in [
            ("PARLEY_MODEL", &task.model),
            ("PARLEY_EFFORT", &task.effort),
        ] {
            cmd.env(key, value.as_deref().unwrap_or(""));
        }
        Ok(cmd)
    }
}

fn home() -> Result<PathBuf> {
    let path = PathBuf::from(std::env::var_os("HOME").context("missing HOME")?);
    ensure!(path.is_absolute(), "HOME must be absolute");
    Ok(path)
}

fn dir() -> Result<PathBuf> {
    Ok(home()?.join(".config/parley"))
}

pub fn adapters() -> Result<Registry> {
    let file = dir()?.join("adapters.json");
    if !file.try_exists()? {
        return Ok(Registry::new());
    }
    let map: Registry =
        serde_json::from_reader(File::open(&file)?).context("invalid adapters.json")?;
    for (name, adapter) in &map {
        super::validate_name(name)?;
        ensure!(
            !BUILTINS.contains(&name.as_str())
                && name != "antigravity"
                && adapter.command.is_absolute(),
            "expected a unique adapter and absolute executable path for {name}"
        );
    }
    Ok(map)
}

fn executable(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.is_file()
        && std::ffi::CString::new(path.as_os_str().as_bytes())
            .is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::X_OK) } == 0)
}

pub fn installed(name: &str, reg: &Registry) -> bool {
    if let Some(adapter) = reg.get(name) {
        return executable(&adapter.command);
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|p| executable(&p.join(name)))
}

fn pi_dir() -> Result<PathBuf> {
    Ok(match std::env::var_os("PI_CODING_AGENT_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => home()?.join(".pi/agent"),
    })
}

/// Loopback addresses for `localhost` or a literal IP. Never uses DNS.
fn loopback(host: &str) -> Option<Vec<SocketAddr>> {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.ends_with(']') => (name, port.parse().ok()?),
        _ => (host, 80),
    };
    let ips = if name.eq_ignore_ascii_case("localhost") {
        vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]
    } else if let Some(v6) = name.strip_prefix('[') {
        vec![IpAddr::V6(v6.strip_suffix(']')?.parse().ok()?)]
    } else {
        vec![IpAddr::V4(name.parse().ok()?)]
    };
    ips.iter()
        .all(IpAddr::is_loopback)
        .then(|| ips.into_iter().map(|ip| (ip, port).into()).collect())
}

/// Ask the LM Studio server configured in Pi which models it offers.
/// An empty list means that it is off or has nothing to serve.
/// None means unknown: no plain loopback HTTP address or an unclear response.
/// Never contacts another host and never loads a model.
fn lmstudio_models() -> Option<Vec<String>> {
    use std::io::{ErrorKind, Read, Write};
    let doc = cache(pi_dir().ok()?.join("models.json"));
    let url = doc["providers"]["lmstudio"]["baseUrl"].as_str()?;
    let url = url.strip_prefix("http://")?.trim_end_matches('/');
    let (host, path) = url.split_at(url.find('/').unwrap_or(url.len()));
    let deadline = Instant::now() + Duration::from_secs(1);
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    };
    let mut stream = None;
    let mut refused = true;
    for addr in loopback(host)? {
        match TcpStream::connect_timeout(&addr, left()?) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => refused &= e.kind() == ErrorKind::ConnectionRefused,
        }
    }
    let Some(mut stream) = stream else {
        return refused.then(Vec::new);
    };
    // HTTP/1.0 avoids chunked responses.
    let request =
        format!("GET {path}/models HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.set_write_timeout(Some(left()?)).ok()?;
    stream.write_all(request.as_bytes()).ok()?;
    let mut reply = Vec::new();
    let mut buf = [0; 8192];
    loop {
        // A slow server must not extend the total deadline byte by byte.
        stream.set_read_timeout(Some(left()?)).ok()?;
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => reply.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => (),
            Err(_) => return None,
        }
        if reply.len() > 1024 * 1024 {
            return None;
        }
    }
    let (_, body) = std::str::from_utf8(&reply).ok()?.split_once("\r\n\r\n")?;
    let body: Value = serde_json::from_str(body).ok()?;
    Some(
        body["data"]
            .as_array()?
            .iter()
            .filter_map(|m| m["id"].as_str().map(str::to_owned))
            .collect(),
    )
}

/// The server also lists speech and embedding models, so look for a known one.
fn offers(served: &[String], id: &str) -> bool {
    served.iter().any(|m| {
        m.strip_prefix(id)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
    })
}

fn pi_models() -> Result<Vec<String>> {
    let doc = cache(pi_dir()?.join("models.json"));
    let mut ids = doc["providers"]["lmstudio"]["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    if let Some(id) = pi_default()
        && !ids.contains(&id)
    {
        ids.push(id);
    }
    Ok(ids)
}

/// Refuse new local agents while LM Studio is off or offers no usable model.
pub fn ensure_ready(tasks: &[Task]) -> Result<()> {
    if !tasks.iter().any(|t| t.backend == "pi") {
        return Ok(());
    }
    let Some(served) = lmstudio_models() else {
        return Ok(());
    };
    let known = pi_models()?.iter().any(|id| offers(&served, id));
    for t in tasks.iter().filter(|t| t.backend == "pi") {
        ensure!(
            known || t.model.as_deref().is_some_and(|id| offers(&served, id)),
            "backend pi unavailable: LM Studio is off or has no local model. Start it or choose another backend"
        );
    }
    Ok(())
}

pub fn backends(reg: &Registry) -> Vec<&str> {
    let mut names: Vec<_> = BUILTINS
        .into_iter()
        .chain(reg.keys().map(String::as_str))
        .filter(|n| installed(n, reg))
        .collect();
    names.sort_unstable();
    names
}

fn template(name: &str) -> Result<PathBuf> {
    super::validate_name(name)?;
    Ok(dir()?.join("teams").join(format!("{name}.json")))
}

pub fn load(name: &str) -> Result<Vec<Task>> {
    let mut tasks: Vec<Task> = serde_json::from_reader(File::open(template(name)?)?)?;
    for t in &mut tasks {
        t.task = None;
        t.include_diff = false;
    }
    Ok(tasks)
}

pub fn save(name: &str, tasks: &[&Task]) -> Result<()> {
    ensure!(!tasks.is_empty(), "no agents to save");
    let path = template(name)?;
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), tasks)?;
    tmp.persist_noclobber(path)
        .context("cannot save template (choose a new name if already saved)")?;
    Ok(())
}

pub fn templates() -> Vec<String> {
    let mut names = vec![];
    if let Ok(path) = dir()
        && let Ok(entries) = fs::read_dir(path.join("teams"))
    {
        for entry in entries.flatten() {
            if let Some(name) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
            {
                names.push(name.to_owned());
            }
        }
    }
    names.sort();
    names
}

fn cache(path: PathBuf) -> Value {
    File::open(path)
        .ok()
        .and_then(|f| serde_json::from_reader(f).ok())
        .unwrap_or_default()
}

pub fn models(reg: &Registry) -> Result<Value> {
    let home = home()?;
    let codex_dir = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));
    let models = cache(codex_dir.join("models_cache.json"));
    let codex = models["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            if m["visibility"] == "hide" {
                return None;
            }
            let id = m["slug"].as_str()?;
            let levels = m["supported_reasoning_levels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["effort"].as_str())
                .collect::<Vec<_>>();
            Some(json!({"id":id,"efforts":levels}))
        })
        .collect::<Vec<_>>();
    let local = pi_models()?;
    let served = lmstudio_models();
    let ready = served.map(|s| local.iter().any(|id| offers(&s, id)));
    let default = pi_default();
    let claude_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"));
    let mut catalogs = fs::read_dir(claude_dir.join("cache/model-catalog"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .collect::<Vec<_>>();
    catalogs.sort_by_key(|e| std::cmp::Reverse(e.metadata().and_then(|m| m.modified()).ok()));
    let claude = catalogs
        .into_iter()
        .find_map(|e| {
            let doc = cache(e.path());
            let models = doc["catalog"]["config"]["models"].as_array()?;
            let ids = models
                .iter()
                .filter_map(|m| m["id"].as_str())
                .collect::<Vec<_>>();
            (!ids.is_empty()).then(|| json!(ids))
        })
        .unwrap_or_else(|| json!([]));
    let agy = cache(dir()?.join("agy-models.json"));
    let mut out = json!({
        "pi":{"configured_model":default,"models":local,"source":"LM Studio · Pi","efforts":["off","minimal","low","medium","high","xhigh","max"]},
        "codex":{"models":codex,"source":"cache Codex"},
        "claude":{"models":claude,"source":"cache Claude Code","efforts":["low","medium","high","xhigh","max"]},
        "agy":{"models":agy.as_array().cloned().unwrap_or_default(),"source":"agy models","efforts":["none","low","medium","high","xhigh","max"]}
    });
    for backend in BUILTINS {
        out[backend]["installed"] = json!(installed(backend, reg));
        out[backend]["coordinator"] = json!(super::launcher::HOSTS.contains(&backend));
        out[backend]["write"] = json!(true);
        out[backend]["web_search"] = json!(match backend {
            "pi" | "claude" => "unavailable",
            _ => "CLI-dependent, unverified",
        });
    }
    if let Some(ready) = ready {
        out["pi"]["available"] = json!(ready);
    }
    for (name, a) in reg {
        out[name] = json!({"models":a.models,"efforts":a.efforts,"installed":installed(name,reg),"coordinator":false,"write":a.edits(),"source":"adapters.json"});
    }
    Ok(out)
}

// Only an explicit refresh may start a CLI. Keep the last good cache on failure.
pub fn refresh_agy(reg: &Registry) -> Result<()> {
    use std::io::{Read, Seek};
    use std::process::Stdio;
    if !installed("agy", reg) {
        return Ok(());
    }
    let mut file = tempfile::tempfile()?;
    let mut child = Command::new("agy")
        .arg("models")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(file.try_clone()?)
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "agy models failed ({status})");
            break;
        }
        if start.elapsed() >= Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("agy models timed out");
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    file.rewind()?;
    let mut text = String::new();
    file.take(256 * 1024).read_to_string(&mut text)?;
    let mut models = Vec::new();
    for line in text.lines() {
        let Some(id) = line
            .split_whitespace()
            .map(|s| s.trim_matches(['(', ')', ',', '*', '|', '[', ']']))
            .find(|s| {
                s.contains('-')
                    && !s.starts_with('-')
                    && s.len() <= 200
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/._-:".contains(&c))
            })
        else {
            continue;
        };
        if !models.contains(&id) {
            models.push(id);
        }
    }
    ensure!(!models.is_empty(), "no model IDs in agy models output");
    let base = dir()?;
    fs::create_dir_all(&base)?;
    let tmp = tempfile::NamedTempFile::new_in(&base)?;
    serde_json::to_writer(tmp.as_file(), &models)?;
    tmp.persist(base.join("agy-models.json"))?;
    Ok(())
}

// Use the same AGY choice for individual agents and complete rosters.
// Do not change the model of an existing native conversation on restore.
pub fn select_agy(task: &mut Task) -> Result<()> {
    if matches!(task.backend.as_str(), "agy" | "antigravity")
        && task.model.is_none()
        && !matches!(task.effort.as_deref(), Some("none" | "max"))
    {
        let models = cache(dir()?.join("agy-models.json"));
        let ids = models
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        task.model = Some(agy_choice(&ids, task.effort.as_deref()).to_owned());
    }
    Ok(())
}

fn agy_choice<'a>(ids: &[&'a str], effort: Option<&str>) -> &'a str {
    let level = effort.unwrap_or("high");
    let neon = format!("gemini-4-neon-{level}");
    ids.iter()
        .copied()
        .find(|id| *id == neon)
        .or_else(|| ids.first().copied())
        .unwrap_or("neon")
}

// For a complete roster, pin the model before starting any sessions.
// Catalog order comes from the user's CLI, not a quality ranking.
pub fn resolve(task: &mut Task, catalog: &Value) -> Result<()> {
    let backend = match task.backend.as_str() {
        "antigravity" => "agy",
        name => name,
    };
    let entry = &catalog[backend];
    let models = entry["models"].as_array().context("unknown backend")?;
    let ids = models
        .iter()
        .filter_map(|m| m.as_str().or(m["id"].as_str()))
        .collect::<Vec<_>>();
    if task.model.is_none() {
        let id = match backend {
            "claude" => ids
                .iter()
                .copied()
                .find(|id| id.starts_with("claude-opus-")),
            "pi" => entry["configured_model"].as_str(),
            "agy" => Some(agy_choice(&ids, task.effort.as_deref())),
            _ => None,
        }
        .or_else(|| ids.first().copied());
        task.model = id.map(str::to_owned);
    }
    // Catalogs may be stale. Let the CLI resolve uncached IDs and native defaults.
    let Some(model) = task.model.as_deref() else {
        return Ok(());
    };
    if !ids.contains(&model) || (backend == "agy" && super::agent::agy_effort(model).is_some()) {
        return Ok(());
    }
    let supported = models
        .iter()
        .find(|v| v["id"] == model)
        .and_then(|v| v["efforts"].as_array())
        .filter(|v| !v.is_empty())
        .or_else(|| entry["efforts"].as_array());
    if task.effort.is_none()
        && let Some(levels) = supported
    {
        task.effort = levels
            .iter()
            .find(|v| *v == "high")
            .or_else(|| levels.first())
            .and_then(Value::as_str)
            .map(str::to_owned);
    }
    Ok(())
}

#[test]
fn only_literal_loopback_hosts_are_probed() {
    let first = |host: &str| loopback(host).map(|v| v[0].to_string());
    assert_eq!(first("127.0.0.1:1234").unwrap(), "127.0.0.1:1234");
    assert_eq!(first("127.0.0.1").unwrap(), "127.0.0.1:80");
    assert_eq!(first("[::1]:1234").unwrap(), "[::1]:1234");
    assert_eq!(first("[::1]").unwrap(), "[::1]:80");
    assert_eq!(loopback("localhost:1234").unwrap().len(), 2);
    for host in [
        "",
        "::1",
        "192.168.1.5:1234",
        "[2001:db8::1]:80",
        "studio.local:1234",
        "localhost.example.com",
        "user@127.0.0.1:1234",
        "localhost:port",
    ] {
        assert!(loopback(host).is_none(), "{host}");
    }
}
