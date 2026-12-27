//! Optional user-owned adapters and role templates. Neither MCP nor a project
//! can supply an executable or arguments. Selection uses local catalogs only.
use super::{Task, agent::pi_default};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const PI_LEVELS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];
pub const AGY_LEVELS: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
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

fn lmstudio_url() -> Option<String> {
    let doc = cache(pi_dir().ok()?.join("models.json"));
    Some(doc["providers"]["lmstudio"]["baseUrl"].as_str()?.to_owned())
}

fn local_url(value: &Value) -> bool {
    value.as_str().is_some_and(|url| {
        url.strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"))
            .and_then(|url| loopback(url.split('/').next()?))
            .is_some()
    })
}

/// Pi models may override the provider URL. Never probe a server for prompt hints.
pub fn local_lmstudio(model: &str) -> bool {
    let Ok(dir) = pi_dir() else { return false };
    let doc = cache(dir.join("models.json"));
    let provider = &doc["providers"]["lmstudio"];
    if !local_url(&provider["baseUrl"]) {
        return false;
    }
    if let Some(overrides) = provider.get("modelOverrides")
        && (!overrides.is_object()
            || overrides[model]
                .get("baseUrl")
                .is_some_and(|url| !local_url(url)))
    {
        return false;
    }
    let Some(models) = provider["models"].as_array() else {
        return false;
    };
    // A pattern or duplicate ID does not identify a unique destination.
    let mut matching = models.iter().filter(|m| m["id"] == model);
    let Some(selected) = matching.next() else {
        return false;
    };
    matching.next().is_none() && selected.get("baseUrl").is_none_or(local_url)
}

