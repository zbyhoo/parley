//! Optional user-owned adapters and role templates. Neither MCP nor a project
//! can supply an executable or arguments. Selection uses local catalogs only.
use super::{Task, agent::pi_default, grok};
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
pub(super) const BUILTINS: [&str; 5] = ["agy", "claude", "codex", "grok", "pi"];
pub type Registry = BTreeMap<String, Adapter>;

#[derive(Clone, Deserialize)]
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
        let args = if task.write {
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

pub(super) fn home() -> Result<PathBuf> {
    let path = PathBuf::from(std::env::var_os("HOME").context("missing HOME")?);
    ensure!(path.is_absolute(), "HOME must be absolute");
    Ok(path)
}

// Do not run codex mcp list here: it can contact every configured HTTP
// endpoint synchronously while the manager is servicing an MCP call.
fn codex_layer(path: &Path) -> Result<toml::Table> {
    match path.metadata() {
        Ok(meta) => ensure!(
            meta.is_file(),
            "Expected a regular Codex configuration file: {}",
            path.display()
        ),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Default::default());
        }
        Err(_) => anyhow::bail!("Cannot inspect Codex configuration: {}", path.display()),
    }
    let source = fs::read_to_string(path)
        .map_err(|_| anyhow::anyhow!("Cannot read Codex configuration: {}", path.display()))?;
    // A parse error may quote a line containing credentials.
    source
        .parse()
        .map_err(|_| anyhow::anyhow!("Invalid TOML in Codex configuration: {}", path.display()))
}

#[derive(Default, PartialEq)]
enum Transport {
    Known,
    #[default]
    Unknown,
    Stdio,
    Http,
}

#[derive(Default)]
struct CodexServer {
    transport: Transport,
    required: bool,
    disabled: bool,
    trusted_project: bool,
    tool_timeout_sec: Option<u64>,
}

#[derive(Default)]
pub(super) struct CodexSettings {
    servers: BTreeMap<String, CodexServer>,
    pub sandbox_configured: bool,
    pub permission_profile: bool,
    /// The selected permission profile is not one built into Codex.
    pub own_profile: bool,
    /// A file of a trusted project is unreadable, so its limits are unknown.
    pub unreadable: bool,
    pub exclude_slash_tmp: bool,
    pub exclude_tmpdir_env_var: bool,
    /// The feature that runs hooks and its older name, which counts less.
    pub hooks: Option<bool>,
    pub codex_hooks: Option<bool>,
}

