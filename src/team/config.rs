//! Optional user-owned adapters and role templates. Neither MCP nor a project
//! can supply an executable or arguments. No CLI is started to list models.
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
        crate::mailbox::validate_name(name).map_err(anyhow::Error::msg)?;
        ensure!(
            !BUILTINS.contains(&name.as_str())
                && name != "antigravity"
                && adapter.command.is_absolute(),
            "expected a unique adapter and absolute executable path for {name}"
        );
    }
    Ok(map)
}

pub fn backends(reg: &Registry) -> Vec<&str> {
    let mut names: Vec<_> = BUILTINS
        .into_iter()
        .chain(reg.keys().map(String::as_str))
        .collect();
    names.sort_unstable();
    names
}

fn template(name: &str) -> Result<PathBuf> {
    crate::mailbox::validate_name(name).map_err(anyhow::Error::msg)?;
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
    let local = pi["providers"]["lmstudio"]["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["id"].as_str())
        .collect::<Vec<_>>();
    let mut out = json!({
        "pi":{"configured_model":pi_default(),"models":local,"source":"lmstudio settings","efforts":["off","minimal","low","medium","high","xhigh","max"]},
        "codex":{"models":codex,"source":"local Codex cache"},
        "claude":{"models":["opus","sonnet","haiku","claude-opus-5-6"],"source":"examples, accepts CLI model IDs","efforts":["low","medium","high","xhigh","max"]},
        "agy":{"models":["neon","gemini-4-neon-low","gemini-4-neon-medium","gemini-4-neon-high","gemini-4-neon-xhigh"],"source":"Neon examples, accepts CLI model IDs","efforts":["none","low","medium","high","xhigh","max"]}
    });
    let paths = std::env::var_os("PATH").unwrap_or_default();
    for backend in BUILTINS {
        out[backend]["installed"] =
            json!(std::env::split_paths(&paths).any(|p| p.join(backend).is_file()));
        out[backend]["write"] = json!(true);
    }
    for (name, a) in reg {
        out[name] = json!({"models":a.models,"efforts":a.efforts,"installed":a.command.is_file(),"write":a.write_args.is_some(),"source":"adapters.json"});
    }
    Ok(out)
}