/// Ask the LM Studio server configured in Pi which models it offers.
/// An empty list means that it is off or has nothing to serve.
/// None means unknown: no plain loopback HTTP address or an unclear response.
/// Never contacts another host and never loads a model.
fn lmstudio_models() -> Option<Vec<String>> {
    use std::io::{ErrorKind, Read, Write};
    let url = lmstudio_url()?;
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

fn model_id(m: &Value) -> Option<&str> {
    m.as_str().or(m["id"].as_str())
}

fn pi_models() -> Result<(Vec<Value>, Vec<String>)> {
    let doc = cache(pi_dir()?.join("models.json"));
    let mut ids = vec![];
    let mut fixed = vec![];
    for model in doc["providers"]["lmstudio"]["models"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(id) = model["id"].as_str() {
            if model["reasoning"] == true {
                // Pi enables extended levels only when mapped. Null disables a level.
                let map = &model["thinkingLevelMap"];
                let mut levels = PI_LEVELS
                    .iter()
                    .copied()
                    .filter(|level| {
                        map.get(*level)
                            .map_or(!matches!(*level, "xhigh" | "max"), |v| !v.is_null())
                    })
                    .collect::<Vec<_>>();
                if let Some(extra) = map.as_object() {
                    levels.extend(extra.iter().filter_map(|(k, v)| {
                        (!PI_LEVELS.contains(&k.as_str()) && !v.is_null()).then_some(k.as_str())
                    }));
                }
                if levels.iter().all(|l| *l == "off") {
                    fixed.push(id.to_owned());
                }
                ids.push(json!({"id":id,"efforts":levels}));
            } else {
                ids.push(json!(id));
                if model["reasoning"] == false {
                    fixed.push(id.to_owned());
                }
            }
        }
    }
    if let Some(id) = pi_default()
        && !ids.iter().filter_map(model_id).any(|s| s == id)
    {
        ids.push(json!(id));
    }
    Ok((ids, fixed))
}

/// Refuse new local agents while LM Studio is off or offers no usable model.
pub fn ensure_ready(tasks: &[Task]) -> Result<()> {
    if !tasks.iter().any(|t| t.backend == "pi") {
        return Ok(());
    }
    let Some(served) = lmstudio_models() else {
        return Ok(());
    };
    let (local, _) = pi_models()?;
    let known = local
        .iter()
        .filter_map(model_id)
        .any(|id| offers(&served, id));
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

pub fn save(name: &str, tasks: &[Task]) -> Result<()> {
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

fn age(path: &std::path::Path) -> Option<u64> {
    Some(
        path.metadata()
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .unwrap_or_default()
            .as_secs(),
    )
}

const AGY_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
const AGY_REFRESH_TIMEOUT: Duration = Duration::from_secs(30);

pub fn models(reg: &Registry, refresh: bool) -> Result<Value> {
    if refresh {
        let path = dir()?.join("agy-models.json");
        if age(&path).is_none_or(|s| s >= 86400) || cache(path).as_array().is_none_or(Vec::is_empty)
        {
            let _ = refresh_agy_with_timeout(reg, AGY_LOOKUP_TIMEOUT);
        }
    }
    let mut out = catalog(reg)?;
    if let Some(served) = lmstudio_models() {
        let local = out["pi"]["models"].as_array().unwrap();
        out["pi"]["available"] = json!(
            local
                .iter()
                .filter_map(model_id)
                .any(|id| offers(&served, id))
        );
    }
    Ok(out)
}

// Selecting a profile must not probe LM Studio. Readiness is checked separately.
pub fn catalog(reg: &Registry) -> Result<Value> {
    let home = home()?;
    let codex_dir = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));
    let codex_file = codex_dir.join("models_cache.json");
    let models = cache(codex_file.clone());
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
                .filter_map(|l| l.as_str().or(l["effort"].as_str()))
                .collect::<Vec<_>>();
            let mut model = json!({"id":id,"efforts":levels});
            if m["supported_reasoning_levels"]
                .as_array()
                .is_some_and(Vec::is_empty)
            {
                model["effort_supported"] = json!(false);
            }
            Some(model)
        })
        .collect::<Vec<_>>();
    let (local, fixed) = pi_models()?;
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
    let (claude, claude_age) = catalogs
        .into_iter()
        .find_map(|e| {
            let doc = cache(e.path());
            let models = doc["catalog"]["config"]["models"].as_array()?;
            let entries = models
                .iter()
                .filter_map(|m| {
                    let id = m["id"].as_str()?;
                    let thinking = &m["thinking"];
                    let levels = m["runtime"]["effort_levels"].as_array();
                    if thinking["type"] == "none" || levels.is_some_and(Vec::is_empty) {
                        return Some(json!({"id":id,"efforts":[],"effort_supported":false}));
                    }
                    let efforts = levels
                        .or_else(|| thinking["effort_options"].as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|level| level.as_str().or(level["id"].as_str()))
                        .collect::<Vec<_>>();
                    Some(if efforts.is_empty() {
                        json!(id)
                    } else {
                        json!({"id":id,"efforts":efforts})
                    })
                })
                .collect::<Vec<_>>();
            (!entries.is_empty()).then(|| (entries, age(&e.path())))
        })
        .unwrap_or_default();
    let agy_file = dir()?.join("agy-models.json");
    let agy = cache(agy_file.clone());
    let mut out = json!({
        "pi":{"configured_model":default,"models":local,"source":"LM Studio · Pi","efforts":PI_LEVELS},
        "codex":{"models":codex,"source":"cache Codex","age_seconds":age(&codex_file)},
        "claude":{"models":claude,"source":"cache Claude Code","age_seconds":claude_age,"efforts":["low","medium","high","xhigh","max"]},
        "agy":{"models":agy.as_array().cloned().unwrap_or_default(),"source":"agy models","age_seconds":age(&agy_file),"efforts":AGY_LEVELS}
    });
    if !fixed.is_empty() {
        out["pi"]["without_effort"] = json!(fixed);
    }
    for backend in BUILTINS {
        out[backend]["installed"] = json!(installed(backend, reg));
        out[backend]["coordinator"] = json!(super::launcher::HOSTS.contains(&backend));
        out[backend]["write"] = json!(true);
        // Task::command determines agent tools. No live connectivity check.
        let (shell, network, search) = match backend {
            "claude" | "pi" => ("unavailable", "no network tools", "unavailable"),
            "agy" => (
                "unavailable",
                "URL tools denied",
                "CLI-dependent, unverified",
            ),
            "codex" => (
                "sandboxed, CLI-dependent",
                "sandbox-dependent, unverified",
                "CLI-dependent, unverified",
            ),
            _ => unreachable!(),
        };
        out[backend]["shell"] = json!(shell);
        out[backend]["network"] = json!(network);
        out[backend]["web_search"] = json!(search);
    }
    for (name, a) in reg {
        out[name] = json!({"models":a.models,"efforts":a.efforts,"installed":installed(name,reg),"coordinator":false,"write":a.edits(),"shell":"adapter-dependent","network":"adapter-dependent","web_search":"adapter-dependent","source":"adapters.json"});
        if a.efforts.is_empty()
            && !a
                .args
                .iter()
                .chain(a.write_args.iter().flatten())
                .any(|arg| arg.contains("{effort}"))
        {
            out[name]["effort_optional"] = json!(true);
        }
    }
    Ok(out)
}