fn codex_settings(
    user: &Path,
    system: &Path,
    cwd: &Path,
    selected: Option<&str>,
) -> Result<CodexSettings> {
    let cwd = cwd
        .canonicalize()
        .context("Cannot resolve Codex project directory")?;
    let base = codex_layer(user)?;
    let global = if system.exists() {
        codex_layer(system)?
    } else {
        Default::default()
    };
    // A known transport takes precedence over any optional project layer.
    // Codex merges overrides, so inserting a command over an HTTP URL
    // would otherwise make even a disabled server invalid.
    let mut settings = CodexSettings::default();
    let mut collect = |layer: &toml::Table, project: bool, trusted: bool| {
        let active = !project || trusted;
        // An explicit permission profile also selects the sandbox. Never
        // override it with the legacy sandbox_mode flag.
        if active {
            settings.permission_profile |= layer.contains_key("default_permissions");
            if let Some(name) = layer.get("default_permissions") {
                settings.own_profile = !name.as_str().is_some_and(|n| n.starts_with(':'));
            }
            settings.sandbox_configured |=
                layer.contains_key("sandbox_mode") || layer.contains_key("default_permissions");
            let feature = |name: &str| layer.get("features")?.get(name)?.as_bool();
            settings.hooks = feature("hooks").or(settings.hooks);
            settings.codex_hooks = feature("codex_hooks").or(settings.codex_hooks);
            if let Some(ws_val) = layer.get("sandbox_workspace_write") {
                if let Some(ws) = ws_val.as_table() {
                    if let Some(val) = ws.get("exclude_slash_tmp") {
                        settings.exclude_slash_tmp = val.as_bool().unwrap_or(true);
                    }
                    if let Some(val) = ws.get("exclude_tmpdir_env_var") {
                        settings.exclude_tmpdir_env_var = val.as_bool().unwrap_or(true);
                    }
                } else {
                    settings.exclude_slash_tmp = true;
                    settings.exclude_tmpdir_env_var = true;
                }
            }
        }
        if let Some(servers) = layer.get("mcp_servers").and_then(toml::Value::as_table) {
            for (name, server) in servers {
                let is_new = !settings.servers.contains_key(name);
                let info = settings.servers.entry(name.clone()).or_default();
                if active {
                    if let Some(req) = server.get("required").and_then(toml::Value::as_bool) {
                        info.required = req;
                    }
                    if let Some(en) = server.get("enabled").and_then(toml::Value::as_bool) {
                        info.disabled = !en;
                    }
                    if let Some(secs) = server
                        .get("tool_timeout_sec")
                        .and_then(|v| v.as_integer().map(|n| n as f64).or_else(|| v.as_float()))
                        .filter(|&n| n.is_finite() && n > 0.0)
                    {
                        info.tool_timeout_sec = Some(secs.floor().max(1.0) as u64);
                    }
                } else if is_new {
                    // Untrusted project layers are only recorded so read-only
                    // runs can still disable project-only server names; never
                    // let them alter required, enabled, or timeout of active
                    // global/user/profile servers.
                    if let Some(en) = server.get("enabled").and_then(toml::Value::as_bool) {
                        info.disabled = !en;
                    }
                }
                // Non-project layers establish a known transport; among project
                // layers, a closer layer that declares url/command overrides an
                // outer one, while partial layers inherit the outer transport.
                if !project {
                    info.transport = Transport::Known;
                    info.trusted_project = false;
                } else if info.transport != Transport::Known {
                    if server.get("url").is_some() {
                        info.transport = Transport::Http;
                        info.trusted_project = trusted;
                    } else if server.get("command").is_some() {
                        info.transport = Transport::Stdio;
                        info.trusted_project = trusted;
                    } else if info.transport == Transport::Unknown {
                        info.trusted_project = trusted;
                    } else {
                        info.trusted_project |= trusted;
                    }
                }
            }
        }
    };
    // Apply layers from lowest to highest Codex precedence so local overrides win:
    // system /etc/codex -> user ~/.codex -> profile -> ancestor .codex -> cwd .codex.
    collect(&global, false, false);
    collect(&base, false, false);
    // Compatibility with CLIs that accepted the legacy selector.
    if let Some(name) = selected.or_else(|| {
        base.get("profile")
            .or_else(|| global.get("profile"))
            .and_then(toml::Value::as_str)
    }) {
        ensure!(
            !name.trim().is_empty()
                && !name.contains(['/', '\\'])
                && !name.chars().any(char::is_control),
            "Invalid profile in {}",
            user.display()
        );
        for source in [&global, &base] {
            if let Some(layer) = source
                .get("profiles")
                .and_then(|v| v.get(name))
                .and_then(toml::Value::as_table)
            {
                collect(layer, false, false);
            }
        }
        let profile = user.with_file_name(format!("{name}.config.toml"));
        collect(&codex_layer(&profile)?, false, false);
    }
    // Never set trust. Outside a trusted project, overriding a project-only
    // "required" key would create an invalid entry with no transport.
    let root = cwd
        .ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(&cwd);
    fn project_trust<'a>(table: &'a toml::Table, dir: &Path) -> Option<&'a str> {
        let projects = table.get("projects")?.as_table()?;
        if let Some(level) = dir
            .to_str()
            .and_then(|k| projects.get(k))
            .and_then(|p| p.get("trust_level"))
            .and_then(toml::Value::as_str)
        {
            return Some(level);
        }
        projects.iter().find_map(|(k, v)| {
            (std::fs::canonicalize(k).ok().as_deref() == Some(dir))
                .then(|| v.get("trust_level")?.as_str())
                .flatten()
        })
    }
    let trusted = cwd
        .ancestors()
        .take_while(|dir| dir.starts_with(root))
        .find_map(|dir| project_trust(&base, dir).or_else(|| project_trust(&global, dir)))
        == Some("trusted");
    let ancestors: Vec<_> = cwd.ancestors().collect();
    let mut uncertain = false;
    for dir in ancestors.into_iter().rev() {
        let path = dir.join(".codex/config.toml");
        if path == user {
            continue;
        }
        let dir_trusted = trusted && dir.starts_with(root);
        match codex_layer(&path) {
            Ok(layer) => collect(&layer, true, dir_trusted),
            Err(_) if dir_trusted => {
                // An unreadable or invalid config inside a trusted project leaves
                // its limits uncertain; fail safe without extra rights.
                uncertain = true;
            }
            Err(_) => {}
        }
    }
    drop(collect);
    if uncertain {
        settings.unreadable = true;
        settings.exclude_slash_tmp = true;
        settings.exclude_tmpdir_env_var = true;
    }
    Ok(settings)
}

