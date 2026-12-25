//! Optional user-owned adapters and role templates. Neither MCP nor a project
//! can supply an executable or arguments. Startup uses local catalogs only.
use super::{Task, agent::pi_default};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::PathBuf;
use std::process::Command;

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
    let pi_dir = std::env::var_os("PI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".pi/agent"));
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
    let pi = cache(pi_dir.join("models.json"));
    let mut local = pi["providers"]["lmstudio"]["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["id"].as_str())
        .collect::<Vec<_>>();
    let default = pi_default();
    if let Some(id) = default.as_deref()
        && !local.contains(&id)
    {
        local.push(id);
    }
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
    for (name, a) in reg {
        out[name] = json!({"models":a.models,"efforts":a.efforts,"installed":installed(name,reg),"coordinator":false,"write":a.write_args.is_some(),"source":"adapters.json"});
    }
    Ok(out)
}

// Only an explicit refresh may start a CLI. Keep the last good cache on failure.
pub fn refresh_agy(reg: &Registry) -> Result<()> {
    use std::io::{Read, Seek};
    use std::process::Stdio;
    use std::time::{Duration, Instant};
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
    let model = task
        .model
        .as_deref()
        .with_context(|| format!("no model catalog for {backend}, supply an explicit model ID"))?;
    ensure!(
        ids.is_empty()
            || ids.contains(&model)
            || (backend == "agy" && matches!(model, "neon" | "gemini-4-neon"))
            || (backend == "claude" && model == "opus-5.6" && ids.contains(&"claude-opus-5-6")),
        "model {model} is absent from the local {backend} catalog, check models"
    );
    if backend == "agy" && model.starts_with("gemini-4-neon-") {
        // The level is part of the id. Task::validate checks for conflicts.
        return Ok(());
    }
    let supported = models
        .iter()
        .find(|v| v["id"] == model)
        .and_then(|v| v["efforts"].as_array())
        .filter(|v| !v.is_empty())
        .or_else(|| entry["efforts"].as_array());
    if let Some(levels) = supported.filter(|v| !v.is_empty()) {
        if let Some(level) = task.effort.as_deref() {
            ensure!(
                levels.iter().any(|e| e == level),
                "unsupported effort {level} for {model}"
            );
        } else {
            task.effort = levels
                .iter()
                .find(|v| *v == "high")
                .or_else(|| levels.first())
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
    }
    Ok(())
}