// Explicit refresh and coordinator startup can wait for a cold CLI.
pub fn refresh_agy(reg: &Registry) -> Result<()> {
    refresh_agy_with_timeout(reg, AGY_REFRESH_TIMEOUT)
}

fn refresh_agy_with_timeout(reg: &Registry, timeout: Duration) -> Result<()> {
    if !installed("agy", reg) {
        return Ok(());
    }
    update_agy_catalog(Command::new("agy"), &dir()?, timeout)
}

fn update_agy_catalog(mut cmd: Command, base: &Path, timeout: Duration) -> Result<()> {
    let bytes = super::quota::read_catalog(cmd.arg("models").env("NO_COLOR", "1"), timeout)?;
    let text = std::str::from_utf8(&bytes)?;
    let models = agy_model_rows(text)?;
    fs::create_dir_all(base)?;
    let tmp = tempfile::NamedTempFile::new_in(base)?;
    serde_json::to_writer(tmp.as_file(), &models)?;
    tmp.persist(base.join("agy-models.json"))?;
    Ok(())
}

// Headless AGY uses TSV or space-padded columns. A diagnostic can contain
// plausible IDs, so require a complete table and never search inside prose.
fn agy_model_rows(text: &str) -> Result<Vec<&str>> {
    let mut models = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for row in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let (id, rest) = row.split_at(row.find(char::is_whitespace).unwrap_or(row.len()));
        ensure!(
            (rest.is_empty() || rest.starts_with('\t') || rest.starts_with("  "))
                && id.len() <= 200
                && id.starts_with(|c: char| c.is_ascii_alphanumeric())
                && id.ends_with(|c: char| c.is_ascii_alphanumeric())
                && id.bytes().any(|c| c.is_ascii_alphabetic())
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"/._-:".contains(&c))
                && id
                    .bytes()
                    .any(|c| c.is_ascii_digit() || b"/._-:".contains(&c))
                && !matches!(
                    id.to_ascii_lowercase().as_str(),
                    "sign-in" | "log-in" | "login-required" | "sign-in-required"
                ),
            "unexpected agy models output"
        );
        if seen.insert(id) {
            models.push(id);
        }
    }
    ensure!(!models.is_empty(), "no model IDs in agy models output");
    Ok(models)
}

pub fn agy_variant(base: &str, level: &str) -> bool {
    let Ok(path) = dir() else { return false };
    let cache = cache(path.join("agy-models.json"));
    let variants = cache
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let (stem, suffix) = m.as_str()?.rsplit_once('-')?;
            (stem == base && AGY_LEVELS.contains(&suffix)).then_some(suffix)
        })
        .collect::<Vec<_>>();
    variants.contains(&level) && variants.iter().any(|v| *v != level)
}