fn codex_server_flags(names: BTreeMap<String, CodexServer>, write: bool) -> Result<Option<String>> {
    let mut entries = Vec::new();
    for (name, server) in names {
        let transport = server.transport;
        // Codex splits even quoted dotted -c paths and retains only the
        // last override of a key. Merge every literal key in one inline table.
        // Codex accepts empty and control-containing names. JSON quotes
        // C0 controls, but TOML also requires DEL to be escaped.
        let key = serde_json::to_string(&name)?
            .replace('\u{7f}', "\\u007F")
            .replace('\u{85}', "\\u0085");
        if write && name != "parley_team" {
            if server.required && (transport == Transport::Known || server.trusted_project) {
                entries.push(format!("{key}.required=false"));
            }
            continue;
        }
        entries.push(format!("{key}.enabled=false"));
        match transport {
            Transport::Known => {}
            Transport::Http => entries.push(format!(r#"{key}.url="http://127.0.0.1:1""#)),
            Transport::Stdio | Transport::Unknown => {
                entries.push(format!(r#"{key}.command="false""#))
            }
        }
    }
    Ok((!entries.is_empty()).then(|| format!("mcp_servers={{{}}}", entries.join(","))))
}

pub(super) fn local_codex_settings(selected: Option<&str>) -> Result<CodexSettings> {
    let dir = match std::env::var_os("CODEX_HOME").filter(|p| !p.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => home()?.join(".codex"),
    };
    codex_settings(
        &dir.join("config.toml"),
        Path::new("/etc/codex/config.toml"),
        &std::env::current_dir()?,
        selected,
    )
}

impl CodexSettings {
    pub fn configure_servers(self, cmd: &mut Command, write: bool) -> Result<()> {
        if let Some(flags) = codex_server_flags(self.servers, write)? {
            cmd.arg("-c").arg(flags);
        }
        Ok(())
    }
}

// Names only. Never invoke an MCP discovery command, interpolate variables,
// report parse errors with snippets, or copy server definitions to argv.
fn server_names(backend: &str) -> Result<Vec<String>> {
    // Grok accepts comments and trailing commas in Cursor files.
    // Keep quoted strings (including URLs and escapes) intact.
    fn cursor_mcp(path: PathBuf) -> Option<Value> {
        if !path.is_file() {
            return None;
        }
        let text = fs::read_to_string(path).ok()?;
        let mut chars = text.chars().peekable();
        let mut clean = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    clean.push(c);
                    loop {
                        let c = chars.next()?;
                        clean.push(c);
                        match c {
                            '"' => break,
                            '\\' => clean.push(chars.next()?),
                            _ => {}
                        }
                    }
                }
                '/' => {
                    match chars.next()? {
                        '/' => {
                            chars.by_ref().find(|c| *c == '\n');
                        }
                        '*' => loop {
                            if chars.next()? == '*' && chars.next_if_eq(&'/').is_some() {
                                break;
                            }
                        },
                        _ => return None,
                    }
                    clean.push(' ');
                }
                '}' | ']' => {
                    if let Some(prefix) = clean.trim_end().strip_suffix(',') {
                        clean.truncate(prefix.len());
                    }
                    clean.push(c);
                }
                _ => clean.push(c),
            }
        }
        serde_json::from_str(&clean).ok()
    }

    let home = home()?;
    let cwd = std::env::current_dir()?;
    let mut names = BTreeMap::new();
    let mut add = |servers: &Value| {
        if let Some(servers) = servers.as_object() {
            for (name, def) in servers {
                names.insert(
                    name.clone(),
                    def["enabled"] != false && def["disabled"] != true,
                );
            }
        }
    };
    let read = |path: PathBuf| {
        if path.is_file() {
            cache(path)
        } else {
            Value::Null
        }
    };
    match backend {
        "codex" => {
            for (name, server) in
                local_codex_settings(super::launcher::access::Access::current("codex").profile())?
                    .servers
            {
                names.insert(name, !server.disabled);
            }
        }
        "claude" => {
            let path = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(|dir| PathBuf::from(dir).join(".claude.json"))
                .unwrap_or_else(|| home.join(".claude.json"));
            let config = read(path);
            add(&config["mcpServers"]);
            for dir in cwd.ancestors().collect::<Vec<_>>().into_iter().rev() {
                add(&read(dir.join(".mcp.json"))["mcpServers"]);
            }
            add(&config["projects"][cwd.to_string_lossy().as_ref()]["mcpServers"]);
        }
        "pi" => {
            add(&read(pi_dir()?.join("mcp.json"))["mcpServers"]);
            add(&read(cwd.join(".pi/mcp.json"))["mcpServers"]);
        }
        "grok" => {
            let config = |path: PathBuf| -> Result<toml::Table> {
                if !path.is_file() {
                    return Ok(toml::Table::new());
                }
                toml::from_str(&fs::read_to_string(path)?)
                    .ok()
                    .context("Nieprawidłowa konfiguracja Groka.")
            };
            let source = grok::catalog::source()?;
            let user = config(source.join("config.toml"))?;
            let compat = |vendor: &str| {
                std::env::var(format!("GROK_{}_MCPS_ENABLED", vendor.to_ascii_uppercase()))
                    .ok()
                    .map(|s| {
                        !matches!(
                            s.to_ascii_lowercase().as_str(),
                            "0" | "false" | "off" | "no"
                        )
                    })
                    .or_else(|| user.get("compat")?.get(vendor)?.get("mcps")?.as_bool())
                    .unwrap_or(true)
            };
            let root = cwd
                .ancestors()
                .find(|p| p.join(".git").exists())
                .unwrap_or(&cwd);
            let dirs: Vec<_> = cwd
                .ancestors()
                .take_while(|p| p.starts_with(root))
                .collect();
            // From lowest to highest priority, including untrusted project names.
            if user
                .get("claude_compat")
                .and_then(|c| c.get("imported"))
                .is_none()
            {
                for dir in dirs.iter().rev() {
                    add(&read(dir.join(".mcp.json"))["mcpServers"]);
                }
            }
            if compat("cursor") {
                for dir in [&home, &cwd] {
                    if let Some(value) = cursor_mcp(dir.join(".cursor/mcp.json")) {
                        add(&value["mcpServers"]);
                    }
                }
            }
            if compat("claude") {
                add(&read(home.join(".claude.json"))["mcpServers"]);
            }
            let mut native = |table: &toml::Table| {
                if let Some(servers) = table.get("mcp_servers").and_then(toml::Value::as_table) {
                    for (name, server) in servers {
                        names.insert(
                            name.clone(),
                            server.is_table()
                                && server.get("enabled").and_then(toml::Value::as_bool)
                                    != Some(false),
                        );
                    }
                }
            };
            native(&user);
            for dir in dirs.iter().rev() {
                let project = dir.join(".grok");
                if project != source {
                    native(&config(project.join("config.toml"))?);
                }
            }
            if let Some(disabled) = user
                .get("disabled_mcp_servers")
                .and_then(toml::Value::as_array)
            {
                for name in disabled.iter().filter_map(toml::Value::as_str) {
                    names.remove(name);
                }
            }
        }
        "agy" => {
            add(&read(home.join(".gemini/config/mcp_config.json"))["mcpServers"]);
            add(&read(cwd.join(".agents/mcp_config.json"))["mcpServers"]);
        }
        _ => {}
    }
    Ok(names
        .into_iter()
        .filter_map(|(name, enabled)| {
            (enabled
                && name != "parley_team"
                && name.len() <= 128
                && super::validate_name(&name).is_ok()
                && super::diagnostics::clean(&name, 128) == name)
                .then_some(name)
        })
        .collect())
}

fn parse_codex_timeout_override(expr: &str) -> Option<u64> {
    if !expr.contains("parley_team") || !expr.contains("tool_timeout_sec") {
        return None;
    }
    let table: toml::Table = toml::from_str(expr).ok()?;
    let val = table
        .get("mcp_servers")?
        .get("parley_team")?
        .get("tool_timeout_sec")?;
    let secs = val
        .as_integer()
        .map(|n| n as f64)
        .or_else(|| val.as_float())
        .filter(|&n| n.is_finite() && n > 0.0)?;
    Some(secs.floor().max(1.0) as u64)
}

/// Optional user-configured MCP tool timeout (in milliseconds) for `parley_team`.
/// Used so Parley respects a shorter timeout set by the user in CLI config or env.
pub(super) fn parley_tool_timeout_ms(host: &str, cli: &[String]) -> Option<u64> {
    match host {
        "claude" => [
            "MCP_TOOL_TIMEOUT",
            "CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS",
            "CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT",
        ]
        .into_iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|&ms| ms > 0)
        })
        .min(),
        "codex" => {
            let mut profile: Option<&str> = None;
            let mut override_sec: Option<u64> = None;
            let mut i = 0;
            while i < cli.len() {
                let arg = cli[i].as_str();
                if arg == "--" {
                    break;
                }
                if let Some(p) = arg.strip_prefix("--profile=") {
                    profile = Some(p);
                } else if matches!(arg, "-p" | "--profile") && i + 1 < cli.len() {
                    profile = Some(cli[i + 1].as_str());
                    i += 1;
                } else if let Some(expr) = arg.strip_prefix("--config=") {
                    if let Some(s) = parse_codex_timeout_override(expr) {
                        override_sec = Some(s);
                    }
                } else if matches!(arg, "-c" | "--config") && i + 1 < cli.len() {
                    if let Some(s) = parse_codex_timeout_override(&cli[i + 1]) {
                        override_sec = Some(s);
                    }
                    i += 1;
                }
                i += 1;
            }
            let from_files = local_codex_settings(profile)
                .ok()
                .and_then(|s| s.servers.get("parley_team")?.tool_timeout_sec);
            override_sec
                .or(from_files)
                .map(|secs| secs.saturating_mul(1000))
        }
        "pi" => {
            let read_timeout = |path: PathBuf| -> Option<u64> {
                let value: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
                let secs = value["mcpServers"]["parley_team"]["timeout"].as_f64()?;
                (secs.is_finite() && secs > 0.0).then(|| (secs * 1000.0).floor().max(1.0) as u64)
            };
            let user = pi_dir().ok().and_then(|d| read_timeout(d.join("mcp.json")));
            let project = std::env::current_dir()
                .ok()
                .and_then(|d| read_timeout(d.join(".pi/mcp.json")));
            project.or(user)
        }
        _ => None,
    }
}

pub(super) fn agent_tools(
    backend: &str,
    write: bool,
    mode: &str,
    native: &super::launcher::access::Access,
) -> Value {
    if !BUILTINS.contains(&backend) {
        return json!({"mode":mode,"shell":"adapter-dependent","mcp":"adapter-dependent"});
    }
    if !write && !(backend == "claude" && native.native_plan()) {
        let shell = if backend == "codex" && !native.codex_read_network() {
            "read-only sandbox without network"
        } else if backend == "codex" {
            "read-only sandbox with network"
        } else {
            "disabled"
        };
        return json!({"mode":mode,"shell":shell,"mcp":"disabled for a read-only agent"});
    }
    let shell = if backend == "codex" && mode == "ask" && native.host() != "codex" {
        "read-only sandbox"
    } else {
        "as this session's mode allows"
    };
    json!({"mode":mode,"shell":shell,"mcp":"CLI policy and project trust",
        "configured_mcp_servers":server_names(backend).ok()})
}

fn dir() -> Result<PathBuf> {
    Ok(home()?.join(".config/parley"))
}

fn monitor_settings(dir: &Path) -> Result<serde_json::Map<String, Value>> {
    let file = match File::open(dir.join("monitor.json")) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e.into()),
    };
    let settings: serde_json::Map<String, Value> =
        serde_json::from_reader(file).context("invalid monitor.json")?;
    ensure!(
        settings.get("colors").is_none_or(Value::is_string),
        "invalid monitor colors"
    );
    Ok(settings)
}