pub fn fixed_models(entry: &Value) -> impl Iterator<Item = &str> {
    entry["without_effort"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(
            entry["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| m["effort_supported"] == false)
                .filter_map(|m| m["id"].as_str()),
        )
}

fn choices(backend: &str, entry: &Value) -> String {
    let mut choices = Vec::new();
    for model in entry["models"].as_array().into_iter().flatten() {
        let Some(id) = model.as_str().or(model["id"].as_str()) else {
            continue;
        };
        let levels =
            if entry["effort_optional"] == true || fixed_models(entry).any(|fixed| fixed == id) {
                "brak".to_owned()
            } else if backend == "agy"
                && let Some(level) = super::agent::agy_effort(id)
            {
                level.to_owned()
            } else {
                let levels = model["efforts"]
                    .as_array()
                    .or_else(|| entry["efforts"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                if levels.is_empty() {
                    "nieustalony".into()
                } else {
                    levels
                }
            };
        choices.push(format!("{id} ({levels})"));
    }
    if choices.is_empty() {
        "no cached models".into()
    } else {
        choices.join(", ")
    }
}

fn fixed_effort(task: &Task, entry: &Value) -> bool {
    fixed_models(entry).any(|id| Some(id) == task.model.as_deref())
        || (entry["effort_optional"] == true && task.effort.is_none())
}

// Validate the caller's choice before any CLI-specific default can fill it in.
pub fn require_choice(task: &mut Task, catalog: &Value) -> Result<()> {
    task.normalize_backend();
    task.explicit_model = task.model.is_some();
    let entry = &catalog[&task.backend];
    let model = task.model.as_deref().unwrap_or("").trim();
    let fixed = fixed_effort(task, entry);
    task.effort_supported = fixed.then_some(false);
    let issue = match (
        model.is_empty(),
        task.effort.as_deref().is_none_or(|v| v.trim().is_empty()),
        fixed,
    ) {
        (true, true, _) => "missing model and effort",
        (true, _, _) => "missing model",
        (_, true, false) => "missing effort",
        (_, false, true) => "omit effort (brak)",
        _ => return Ok(()),
    };
    anyhow::bail!(
        "{} ({}) on {}: {issue}. Call models. Available models (effort): {}",
        task.name,
        task.role.as_deref().unwrap_or(&task.name),
        task.backend,
        choices(&task.backend, entry)
    )
}

pub fn discard_unsupported_effort(task: &mut Task, catalog: &Value) {
    let fixed = fixed_effort(task, &catalog[&task.backend]);
    task.effort_supported = fixed.then_some(false);
    if fixed {
        task.effort = None;
    }
}

// A legacy shorthand is usable only if the catalog identifies exactly one ID.
// Never pick a default or change an explicit ID supplied to a current tool.
pub fn restore(task: &mut Task, catalog: &Value, resuming: bool) {
    task.normalize_backend();
    let entry = &catalog[&task.backend];
    let ids = entry["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(model_id)
        .collect::<Vec<_>>();
    // Native threads already have a selected model. Older snapshots predate
    // explicit_model, so even an uncached ID must be passed through verbatim.
    let agy = task.backend == "agy";
    if !resuming
        && let Some(model) = task.model.as_deref()
        && !task.explicit_model
        && !ids.contains(&model)
        && (task.backend == "claude" || (agy && model.bytes().all(|b| b.is_ascii_alphanumeric())))
    {
        let alias = model.replace('.', "-");
        let suffix = format!("-{alias}");
        let mut candidates = ids
            .iter()
            .copied()
            .filter_map(|id| {
                if agy {
                    // Only an actual effort variant is evidence of a shorthand.
                    // A version component or a missing catalog is not evidence.
                    let level = super::agent::agy_effort(id)?;
                    let (stem, _) = id.rsplit_once('-')?;
                    (stem == alias || stem.ends_with(&suffix)).then_some((id, Some(level)))
                } else {
                    (id == alias || id.ends_with(&suffix)).then_some((id, None))
                }
            })
            .peekable();
        if candidates.peek().is_some()
            || (!agy && model.contains('.') && model.split('-').count() == 2)
        {
            let mut matching = candidates.filter(|(_, level)| {
                level.is_none() || task.effort.is_none() || task.effort.as_deref() == *level
            });
            task.model = matching
                .next()
                .filter(|_| matching.next().is_none())
                .map(|(id, _)| id.to_owned());
        }
    }
    task.explicit_model = task.model.is_some();
    if task.effort.is_some() {
        task.restore_agy_effort();
    }
    if !resuming {
        discard_unsupported_effort(task, catalog);
    }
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

#[cfg(test)]
mod agy_tests {
    use super::*;

    fn fake(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.env_clear().args(["-ec", script, "agy"]);
        cmd
    }

    #[test]
    fn cold_start_can_outlast_the_interactive_lookup_budget() {
        let slow = || fake(r#"test "$1" = models; /bin/sleep 2.4; echo fixture-2"#);
        let lookup = tempfile::tempdir().unwrap();
        let refresh = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let result = update_agy_catalog(slow(), lookup.path(), AGY_LOOKUP_TIMEOUT);
                assert!(result.unwrap_err().to_string().contains("timed out"));
                assert!(!lookup.path().join("agy-models.json").exists());
            });
            update_agy_catalog(slow(), refresh.path(), AGY_REFRESH_TIMEOUT).unwrap();
        });
        assert_eq!(
            cache(refresh.path().join("agy-models.json")),
            json!(["fixture-2"])
        );
    }

    #[test]
    fn only_a_complete_catalog_replaces_good_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agy-models.json");
        let update = |script| update_agy_catalog(fake(script), dir.path(), AGY_LOOKUP_TIMEOUT);
        update(r#"printf 'test-1\tName with-hyphen\ntest-2    Another name\ntest-1\n'"#).unwrap();
        let good = fs::read(&path).unwrap();
        assert_eq!(cache(path.clone()), json!(["test-1", "test-2"]));
        for script in [
            "echo 'Please sign-in to see available models'",
            "echo 'sign-in required'",
            "echo 'sign-in'",
            "echo 'Error:  access-denied'",
            "echo '403  Forbidden'",
            "echo 'test-3'; echo 'Run agy sign-in first'",
            "echo 'test-3'; printf '%270000s' ' '",
            "echo 'test-3'; exit 1",
        ] {
            assert!(update(script).is_err(), "{script}");
            assert_eq!(fs::read(&path).unwrap(), good);
        }
    }

    fn legacy(model: &str, effort: Option<&str>, ids: &[&str], resuming: bool) -> Task {
        // Old snapshots have no explicit_model field.
        let mut task: Task = serde_json::from_value(json!({
            "name": "legacy", "backend": "agy", "model": model, "effort": effort,
        }))
        .unwrap();
        restore(&mut task, &json!({"agy": {"models": ids}}), resuming);
        task
    }

    #[test]
    fn native_thread_keeps_its_exact_id_even_when_the_catalog_suggests_an_alias() {
        for ids in [&[][..], &["alt-5-unit-high"][..], &["pack-3-unit-high"][..]] {
            for id in ["pack-3-unit", "unit", "custom", "pack-3-unit-high"] {
                let task = legacy(id, Some("high"), ids, true);
                assert_eq!(task.model.as_deref(), Some(id));
                assert!(task.explicit_model);
            }
        }
    }

    #[test]
    fn legacy_template_only_expands_catalog_confirmed_short_names() {
        let ids = ["pack-3-unit-high", "pack-3-unit-low"];
        for catalog in [&[][..], &ids[..]] {
            for id in [
                "pack-3-unit",
                "other-2-full",
                "custom",
                "3-unit",
                "unit-1.0",
                "pack-3-unit-low",
            ] {
                let task = legacy(id, Some("low"), catalog, false);
                assert_eq!(task.model.as_deref(), Some(id));
            }
        }
        let task = legacy("unit", Some("low"), &ids, false);
        assert_eq!(task.model.as_deref(), Some("pack-3-unit-low"));
        assert!(legacy("unit", None, &ids, false).model.is_none());
        assert!(legacy("unit", Some("medium"), &ids, false).model.is_none());
    }
}