pub(super) fn monitor_colors() -> Option<String> {
    monitor_settings(&dir().ok()?)
        .ok()?
        .get("colors")?
        .as_str()
        .map(str::to_owned)
}

pub(super) fn save_monitor_colors(colors: &str) -> Result<()> {
    write_monitor_colors(&dir()?, colors)
}

fn write_monitor_colors(dir: &Path, colors: &str) -> Result<()> {
    let mut settings = monitor_settings(dir)?;
    settings.insert("colors".into(), colors.into());
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), &settings)?;
    tmp.persist(dir.join("monitor.json"))?;
    Ok(())
}

#[test]
fn monitor_colors_round_trip_preserves_unknown_settings() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("parley");
    assert!(monitor_settings(&dir).unwrap().is_empty());
    assert!(!dir.exists());
    write_monitor_colors(&dir, "ice").unwrap();
    assert_eq!(monitor_settings(&dir).unwrap()["colors"], "ice");
    let path = dir.join("monitor.json");
    fs::write(&path, r#"{"colors":"ice","other":{"n":3}}"#).unwrap();
    write_monitor_colors(&dir, "heather").unwrap();
    let saved = monitor_settings(&dir).unwrap();
    assert_eq!(saved["colors"], "heather");
    assert_eq!(saved["other"], json!({"n":3}));
}

#[test]
fn monitor_colors_never_overwrite_invalid_settings() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("monitor.json");
    for contents in ["{", "[]", "null", r#"{"colors":42}"#] {
        fs::write(&path, contents).unwrap();
        assert!(write_monitor_colors(temp.path(), "mint").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);
    }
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
            name != grok::BACKEND,
            "Nazwa grok jest zarezerwowana. Zmień nazwę adaptera w adapters.json i w korzystających z niego szablonach."
        );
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

/// Whether the user installed the pi-permission-modes package, which adds
/// --perm. Pi rejects an unknown option, so never guess.
pub(super) fn pi_modes() -> bool {
    let Ok(dir) = pi_dir() else { return false };
    cache(dir.join("settings.json"))["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().or(p["source"].as_str()))
        .any(|source| source.contains("pi-permission-modes"))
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

const CATALOG_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
const AGY_REFRESH_TIMEOUT: Duration = Duration::from_secs(30);

pub fn models(reg: &Registry, refresh: bool) -> Result<Value> {
    if refresh {
        let _ = grok::catalog::refresh(reg, CATALOG_LOOKUP_TIMEOUT, true);
        let path = dir()?.join("agy-models.json");
        if age(&path).is_none_or(|s| s >= 86400) || cache(path).as_array().is_none_or(Vec::is_empty)
        {
            let _ = refresh_agy_with_timeout(reg, CATALOG_LOOKUP_TIMEOUT);
        }
    }
    let mut out = catalog(reg)?;
    for backend in BUILTINS {
        out[backend]["configured_mcp_servers"] = json!(server_names(backend).ok());
    }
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
    out["agy"]["file_access"] =
        json!("AGY may request files outside the project. Its CLI can automatically deny access.");
    out["grok"] = grok::catalog::entry().unwrap_or_else(|_| json!({"source":"grok models","models":[],"available":false,"reason":"catalog_unavailable"}));
    for backend in BUILTINS {
        out[backend]["installed"] = json!(installed(backend, reg));
        out[backend]["coordinator"] = json!(super::launcher::HOSTS.contains(&backend));
        out[backend]["write"] = json!(true);
        out[backend]["shell"] = json!("as this session's mode allows");
        out[backend]["network"] = json!("as this session's mode allows");
        out[backend]["web_search"] = json!(if backend == "pi" {
            "only with a Pi search extension"
        } else {
            "built in, as this session's mode allows"
        });
        out[backend]["mcp"] = json!("CLI policy and project trust");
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

/// For tasks that are about to be chosen or started. A missing or old catalog of
/// Grok is read first, so that nobody has to call models before.
pub fn catalog_for<'a>(reg: &Registry, tasks: impl IntoIterator<Item = &'a Task>) -> Result<Value> {
    let grok = tasks.into_iter().any(|t| t.backend == grok::BACKEND);
    let failed = grok.then(|| grok::catalog::ready(reg).err()).flatten();
    let mut out = catalog(reg)?;
    if let Some(e) = failed {
        out["grok"]["error"] = json!(format!("{e:#}"));
    }
    Ok(out)
}

pub(in crate::team) fn refresh_grok(reg: &Registry) -> Result<()> {
    grok::catalog::refresh(reg, Duration::from_secs(12), false)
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
    if task.backend == grok::BACKEND {
        task.effort_supported = None;
        ensure!(
            task.model.as_deref() == Some(grok::FIXED),
            "Agent Grok wymaga modelu grok-4.7 bez pola effort."
        );
        ensure!(
            entry["installed"] != false,
            "Agent Grok niedostępny: brak programu grok w PATH."
        );
        ensure!(task.effort.is_none(), "grok-4.7: omit effort (brak)");
        if let Some(cause) = entry["error"].as_str() {
            anyhow::bail!("Agent Grok niedostępny: {cause}");
        }
        ensure!(
            entry["reason"] != "unsupported_version",
            "Agent Grok niedostępny: Parley wymaga Grok Build 2.x [unified]."
        );
        ensure!(
            entry["models"]
                .as_array()
                .is_some_and(|models| models.iter().any(|m| model_id(m) == Some(grok::FIXED))),
            "Agent Grok niedostępny: to konto nie ma modelu grok-4.7."
        );
        task.effort_supported = Some(false);
        return Ok(());
    }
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
    if task.backend == grok::BACKEND {
        // Preserve a previously verified selection if its catalog is
        // temporarily unavailable. Dispatch still checks the current entry.
        if task.explicit_model
            && task.effort_supported == Some(false)
            && task.model.as_deref() == Some(grok::FIXED)
            && task.effort.is_none()
        {
            return;
        }
        if require_choice(task, catalog).is_err() {
            task.model = None;
            task.effort = None;
            task.explicit_model = false;
            task.effort_supported = None;
        }
        return;
    }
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
                let result = update_agy_catalog(slow(), lookup.path(), CATALOG_LOOKUP_TIMEOUT);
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
        // This tests catalog validation, not the interactive startup deadline.
        let update = |script| update_agy_catalog(fake(script), dir.path(), AGY_REFRESH_TIMEOUT);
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

#[cfg(test)]
fn codex_server_keys(user: &Path, system: &Path, cwd: &Path) -> Result<Option<String>> {
    codex_server_flags(codex_settings(user, system, cwd, None)?.servers, false)
}

#[test]
fn codex_reads_local_layers_without_disclosing_values() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let canonical = dir.path().canonicalize()?;
    let root = canonical.as_path();
    let cwd = root.join("src");
    fs::create_dir_all(cwd.join(".codex"))?;
    fs::create_dir(root.join(".git"))?;
    let system = root.join("system.toml");
    let user = root.join("user.toml");
    let keys = || codex_server_keys(&user, &system, &cwd);
    assert_eq!(keys()?, None);
    fs::write(&system, "[mcp_servers.system]\ncommand='true'")?;
    let project = cwd.join(".codex/config.toml");
    fs::write(
        &project,
        r#"[mcp_servers.'s."ą']
command='PRIVATE_MARKER'"#,
    )?;
    fs::write(&user, "[mcp_servers.user]\ncommand='PRIVATE_MARKER'")?;
    let flags = keys()?.unwrap();
    assert!(flags.contains(r#""s.\"ą".enabled=false"#), "{flags}");
    assert!(flags.contains("user") && !flags.contains("PRIVATE_MARKER"));
    fs::write(&project, "private = [ 'PRIVATE_MARKER'")?;
    assert!(!keys()?.unwrap().contains("PRIVATE_MARKER"));
    fs::remove_file(&project)?;
    fs::create_dir(&project)?;
    assert!(!keys()?.unwrap().contains("PRIVATE_MARKER"));
    fs::write(&user, "bad = [ 'PRIVATE_MARKER'")?;
    let error = keys().unwrap_err().to_string();
    assert!(error.contains(user.to_str().unwrap()) && !error.contains("PRIVATE_MARKER"));
    Ok(())
}

#[test]
fn codex_profile_and_project_layers() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let sub = root.join("src");
    let user = root.join("config.toml");
    let system = root.join("system.toml");
    let alias = root.join("alias");
    fs::create_dir(root.join(".git"))?;
    fs::create_dir(root.join(".codex"))?;
    fs::create_dir_all(sub.join(".codex"))?;
    std::os::unix::fs::symlink(&sub, &alias)?;
    let parent = root.join(".codex/config.toml");
    let child = sub.join(".codex/config.toml");
    fs::write(&parent, "[mcp_servers.parent]\ncommand='true'")?;
    fs::write(&child, "[mcp_servers.child]\ncommand='true'")?;
    let keys = || codex_server_keys(&user, &system, &alias);
    let flags = keys()?.unwrap();
    assert!(flags.contains("parent") && flags.contains("child"));
    fs::write(&child, "bad = [")?;
    let flags = keys()?.unwrap();
    assert!(flags.contains("parent") && !flags.contains("child"));
    fs::remove_file(child)?;
    fs::remove_file(&parent)?;
    std::os::unix::fs::symlink(root.join("missing"), parent)?;
    std::os::unix::fs::symlink(root.join("missing"), &system)?;
    fs::write(
        &user,
        "profile='work'\n[profiles.work.mcp_servers.legacy]\ncommand='false'\n[profiles.other.mcp_servers.inactive]\ncommand='false'",
    )?;
    fs::write(
        root.join("work.config.toml"),
        "[mcp_servers.active]\ncommand='false'",
    )?;
    let flags = keys()?.unwrap();
    assert!(flags.contains("legacy") && flags.contains("active") && !flags.contains("inactive"));

    // Precedence: local cwd .codex/config.toml overrides parent .codex, profile, user, and system
    // for temp exclusions, tool_timeout_sec, enabled, required, and project transport.
    let root_str = root.to_str().unwrap();
    fs::write(
        &system,
        "[sandbox_workspace_write]\nexclude_slash_tmp = true\nexclude_tmpdir_env_var = false\n[mcp_servers.srv]\ntool_timeout_sec = 90\nenabled = false\nrequired = true\ncommand = 'true'\n",
    )?;
    fs::write(
        &user,
        format!(
            "[projects.\"{root_str}\"]\ntrust_level = \"trusted\"\n[sandbox_workspace_write]\nexclude_slash_tmp = false\nexclude_tmpdir_env_var = false\n[mcp_servers.srv]\ntool_timeout_sec = 60\nenabled = false\nrequired = true\ncommand = 'true'\n"
        ),
    )?;
    fs::remove_file(root.join(".codex/config.toml"))?;
    fs::write(
        root.join(".codex/config.toml"),
        "[sandbox_workspace_write]\nexclude_tmpdir_env_var = false\n[mcp_servers.srv]\ntool_timeout_sec = 45\n[mcp_servers.proj]\nurl = 'http://127.0.0.1:1'\nenabled = false\n",
    )?;
    fs::write(
        sub.join(".codex/config.toml"),
        "[sandbox_workspace_write]\nexclude_tmpdir_env_var = true\n[mcp_servers.srv]\ntool_timeout_sec = 20\nenabled = true\nrequired = false\n[mcp_servers.proj]\ncommand = 'true'\nenabled = true\n",
    )?;
    let parsed = codex_settings(&user, &system, &sub, None)?;
    assert!(!parsed.exclude_slash_tmp, "user overrides system");
    assert!(parsed.exclude_tmpdir_env_var, "local cwd overrides parent");
    assert_eq!(parsed.servers["srv"].tool_timeout_sec, Some(20));
    assert!(
        !parsed.servers["srv"].disabled,
        "local enabled=true overrides global enabled=false"
    );
    assert!(
        !parsed.servers["srv"].required,
        "local required=false overrides global required=true"
    );
    assert!(!parsed.servers["proj"].disabled);
    assert!(
        parsed.servers["proj"].transport == Transport::Stdio,
        "local project transport overrides parent project transport"
    );

    // Trusted project with corrupt .codex/config.toml fails safe on exclude_* (no extra writes).
    fs::write(sub.join(".codex/config.toml"), "broken = [")?;
    let uncertain = codex_settings(&user, &system, &sub, None)?;
    assert!(uncertain.exclude_slash_tmp && uncertain.exclude_tmpdir_env_var);
    assert!(uncertain.unreadable && !parsed.unreadable);

    // Untrusted project MUST NOT override required, enabled, timeout, or exclude_* of global/user layers.
    fs::write(
        &user,
        "[sandbox_workspace_write]\nexclude_slash_tmp = true\nexclude_tmpdir_env_var = false\n[mcp_servers.srv]\ntool_timeout_sec = 60\nenabled = false\nrequired = true\ncommand = 'true'\n",
    )?;
    fs::write(
        sub.join(".codex/config.toml"),
        "[sandbox_workspace_write]\nexclude_slash_tmp = false\nexclude_tmpdir_env_var = true\n[mcp_servers.srv]\ntool_timeout_sec = 5\nenabled = true\nrequired = false\n",
    )?;
    let untrusted = codex_settings(&user, &system, &sub, None)?;
    assert!(
        untrusted.exclude_slash_tmp,
        "untrusted project cannot clear exclude_slash_tmp"
    );
    assert!(
        !untrusted.exclude_tmpdir_env_var,
        "untrusted project layer is inactive"
    );
    assert!(
        untrusted.servers["srv"].required,
        "untrusted project cannot clear global required=true"
    );
    assert!(
        untrusted.servers["srv"].disabled,
        "untrusted project cannot re-enable globally disabled server"
    );
    assert_eq!(
        untrusted.servers["srv"].tool_timeout_sec,
        Some(60),
        "untrusted project cannot override global timeout"
    );
    let write_flags = codex_server_flags(untrusted.servers, true)?.unwrap();
    assert!(
        write_flags.contains(r#""srv".required=false"#),
        "protective required=false override is preserved: {write_flags}"
    );
    Ok(())
}

#[test]
fn codex_literal_server_names_and_shadowed_transports() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let user = dir.join("user.toml");
    let child = dir.join(".codex");
    fs::create_dir_all(&child)?;
    let special = "m.\"\\,=}ą\t";
    let key = serde_json::to_string(special)?;
    fs::write(&user, "[mcp_servers.shared]\nurl='http://127.0.0.1:1'")?;
    fs::write(
        child.join("config.toml"),
        format!(
            "[mcp_servers.{key}]\nurl='http://example.invalid'\n[mcp_servers.shared]\ncommand='do-not-copy'\n[mcp_servers.other]\ncommand='private'"
        ),
    )?;
    let flags = codex_server_keys(&user, &dir.join("missing"), dir)?.unwrap();
    let data: toml::Table = flags.parse()?;
    let servers = data["mcp_servers"].as_table().unwrap();
    assert_eq!(servers.len(), 3);
    for value in servers.values() {
        assert_eq!(value["enabled"].as_bool(), Some(false));
    }
    assert!(servers[special].get("url").is_some());
    assert!(servers["shared"].get("command").is_none());
    assert!(servers["other"].get("command").is_some());
    assert!(
        !flags.contains("example.invalid")
            && !flags.contains("private")
            && !flags.contains("do-not-copy")
    );
    Ok(())
}

#[test]
fn codex_transport_is_inherited_through_partial_layers() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let child = root.join("src");
    fs::create_dir_all(root.join(".codex"))?;
    fs::create_dir_all(child.join(".codex"))?;
    let user = root.join("user.toml");
    let system = root.join("global.toml");
    fs::write(
        &system,
        "profile='work'\n[profiles.work.mcp_servers.legacy]\ncommand='true'\n[profiles.other.mcp_servers.unused]\ncommand='true'",
    )?;
    fs::write(
        root.join("work.config.toml"),
        "[mcp_servers.active]\ncommand='true'",
    )?;
    fs::write(
        root.join(".codex/config.toml"),
        "[mcp_servers.web]\nurl='http://127.0.0.1:1'\n[mcp_servers.pipe]\ncommand='private'",
    )?;
    fs::write(
        child.join(".codex/config.toml"),
        "[mcp_servers.web]\ntool_timeout_sec=5\n[mcp_servers.pipe]\nenabled=true\n[mcp_servers.partial]\nenabled=false",
    )?;
    let flags = codex_server_keys(&user, &system, &child)?.unwrap();
    let data: toml::Table = flags.parse()?;
    let servers = &data["mcp_servers"];
    assert!(servers["web"].get("url").is_some() && servers["web"].get("command").is_none());
    assert!(
        servers["pipe"].get("command").is_some() && servers["partial"].get("command").is_some()
    );
    assert!(
        servers.get("active").is_some()
            && servers.get("legacy").is_some()
            && servers.get("unused").is_none()
    );
    Ok(())
}

#[test]
fn codex_disables_empty_and_control_keys() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir(root.join(".codex"))?;
    fs::write(
        root.join(".codex/config.toml"),
        r#"[mcp_servers.""]
command='private'
[mcp_servers."a\nb\u0001\u007f\u0085"]
command='private'"#,
    )?;
    let flags = codex_server_keys(&root.join("user"), &root.join("system"), root)?.unwrap();
    assert!(!flags.chars().any(char::is_control));
    let data: toml::Table = flags.parse()?;
    for name in ["", "a\nb\u{1}\u{7f}\u{85}"] {
        assert_eq!(data["mcp_servers"][name]["enabled"].as_bool(), Some(false));
    }
    Ok(())
}

#[test]
fn writable_codex_only_disables_parley_and_relaxes_required_startup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let user = root.join("user.toml");
    let project = root.join(".codex/config.toml");
    fs::create_dir(root.join(".codex"))?;
    fs::write(
        &project,
        "[mcp_servers.project]\ncommand='PRIVATE_PROGRAM'\nrequired=true",
    )?;
    let config = r#"
[mcp_servers.parley_team]
command="PRIVATE_PROGRAM"
[mcp_servers."dead.local"]
url="http://127.0.0.1:1/PRIVATE_URL"
required=true
[mcp_servers.Ray]
command="PRIVATE_PROGRAM"
env={token="PRIVATE_TOKEN"}
"#;
    let flags = || {
        codex_server_flags(
            codex_settings(&user, &root.join("system"), &root, None)?.servers,
            true,
        )
    };
    fs::write(&user, config)?;
    let args = flags()?.unwrap();
    assert_eq!(
        args,
        r#"mcp_servers={"dead.local".required=false,"parley_team".enabled=false}"#
    );
    fs::write(
        &user,
        format!(
            "{config}\n[projects.{}]\ntrust_level='trusted'",
            serde_json::to_string(&root)?
        ),
    )?;
    let args = flags()?.unwrap();
    assert!(args.contains(r#""project".required=false"#));
    assert!(!args.contains("PRIVATE_") && !args.contains("Ray"));
    Ok(())
}

#[test]
fn grok_worker_selection() {
    let catalog = json!({"grok":{"models":["grok-4.7","other"],"without_effort":["grok-4.7"]}});
    let mut task = Task {
        name: "worker".into(),
        backend: "grok".into(),
        ..Default::default()
    };
    for model in [
        None,
        Some(" "),
        Some(" Default "),
        Some(" DOMYŚLNY "),
        Some("other"),
        Some("grok-4.7 "),
    ] {
        task.model = model.map(str::to_owned);
        task.effort_supported = Some(false);
        assert!(require_choice(&mut task, &catalog).is_err());
    }
    task.model = Some(grok::FIXED.into());
    task.effort = Some("high".into());
    assert!(require_choice(&mut task, &catalog).is_err());
    discard_unsupported_effort(&mut task, &catalog);
    require_choice(&mut task, &catalog).unwrap();
    assert!(task.explicit_model && task.effort_supported == Some(false));
    task.validate(&Registry::new()).unwrap();
    assert!(!task.needs_choice());
    // An agent of a saved team that has not started yet keeps its model.
    let empty = json!({"grok":{"models":[]}});
    restore(&mut task, &empty, false);
    assert!(!task.needs_choice());
    task.effort_supported = None;
    restore(&mut task, &empty, false);
    assert!(task.needs_choice() && !task.explicit_model);
    assert!(task.validate(&Registry::new()).is_ok());
}
