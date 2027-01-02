//! A private Grok profile for windows opened by Parley. It points to the
//! personal one and adds the team server with its hooks. Parley never writes to
//! the original and never copies a login.
use super::access;
use crate::team::{ExePaths, config, grok, hooks, journal, monitor, route, session, wake};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use toml::Table;

pub(super) const MANAGER: &str = "PARLEY_GROK_MANAGER";
const SOURCE: &str = "PARLEY_GROK_SOURCE";
const AUTH: &str = "PARLEY_GROK_AUTH_PATH";
/// The launcher allowed the helper that wakes the manager.
const WAKE: &str = "PARLEY_GROK_WAKE";
const RECORD: &str = ".parley.json";
const LOGINS: &str = "mcp_credentials.json";
const DISABLED: &str = "disabled-hooks";

/// Caches and preferences. Grok can keep its own version in the profile. The
/// runtime has only unpacked programs, each under its own checksum.
const LOOSE: [&str; 9] = [
    "agent_id",
    "bundled",
    "bundles",
    "keybindings.toml",
    "marketplace-cache",
    "pager.toml",
    "runtime",
    "settings.json",
    "slash-mru.json",
];

/// History, rules and policy. Working without the personal version of these
/// would silently change what Grok knows or may do. Each window of Grok uses
/// them at the same time as the others, e.g. agent-host names its sockets after
/// the process, so a window of Parley is just one more.
const SHARED: [&str; 27] = [
    "AGENTS.md",
    "agent-host",
    "agents",
    "commands",
    "hooks-paths",
    "installed-plugins",
    "lsp.json",
    "managed_config.expired.sig.json",
    "managed_config.sig.json",
    "managed_config.toml",
    "managed-skills",
    "mcp.json",
    LOGINS,
    "memory",
    "memory-v2",
    "personas",
    "plugin-data",
    "plugins",
    "requirements.toml",
    "roles",
    "rules",
    "sandbox.toml",
    "sessions",
    "skills",
    "team_hooks.json",
    "team_hooks.sig.json",
    "workflows",
];

/// The MCP server gets these by reference, because the same profile serves many
/// windows. An unset one arrives empty and `server_env` removes it.
fn names() -> impl Iterator<Item = &'static str> {
    super::CODEX_ENV
        .into_iter()
        .filter(|name| *name != "PARLEY_WORKER")
        .chain([
            access::OPTIONS,
            MANAGER,
            SOURCE,
            AUTH,
            WAKE,
            "PARLEY_GROK_HOME_SET",
            "PARLEY_GROK_AUTH_SET",
            crate::team::STABLE_EXE_ENV,
            crate::team::CANONICAL_EXE_ENV,
            "XAI_API_KEY",
            "SSH_AUTH_SOCK",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
        ])
}

/// Undo the placeholders of the generated server definition. Call it before
/// any thread starts.
pub(super) fn server_env() -> Result<()> {
    for name in names().chain(["GROK_HOME", "GROK_AUTH_PATH"]) {
        let Some(value) = std::env::var_os(name) else {
            continue;
        };
        ensure!(
            !value.as_encoded_bytes().starts_with(b"${"),
            "Grok nie podstawił zmiennej {name} w konfiguracji Parley."
        );
        if value.is_empty() {
            unsafe { std::env::remove_var(name) };
        }
    }
    ensure!(
        std::env::var(MANAGER).as_deref() == Ok("1"),
        "missing Grok manager"
    );
    Ok(())
}

/// The launcher names the window in the environment too, except for a private one.
pub(super) fn window(route: &route::Route) -> Result<String> {
    if !session::private() {
        let project = std::env::var_os("PARLEY_PROJECT").map(PathBuf::from);
        ensure!(
            std::env::var("PARLEY_RUN").as_ref() == Ok(&route.launch)
                && project.and_then(|p| p.canonicalize().ok()).as_ref() == Some(&route.cwd),
            "foreign coordinator process"
        );
    }
    // Grok chooses the directory of the server.
    std::env::set_current_dir(&route.cwd)?;
    // Agents need the same environment as a CLI started in this terminal, but
    // the profile serves many windows and can name only a few variables.
    let pid = route.coordinator_pid();
    // The system hides the variables of some programs, and a PID can be reused.
    let vars = environment(pid)
        .filter(|vars| !vars.is_empty() && unsafe { libc::getppid() } as u32 == pid);
    if vars.is_none() {
        eprintln!(
            "Parley · Nie można odczytać środowiska okna Groka. Agenci dostaną tylko zmienne, które przekazał Grok."
        );
    }
    for (name, value) in vars.unwrap_or_default() {
        let ours = name.as_encoded_bytes().starts_with(b"PARLEY_")
            || WINDOW.iter().any(|own| name == *own);
        if !ours && std::env::var_os(&name).is_none() {
            unsafe { std::env::set_var(name, value) };
        }
    }
    Ok(route.launch.clone())
}

/// What the launcher sets for Grok itself.
const WINDOW: [&str; 5] = [
    "GROK_HOME",
    "GROK_AUTH_PATH",
    "GROK_SHARED_DAEMON",
    "GROK_DISABLE_AUTOUPDATER",
    "GROK_AUTO_WAKE",
];

/// The variables that a process of this user was started with. The system keeps
/// them, so their values never have to be written anywhere.
fn environment(pid: u32) -> Option<Vec<(OsString, OsString)>> {
    #[cfg(target_os = "macos")]
    let data = {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as i32];
        let mut read = |data: *mut u8, size: &mut usize| unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                data.cast(),
                size,
                std::ptr::null_mut(),
                0,
            ) == 0
        };
        let mut size = 0;
        read(std::ptr::null_mut(), &mut size).then_some(())?;
        let mut data = vec![0; size];
        read(data.as_mut_ptr(), &mut size).then_some(())?;
        data.truncate(size);
        // The number of arguments, the program, zeros, the arguments.
        let (count, rest) = data.split_first_chunk()?;
        let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
        let program = rest.iter().position(|b| *b == 0)?;
        let start = rest[program..].iter().position(|b| *b != 0)? + program;
        let mut args = rest[start..].splitn(count + 1, |b| *b == 0);
        args.nth(count)?.to_vec()
    };
    #[cfg(target_os = "linux")]
    let data = fs::read(format!("/proc/{pid}/environ")).ok()?;
    // On macOS an empty one separates them from the entries of the system.
    let vars = data.split(|b| *b == 0).take_while(|var| !var.is_empty());
    Some(
        vars.filter_map(|var| {
            let at = var.iter().position(|b| *b == b'=').filter(|at| *at > 0)?;
            let part = |bytes: &[u8]| OsStr::from_bytes(bytes).to_owned();
            Some((part(&var[..at]), part(&var[at + 1..])))
        })
        .collect(),
    )
}

/// Options as Grok reads them, without the prompt after "--".
fn scan(opts: &[String]) -> Vec<(&str, Option<&str>)> {
    let mut out = vec![];
    let mut args = opts.iter().map(String::as_str).take_while(|a| *a != "--");
    while let Some(arg) = args.next() {
        let (key, value) = if !arg.starts_with('-') {
            ("", Some(arg))
        } else if arg.starts_with("--") || arg.len() <= 2 || !arg.is_char_boundary(2) {
            arg.split_once('=')
                .map_or((arg, None), |(k, v)| (k, Some(v)))
        } else {
            (&arg[..2], Some(arg[2..].trim_start_matches('=')))
        };
        let value = match value {
            None if super::takes_value(grok::BACKEND, key) => args.next(),
            value => value,
        };
        out.push((key, value));
    }
    out
}

pub(super) fn interactive(opts: &[String]) -> bool {
    let opts = scan(opts);
    // The value of these can look like a command, e.g. --resume models.
    let first = opts
        .iter()
        .take_while(|(key, _)| {
            !matches!(
                *key,
                "-r" | "--resume"
                    | "-c"
                    | "--continue"
                    | "--fork"
                    | "--fork-session"
                    | "--restore-code"
                    | "-w"
                    | "--worktree"
            )
        })
        .find(|(key, _)| key.is_empty());
    !first.is_some_and(|(_, arg)| super::subcommand(grok::BACKEND, arg.unwrap_or_default()))
        && !opts.iter().any(|(key, _)| {
            matches!(
                *key,
                "-h" | "--help"
                    | "-v"
                    | "-V"
                    | "--version"
                    | "-p"
                    | "--single"
                    | "--print"
                    | "--prompt-file"
                    | "--prompt-json"
                    | "--output-format"
                    | "--include-partial-messages"
                    | "--json-schema"
                    | "--memory-flush"
            )
        })
}

/// Options that would take the session or its rights out of Parley's hands.
pub(super) fn check(opts: &[String]) -> Result<()> {
    let opts = scan(opts);
    for (key, _) in &opts {
        match *key {
            "-s" | "--session-id" | "-r" | "--resume" | "-c" | "--continue" | "--fork"
            | "--fork-session" | "--restore-code" => bail!("Wznów zespół przez parley resume [id]"),
            "--leader" | "--leader-socket" | "--cwd" | "-w" | "--worktree" | "--worktree-ref"
            | "--ref" => bail!(
                "Parley sam ustawia sesję i katalog Groka. Usuń opcję {key} i uruchom parley w docelowym katalogu."
            ),
            _ => {}
        }
    }
    let flag = opts.iter().rev().find(|(key, _)| *key == "--sandbox");
    let env = std::env::var("GROK_SANDBOX").ok();
    let choice = [flag.and_then(|(_, value)| *value), env.as_deref()];
    let profile = configured_sandbox(&grok::catalog::source()?, Path::new("/etc/grok"), choice)?;
    sandbox(profile.as_deref())
}

/// A requirement holds against everything. The other files only give defaults.
fn configured_sandbox(
    source: &Path,
    system: &Path,
    choice: [Option<&str>; 2],
) -> Result<Option<String>> {
    let find = |files: &[PathBuf]| -> Result<Option<String>> {
        for path in files {
            let (_, data) = table(path)?;
            if let Some(value) = data.get("sandbox").and_then(|s| s.get("profile")) {
                return Ok(Some(value.as_str().unwrap_or("?").into()));
            }
        }
        Ok(None)
    };
    if let Some(pinned) = find(&[system, source].map(|dir| dir.join("requirements.toml")))? {
        return Ok(Some(pinned));
    }
    if let Some(value) = choice.into_iter().flatten().find(|v| !v.is_empty()) {
        return Ok(Some(value.into()));
    }
    find(&[
        source.join("config.toml"),
        source.join("managed_config.toml"),
        system.join("managed_config.toml"),
    ])
}

fn sandbox(profile: Option<&str>) -> Result<()> {
    ensure!(
        matches!(profile, None | Some("off" | "disabled")),
        "Zarządca Parley w Groku nie może działać w sandboxie „{}”, bo zespół zapisuje stan w ~/.local/state/parley i /tmp/parley-team-*. Uruchom parley grok --sandbox disabled.",
        profile.unwrap_or_default()
    );
    Ok(())
}

fn owned(meta: &fs::Metadata) -> bool {
    meta.uid() == unsafe { libc::geteuid() }
}

fn private_dir(path: &Path) -> Result<()> {
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(path)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir() && owned(&meta) && meta.mode() & 0o077 == 0,
        "Niebezpieczny katalog profilu Groka: {}",
        path.display()
    );
    Ok(())
}

fn exists(path: &Path) -> Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

/// Never follows a link that somebody has put in the place of our file.
fn save(path: &Path, text: &str) -> Result<()> {
    if exists(path)?.is_some_and(|m| m.is_file() && m.mode() & 0o077 == 0)
        && fs::read_to_string(path).is_ok_and(|old| old == text)
    {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("missing directory")?)?;
    file.write_all(text.as_bytes())?;
    file.persist(path)?;
    Ok(())
}

/// The error must not quote the file, which can hold secrets.
fn table(path: &Path) -> Result<(String, Table)> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("Nie można odczytać {}", path.display())),
    };
    let data = toml::from_str(&text)
        .map_err(|_| anyhow::anyhow!("Nieprawidłowy plik TOML: {}", path.display()))?;
    Ok((text, data))
}

const SERVER: &str = "parley_team";

fn server(exe: &ExePaths) -> Result<String> {
    let args = ["team", "serve", "--coordinator", grok::BACKEND];
    let (command, args) = exe.exec_command(&args)?;
    ensure!(
        !json!([command, args]).to_string().contains("${"),
        "Ścieżka programu Parley nie może zawierać ${{."
    );
    let mut text = format!(
        "\n[mcp_servers.{SERVER}]\ncommand = {}\nargs = {}\nenabled = true\ntool_timeout_sec = 120\n\n[mcp_servers.{SERVER}.env]\nGROK_HOME = \"${{{SOURCE}}}\"\nGROK_AUTH_PATH = \"${{{AUTH}}}\"\n",
        json!(command),
        json!(args)
    );
    for name in names() {
        text.push_str(&format!("{name} = \"${{{name}:-}}\"\n"));
    }
    Ok(text)
}

/// The name in lower case, with "_" around every word.
fn words(key: &str) -> String {
    let mut words = String::from("_");
    let mut small = false;
    for c in key.chars() {
        if small && c.is_ascii_uppercase() {
            words.push('_');
        }
        small = c.is_ascii_lowercase();
        words.push(if c.is_ascii_alphanumeric() {
            c.to_ascii_lowercase()
        } else {
            '_'
        });
    }
    words + "_"
}

/// The value only says where a secret is or how it is used.
fn points(key: &str) -> bool {
    const ENDS: [&str; 18] = [
        "env_key", "env", "var", "file", "path", "command", "url", "uri", "endpoint", "limit",
        "header", "mode", "ttl", "helper", "source", "store", "type", "provider",
    ];
    let words = words(key);
    ENDS.iter().any(|end| words.ends_with(&format!("_{end}_")))
}

fn secret(key: &str) -> bool {
    const NAMES: [&str; 15] = [
        "api_key",
        "api_keys",
        "apikey",
        "token",
        "secret",
        "secrets",
        "password",
        "passwords",
        "passwd",
        "credential",
        "credentials",
        "cookie",
        "private_key",
        "access_key",
        "authorization",
    ];
    let words = words(key);
    NAMES
        .iter()
        .any(|name| words.contains(&format!("_{name}_")))
        && !points(key)
}

/// Headers also use shorter names, e.g. X-Auth or Ocp-Apim-Subscription-Key.
fn secret_header(key: &str) -> bool {
    let words = words(key);
    secret(key) || words.contains("_auth_") || words.ends_with("_key_")
}

/// An option of a command, e.g. --auth or --key.
fn secret_option(key: &str) -> bool {
    let words = words(key);
    key.starts_with('-') && (secret(key) || words.ends_with("_auth_") || words.ends_with("_key_"))
}

/// A name with a password, e.g. after curl -u. Numbers are a user in docker.
fn user_login(option: &str, value: &str) -> bool {
    ["-u", "--user", "--proxy-user"].contains(&option)
        && value.split_once(':').is_some_and(|(_, password)| {
            plain(password, true) && !password.bytes().all(|b| b.is_ascii_digit())
        })
}

/// The same in one word, e.g. -ume:text or --user=me:text.
fn attached_login(word: &str) -> bool {
    let quotes = ['"', '\''];
    let word = word.trim_matches(quotes);
    let login = |option, value: &str| user_login(option, value.trim_matches(quotes));
    word.split_once('=').is_some_and(|(o, v)| login(o, v))
        || word.strip_prefix("-u").is_some_and(|v| login("-u", v))
}

fn scheme(word: &str) -> bool {
    ["bearer", "basic", "token"].contains(&word.to_ascii_lowercase().as_str())
}

/// Whether the text has more than references to variables and the name of an
/// authorization scheme. The fallback in "${NAME:-text}" is such plain text. So
/// is $NAME where no shell reads it.
fn plain(text: &str, shell: bool) -> bool {
    // Grok fills in its own templates, e.g. {{session_id}}.
    if text.starts_with("{{") && text.ends_with("}}") {
        return false;
    }
    let text = text.trim_matches(|c: char| !c.is_ascii_alphanumeric() && !"${}".contains(c));
    let text = match text.split_once(' ') {
        Some((word, rest)) if scheme(word) => rest,
        _ => text,
    };
    let mut parts = text.split('$');
    let name = |text: &str| {
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    let rest = |text: &str| text.chars().any(char::is_alphanumeric);
    rest(parts.next().unwrap_or_default())
        || parts.any(
            |part| match part.strip_prefix('{').and_then(|p| p.split_once('}')) {
                Some((inner, after)) => {
                    !name(inner.strip_suffix(":-").unwrap_or(inner)) || rest(after)
                }
                // The form of a shell, e.g. in the arguments of sh -c.
                None => !shell || !name(part) || part.bytes().any(|b| b.is_ascii_lowercase()),
            },
        )
}

/// An option with a login in the text of a command, e.g. server --token text.
fn option_login(text: &str) -> bool {
    let words: Vec<_> = text.split_whitespace().collect();
    words.iter().any(|word| attached_login(word))
        || words.windows(2).any(|pair| {
            let value = pair[1].trim_matches(['"', '\'']);
            (secret_option(pair[0])
                && !value.starts_with('-')
                && !scheme(value)
                && plain(value, true))
                || (["bearer", "basic"].contains(&pair[0].to_ascii_lowercase().as_str())
                    && plain(value, true))
                || user_login(pair[0], value)
        })
}

fn header_option(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || c == '=')
        .any(|word| word.starts_with("-H") || word == "--header" || word == "--headers")
}

/// A header in the arguments of a command, e.g. -H "X-Api-Key: text". After
/// such an option the shorter names count as well.
fn header_login(text: &str, option: bool) -> bool {
    let named = if option || header_option(text) {
        secret_header
    } else {
        secret
    };
    text.match_indices(':').any(|(at, _)| {
        let other = |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_';
        let start = text[..at].rfind(other).map_or(0, |i| i + 1);
        let value = text[at + 1..].split(['"', '\'', '\n']).next();
        let mut value = value.unwrap_or_default().split_whitespace();
        let login = value.next().filter(|word| !scheme(word)).or(value.next());
        // The name of an image has a path, e.g. example/token:latest.
        named(text[start..at].trim_start_matches("-H"))
            && !text[..start].ends_with('/')
            && login.is_some_and(|login| plain(login, true))
    })
}

/// The name of a setting with a login written in plain text.
fn literal(path: &str, value: &toml::Value, hidden: bool) -> Option<String> {
    match value {
        toml::Value::Table(data) => data.iter().find_map(|(key, value)| {
            // These values are names of variables.
            if key == "env_http_headers" {
                return None;
            }
            // Here the user chooses the names.
            let named =
                value.is_table() && matches!(path, "mcp_servers" | "model" | "model_providers");
            let hidden = !named
                && ((hidden && !points(key))
                    || secret(key)
                    || (path.ends_with("headers") && secret_header(key)));
            let path = format!("{path}{}{key}", if path.is_empty() { "" } else { "." });
            literal(&path, value, hidden)
        }),
        toml::Value::Array(list) => {
            let mut previous = "";
            list.iter().find_map(|value| {
                let hidden = hidden || secret_option(previous);
                let text = value.as_str().unwrap_or_default();
                let login = (header_option(previous) && header_login(text, true))
                    || user_login(previous, text);
                previous = text;
                let found = login.then(|| path.to_owned());
                found.or_else(|| literal(path, value, hidden))
            })
        }
        toml::Value::String(text) => {
            // Only a shell fills in $NAME. Grok knows just ${NAME}.
            let shell = ["args", "command", "helper"]
                .iter()
                .any(|end| path.ends_with(end));
            let pair = text
                .split(['?', '&', ' '])
                .filter_map(|part| part.split_once('='))
                .any(|(key, value)| (secret(key) || secret_option(key)) && plain(value, shell));
            // In an address these short names are a login, too.
            let query = text
                .split_whitespace()
                .filter(|word| word.contains("://"))
                .flat_map(|word| word.split(['?', '&']).skip(1))
                .filter_map(|part| part.split_once('='))
                .any(|(key, value)| {
                    ["key", "auth"].contains(&key.to_ascii_lowercase().as_str())
                        && plain(value, shell)
                });
            let bearer = text
                .split("Bearer ")
                .skip(1)
                .filter_map(|rest| rest.split_whitespace().next())
                .any(|token| plain(token, shell));
            // A short name without a password is only a name, e.g. git@.
            let token = |user: &str| user.len() >= 20 && plain(user, shell);
            let user = text
                .split("://")
                .skip(1)
                .filter_map(|rest| rest.split(['/', '?']).next()?.rsplit_once('@'))
                .any(|(user, _)| {
                    let (name, password) = user.split_once(':').unwrap_or((user, ""));
                    token(name) || plain(password, shell)
                });
            ((hidden && plain(text, false))
                || pair
                || query
                || bearer
                || user
                || (shell && (header_login(text, false) || option_login(text))))
            .then(|| path.to_owned())
        }
        _ => None,
    }
}

fn settings(source: &Path, server: &str) -> Result<String> {
    let path = source.join("config.toml");
    let (_, old) = table(&path)?;
    let servers = old.get("mcp_servers").and_then(toml::Value::as_table);
    ensure!(
        !servers.is_some_and(|s| s.contains_key(SERVER)),
        "Nazwa serwera MCP {SERVER} jest zarezerwowana dla Parley. Zmień ją w {}.",
        path.display()
    );
    let off = old
        .get("disabled_mcp_servers")
        .and_then(toml::Value::as_array);
    ensure!(
        !off.is_some_and(|names| names.iter().any(|n| n.as_str() == Some(SERVER))),
        "Serwer MCP {SERVER} jest wyłączony w {}. Usuń go z disabled_mcp_servers.",
        path.display()
    );
    if let Some(name) = literal("", &toml::Value::Table(old.clone()), false) {
        bail!(
            "Parley nie kopiuje danych logowania, a {} zawiera je wprost w ustawieniu {name}. Zapisz tam odwołanie do zmiennej środowiskowej, na przykład \"${{NAZWA}}\".",
            path.display()
        );
    }
    // The copy comes from the data. A comment can hold a login, too.
    let mut new = old;
    let ours: Table = toml::from_str(server)?;
    let servers = new
        .entry("mcp_servers")
        .or_insert_with(|| Table::new().into())
        .as_table_mut();
    servers
        .with_context(|| format!("Nieprawidłowe mcp_servers w {}.", path.display()))?
        .extend(ours["mcp_servers"].as_table().cloned().unwrap_or_default());
    let mut text = String::new();
    sections("", &new, &mut text);
    ensure!(
        toml::from_str::<Table>(&text).is_ok_and(|copy| copy == new),
        "Nie można zapisać kopii {}.",
        path.display()
    );
    Ok(text)
}

/// A server with our name in another file could replace ours.
fn project(source: &Path, cwd: &Path, home: &Path) -> Result<()> {
    let free = |path: PathBuf, taken: bool| -> Result<()> {
        ensure!(
            !taken,
            "Plik {} definiuje własny serwer MCP {SERVER}. Zmień jego nazwę.",
            path.display()
        );
        Ok(())
    };
    let json = |path: PathBuf| {
        let servers = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        free(
            path,
            servers.is_some_and(|v| v["mcpServers"].get(SERVER).is_some()),
        )
    };
    json(source.join("mcp.json"))?;
    for dir in cwd.ancestors().take_while(|dir| *dir != home) {
        let path = dir.join(".grok/config.toml");
        // Grok cannot use a file that this user must not read.
        if fs::File::open(&path).is_ok() {
            let (_, data) = table(&path)?;
            let servers = data.get("mcp_servers");
            free(path, servers.and_then(|s| s.get(SERVER)).is_some())?;
        }
        json(dir.join(".grok/mcp.json"))?;
        json(dir.join(".mcp.json"))?;
        if dir.join(".git").exists() {
            break;
        }
    }
    Ok(())
}

/// Point a profile entry to the personal one. Nothing is created there.
fn link(source: &Path, profile: &Path, name: &str, shared: bool) -> Result<()> {
    let (target, path) = (source.join(name), profile.join(name));
    let local = exists(&path)?;
    let ours = fs::read_link(&path).is_ok_and(|to| to == target);
    if exists(&target)?.is_none() {
        if ours {
            fs::remove_file(&path)?;
        }
        return Ok(());
    }
    let meta = match target.metadata() {
        Ok(meta) => meta,
        Err(_) if !shared => return Ok(()),
        Err(e) => {
            return Err(e).with_context(|| format!("Brak danych Groka: {}", target.display()));
        }
    };
    ensure!(
        owned(&meta) || meta.uid() == 0,
        "Dane Groka należą do innego użytkownika: {}",
        target.display()
    );
    ensure!(
        name != LOGINS
            || (meta.is_file() && owned(&meta) && meta.nlink() == 1 && meta.mode() & 0o077 == 0),
        "Plik z danymi logowania MCP musi być prywatny: chmod 600 {}",
        target.display()
    );
    match local {
        _ if ours => return Ok(()),
        Some(_) if !shared => return Ok(()),
        // Grok makes an empty one when the personal profile has none yet.
        Some(m) if m.is_dir() && fs::read_dir(&path)?.next().is_none() => fs::remove_dir(&path)?,
        Some(m)
            if m.is_file()
                && (m.len() == 0
                    || (m.len() == meta.len() && fs::read(&path)? == fs::read(&target)?)) =>
        {
            fs::remove_file(&path)?;
        }
        Some(_) => bail!(
            "Profil Groka dla Parley ma własne {name} zamiast dowiązania do {}. Przenieś potrzebne dane i usuń {}.",
            target.display(),
            path.display()
        ),
        None => {}
    }
    symlink(&target, &path).with_context(|| format!("Nie można utworzyć {}", path.display()))
}

/// A hook turned off on either side stays off.
fn disable_hooks(source: &Path, profile: &Path) -> Result<()> {
    let (theirs, ours) = (source.join(DISABLED), profile.join(DISABLED));
    if exists(&ours)?.is_none_or(|meta| meta.is_symlink()) {
        return link(source, profile, DISABLED, true);
    }
    if exists(&theirs)?.is_none() {
        return Ok(());
    }
    let own = fs::read_to_string(&ours)?;
    let mut lines: Vec<_> = own.lines().collect();
    let personal = fs::read_to_string(&theirs)?;
    for line in personal.lines() {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    let text = lines.join("\n") + "\n";
    if text.trim_end() != own.trim_end() {
        save(&ours, &text)?;
    }
    Ok(())
}

fn link_hooks(source: &Path, profile: &Path) -> Result<()> {
    let (source, profile) = (source.join("hooks"), profile.join("hooks"));
    private_dir(&profile)?;
    let mut names = vec![];
    match fs::read_dir(&source) {
        Ok(list) => {
            for entry in list {
                names.push(entry?.file_name());
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| source.display().to_string()),
    }
    for name in &names {
        let name = name.to_str().context("Nieprawidłowa nazwa pliku hooka.")?;
        ensure!(
            name != "parley.json",
            "Nazwa {} jest zarezerwowana dla Parley. Zmień ją.",
            source.join(name).display()
        );
        link(&source, &profile, name, true)?;
    }
    for entry in fs::read_dir(&profile)? {
        let path = entry?.path();
        if fs::read_link(&path)
            .is_ok_and(|to| to.parent() == Some(&source) && !names.iter().any(|n| to.ends_with(n)))
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn folders(text: &str) -> Table {
    let data: Table = toml::from_str(text).unwrap_or_default();
    let folders = data.get("folders").and_then(toml::Value::as_table);
    folders.cloned().unwrap_or_default()
}

/// Every kind of value, so that nothing gets lost on the way.
fn inline(value: &toml::Value) -> String {
    use toml::Value;
    let list = |items: Vec<String>| items.join(", ");
    match value {
        Value::String(text) => json!(text).to_string(),
        Value::Integer(n) => n.to_string(),
        Value::Float(n) => format!("{n:?}").to_lowercase(),
        Value::Boolean(b) => b.to_string(),
        Value::Datetime(at) => at.to_string(),
        Value::Array(items) => format!("[{}]", list(items.iter().map(inline).collect())),
        Value::Table(data) => format!("{{{}}}", list(data.iter().map(pair).collect())),
    }
}

fn pair((key, value): (&String, &toml::Value)) -> String {
    format!("{} = {}", json!(key), inline(value))
}

/// A section for every table, as in a file that Grok writes itself.
fn sections(path: &str, data: &Table, out: &mut String) {
    if !path.is_empty() {
        out.push_str(&format!("\n[{path}]\n"));
    }
    for entry in data.iter().filter(|(_, value)| !value.is_table()) {
        out.push_str(&format!("{}\n", pair(entry)));
    }
    for (key, value) in data {
        if let Some(data) = value.as_table() {
            let dot = if path.is_empty() { "" } else { "." };
            sections(&format!("{path}{dot}{}", json!(key)), data, out);
        }
    }
}

fn folders_text(folders: &Table) -> String {
    let mut text = String::new();
    for (path, entry) in folders {
        text.push_str(&format!("[folders.{}]\n", json!(path)));
        for entry in entry.as_table().into_iter().flatten() {
            text.push_str(&format!("{}\n", pair(entry)));
        }
        text.push('\n');
    }
    text
}

/// Decisions of the personal profile, the ones made in Parley windows and the
/// personal ones imported last time. A refusal on any side wins.
fn trust(source: &Table, local: &Table, imported: &Table) -> Table {
    let refused = |v: &toml::Value| v.get("trusted") != Some(&true.into());
    let mut out = Table::new();
    for (path, theirs) in source {
        let before = imported.get(path);
        match local.get(path) {
            // Taken back in a Parley window since the same import.
            None if before == Some(theirs) => {}
            Some(own) if before != Some(own) && refused(own) => {
                out.insert(path.clone(), own.clone());
            }
            _ => {
                out.insert(path.clone(), theirs.clone());
            }
        }
    }
    for (path, own) in local {
        if !source.contains_key(path) && imported.get(path) != Some(own) {
            out.insert(path.clone(), own.clone());
        }
    }
    out
}

struct Ready {
    home: PathBuf,
    /// Settings changed inside a Parley window have been replaced.
    replaced: bool,
    /// The personal logins of MCP servers have disappeared.
    logged_out: bool,
}

fn prepare(root: &Path, source: &Path, cwd: &Path, exe: &ExePaths) -> Result<Ready> {
    ensure!(
        !source.starts_with(root) && !root.starts_with(source),
        "GROK_HOME wskazuje na profil Parley. Uruchom parley w zwykłym terminalu."
    );
    project(source, cwd, &config::home()?)?;
    let home = root.join(monitor::path_key(source));
    private_dir(&home)?;
    // Only for the time of the refresh. The system releases it with the process.
    let lock = journal::open(&home.join(".parley.lock"), true)?;
    lock.lock()?;
    let record = home.join(RECORD);
    let mut old = Value::Null;
    if exists(&record)?.is_some() {
        let mut text = String::new();
        journal::open(&record, false)?.read_to_string(&mut text)?;
        old = serde_json::from_str(&text).unwrap_or_default();
        ensure!(
            old["source"] == json!(source),
            "Profil Groka dla Parley należy do innego katalogu: {}",
            home.display()
        );
    }
    let personal = folders(&table(&source.join("trusted_folders.toml"))?.0);
    let imported = folders(old["folders"].as_str().unwrap_or_default());
    let text = settings(source, &server(exe)?)?;
    let logins = source.join(LOGINS);
    let logged_out =
        exists(&logins)?.is_none() && fs::read_link(home.join(LOGINS)).is_ok_and(|to| to == logins);
    for name in SHARED {
        link(source, &home, name, true)?;
    }
    disable_hooks(source, &home)?;
    for name in LOOSE {
        link(source, &home, name, false)?;
    }
    link_hooks(source, &home)?;
    save(
        &home.join("hooks/parley.json"),
        &json!({"hooks":hooks::grok_handlers(exe)?}).to_string(),
    )?;
    let path = home.join("trusted_folders.toml");
    let local = folders(&table(&path)?.0);
    let merged = trust(&personal, &local, &imported);
    if merged != local {
        save(&path, &folders_text(&merged))?;
    }
    let path = home.join("config.toml");
    let fingerprint = |text: &str| monitor::path_key(Path::new(text));
    let replaced = old["config"].is_string()
        && fs::read_to_string(&path)
            .is_ok_and(|now| now != text && old["config"] != json!(fingerprint(&now)));
    save(&path, &text)?;
    let new =
        json!({"source":source,"folders":folders_text(&personal),"config":fingerprint(&text)});
    save(&record, &new.to_string())?;
    Ok(Ready {
        home,
        replaced,
        logged_out,
    })
}

pub(super) struct Launch<'a> {
    pub exe: &'a ExePaths,
    pub native: &'a str,
    pub resume: bool,
    pub private: bool,
    /// Nothing else prevents the background helper.
    pub wake: bool,
}

/// An administrator can forbid turns after work in the background. Nothing in
/// this process can change that.
fn never_wakes(dirs: &[&Path]) -> bool {
    dirs.iter().any(|dir| {
        table(&dir.join("requirements.toml")).is_ok_and(|(_, data)| {
            let wake = data.get("features").and_then(|f| f.get("auto_wake"));
            wake.and_then(toml::Value::as_bool) == Some(false)
        })
    })
}

/// Prepare the profile and the arguments of one window.
pub(super) fn attach(cmd: &mut Command, cli: &[String], launch: &Launch) -> Result<()> {
    grok::version()?;
    // Without the slash that joining an empty rest leaves at the end.
    let source: PathBuf = grok::catalog::source()?.components().collect();
    let set = |own: &str, outer: &str| match std::env::var_os(own) {
        Some(value) => value == "1",
        None => std::env::var_os(outer).is_some(),
    };
    let home_set = set("PARLEY_GROK_HOME_SET", "GROK_HOME");
    let auth_set = set("PARLEY_GROK_AUTH_SET", "GROK_AUTH_PATH");
    let auth = std::env::var_os(AUTH)
        .or_else(|| std::env::var_os("GROK_AUTH_PATH"))
        .map_or_else(|| source.join("auth.json"), PathBuf::from);
    // Everything that Parley starts later needs the plain form.
    let auth = match (auth.parent().map(Path::canonicalize), auth.file_name()) {
        (Some(Ok(dir)), Some(name)) if auth.is_absolute() => dir.join(name),
        _ => auth,
    };
    ensure!(
        auth.is_absolute()
            && !auth.to_string_lossy().contains("${")
            && !auth
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "GROK_AUTH_PATH musi być pełną ścieżką do istniejącego katalogu."
    );
    let root = session::private_dir(grok::BACKEND)?.canonicalize()?;
    let cwd = std::env::current_dir()?.canonicalize()?;
    let ready = prepare(&root, &source, &cwd, launch.exe)?;
    if ready.replaced {
        eprintln!(
            "Parley · Twoje ustawienia z {} zastąpiły zmiany zapisane wcześniej w oknie Parley. Trwałe zmiany zapisuj tam.",
            source.join("config.toml").display()
        );
    }
    if ready.logged_out {
        eprintln!(
            "Parley · Zniknął plik {} z danymi logowania serwerów MCP. Jeśli to nie było wylogowanie, przywróć go lub zaloguj serwery w zwykłym Groku.",
            source.join(LOGINS).display()
        );
    }
    let flag = |set: bool| if set { "1" } else { "0" };
    cmd.env(MANAGER, "1")
        .env(SOURCE, &source)
        .env(AUTH, &auth)
        .env("PARLEY_GROK_HOME_SET", flag(home_set))
        .env("PARLEY_GROK_AUTH_SET", flag(auth_set))
        .env("GROK_HOME", &ready.home)
        .env("GROK_AUTH_PATH", &auth)
        // Hooks and MCP must descend from this very window.
        .env("GROK_SHARED_DAEMON", "0")
        .env("GROK_DISABLE_AUTOUPDATER", "1");
    cmd.arg(if launch.resume { "-r" } else { "-s" })
        .arg(launch.native);
    if !cli.iter().any(|a| a == "--no-auto-update") {
        cmd.arg("--no-auto-update");
    }
    let never = never_wakes(&[&source, Path::new("/etc/grok")]);
    let helper = wake::grok_helper(launch.exe).filter(|_| launch.wake && !never);
    cmd.env_remove(WAKE);
    if let Some(helper) = &helper {
        cmd.arg("--allow").arg(format!("Bash({helper} *)"));
        // The user can have it off in the settings. Only this window needs it.
        cmd.env(WAKE, "1").env("GROK_AUTO_WAKE", "1");
    } else if !launch.private {
        let reason = if never {
            "Administrator wyłączył automatyczne tury Groka"
        } else {
            "Grok nie może uruchomić polecenia czekającego w tle"
        };
        eprintln!(
            "Parley · {reason}, więc zarządca nie obudzi się sam. Gdy agenci skończą, napisz do niego."
        );
    }
    Ok(())
}

#[cfg(test)]
mod grok_profile {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::PermissionsExt;

    struct Fixture {
        dir: tempfile::TempDir,
        root: PathBuf,
        source: PathBuf,
        cwd: PathBuf,
        exe: ExePaths,
    }

    const PERSONAL: &str = "# mine\n[cli]\ntheme = \"dark $1\"\n\n[mcp_servers.linear]\ncommand = \"npx\"\n[mcp_servers.linear.env]\nLINEAR_API_KEY = \"${LINEAR_API_KEY}\"\n\n[permission]\ndeny = [\"Bash(rm *)\"]";

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path().canonicalize().unwrap();
            let [root, source, cwd] = ["state", "my grok", "project"].map(|n| base.join(n));
            for path in [&root, &source, &cwd] {
                private_dir(path).unwrap();
            }
            let f = Self {
                exe: ExePaths::from_stable(base.join("bin dir/parley")),
                dir,
                root,
                source,
                cwd,
            };
            f.personal("config.toml", PERSONAL);
            f
        }

        fn personal(&self, name: &str, text: &str) {
            let path = self.source.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }

        fn ready(&self) -> Result<Ready> {
            prepare(&self.root, &self.source, &self.cwd, &self.exe)
        }

        fn refused(&self, text: &str) {
            let e = self.ready().err().expect(text).to_string();
            assert!(e.contains(text), "{e}");
        }

        /// Everything under a directory, without following links.
        fn tree(dir: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
            let mut out = BTreeMap::new();
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = path.symlink_metadata().unwrap();
                if meta.is_dir() {
                    out.extend(Self::tree(&path));
                }
                let data = if meta.is_file() {
                    fs::read(&path).unwrap()
                } else {
                    vec![]
                };
                out.insert(path, (meta.mode(), data));
            }
            out
        }
    }

    fn expand(text: &str, env: &BTreeMap<&str, &str>) -> BTreeMap<String, String> {
        let data: Table = toml::from_str(text).unwrap();
        let vars = data["mcp_servers"][SERVER]["env"].as_table().unwrap();
        vars.iter()
            .map(|(name, value)| {
                let inner = value.as_str().unwrap().strip_prefix("${").unwrap();
                let inner = inner.strip_suffix('}').unwrap();
                let (key, default) = inner.split_once(":-").unwrap_or((inner, "${missing}"));
                (name.clone(), env.get(key).unwrap_or(&default).to_string())
            })
            .collect()
    }

    #[test]
    fn two_windows_share_one_static_profile() {
        let f = Fixture::new();
        f.personal("skills/mine/SKILL.md", "skill");
        f.personal(
            "sessions/p/permission.toml",
            "deny = [\"Bash(git push *)\"]",
        );
        f.personal("hooks/own.json", "{}");
        f.personal("auth.json", "LOGIN");
        let before = Fixture::tree(&f.source);
        let first = f.ready().unwrap();
        let made = Fixture::tree(&first.home);
        // A lock left behind by a dead process does not block anybody.
        assert!(first.home.join(".parley.lock").exists());
        let second = f.ready().unwrap();
        assert!(second.home == first.home && !second.replaced);
        assert_eq!(Fixture::tree(&first.home), made);
        assert_eq!(Fixture::tree(&f.source), before);

        let home = &first.home;
        assert_eq!(home.metadata().unwrap().mode() & 0o777, 0o700);
        for name in ["config.toml", "hooks/parley.json", RECORD] {
            let mode = home.join(name).symlink_metadata().unwrap().mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
        for name in ["skills", "sessions", "hooks/own.json"] {
            assert_eq!(fs::read_link(home.join(name)).unwrap(), f.source.join(name));
        }
        let denied = fs::read_to_string(home.join("sessions/p/permission.toml")).unwrap();
        assert!(denied.contains("git push"));
        // The login stays where it is, and nothing invents missing entries.
        assert!(made.values().all(|(_, data)| data != b"LOGIN"));
        assert!(!home.join("auth.json").exists() && !f.source.join("memory").exists());

        let text = fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(!text.contains("# mine"));
        let data: Table = toml::from_str(&text).unwrap();
        let personal: Table = toml::from_str(PERSONAL).unwrap();
        assert_eq!(data["cli"], personal["cli"]);
        assert_eq!(data["permission"], personal["permission"]);
        assert_eq!(
            data["mcp_servers"]["linear"],
            personal["mcp_servers"]["linear"]
        );
        let server = &data["mcp_servers"][SERVER];
        assert!(!text.contains("PARLEY_WORKER") && !text.contains("PARLEY_GROK_NATIVE"));
        assert!(format!("{:?}", server["args"]).contains("--coordinator"));
        let window = |run: &'static str, pane: &'static str| {
            let env = BTreeMap::from([
                ("PARLEY_RUN", run),
                ("TMUX_PANE", pane),
                (SOURCE, "/my grok/$1"),
                (AUTH, "/my grok/auth.json"),
            ]);
            expand(&text, &env)
        };
        let (a, b) = (window("one", "%1"), window("two", "%2"));
        assert!(a["PARLEY_RUN"] == "one" && a["TMUX_PANE"] == "%1");
        assert!(b["PARLEY_RUN"] == "two" && b["TMUX_PANE"] == "%2");
        assert_eq!(a["GROK_HOME"], "/my grok/$1");
        assert_eq!(a["PARLEY_PRIVATE"], "");
        // Two original homes never mix.
        let other = f.dir.path().canonicalize().unwrap().join("other");
        private_dir(&other).unwrap();
        let other = prepare(&f.root, &other, &f.cwd, &f.exe).unwrap();
        assert!(other.home != first.home);
    }

    #[test]
    fn unsafe_settings_are_refused_without_their_values() {
        let f = Fixture::new();
        for (text, reason) in [
            (
                "[mcp_servers.parley_team]\ncommand = \"x\"",
                "zarezerwowana",
            ),
            ("disabled_mcp_servers = [\"parley_team\"]", "wyłączony"),
            ("mcp_servers = 1", "Nieprawidłowe mcp_servers"),
            (
                "[mcp_servers.a.env]\nA_TOKEN = \"CANARY\"",
                "mcp_servers.a.env.A_TOKEN",
            ),
            (
                "[mcp_servers.a.headers]\nAuthorization = \"Bearer CANARY\"",
                "Authorization",
            ),
            (
                "[mcp_servers.a]\nargs = [\"--api-key\", \"CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nurl = \"https://x/?token=CANARY\"",
                "mcp_servers.a.url",
            ),
            (
                "[mcp_servers.a]\nurl = \"https://me:CANARY@x/\"",
                "mcp_servers.a.url",
            ),
            // The fallback of a reference is as plain as any other text.
            (
                "[mcp_servers.a.headers]\nAuthorization = \"Bearer ${X:-CANARY}\"",
                "Authorization",
            ),
            (
                "[mcp_servers.a]\nargs = [\"--api-key\", \"${X:-CANARY}\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nurl = \"https://x/?token=${X:-CANARY}\"",
                "mcp_servers.a.url",
            ),
            (
                "[mcp_servers.a.env]\nA_TOKEN = \"CANARY$1\"",
                "mcp_servers.a.env.A_TOKEN",
            ),
            (
                "[model.a]\nextra_headers = { \"X-Auth\" = \"CANARY\" }",
                "model.a.extra_headers.X-Auth",
            ),
            (
                "[mcp_servers.a.env.credentials]\nvalue = \"CANARY\"",
                "mcp_servers.a.env.credentials.value",
            ),
            (
                "[mcp_servers.a]\nurl = \"https://x/?token=$CANARY\"",
                "mcp_servers.a.url",
            ),
            (
                "[mcp_servers.a]\nurl = \"https://CANARY0123456789abcdef@x/\"",
                "mcp_servers.a.url",
            ),
            (
                "[mcp_servers.a]\nargs = [\"--header\", \"Authorization: basic CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-c\", \"curl -H 'X-Api-Key:CANARY' x\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"--header\", \"X-Auth: CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"--header=X-Auth: CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-c\", \"curl -H 'X-Auth: CANARY' x\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-c\", \"server --token CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\ncommand = \"server --api-key 'CANARY' -v\"",
                "mcp_servers.a.command",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-HAuthorization: Basic CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-HApi-Key: CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"--auth\", \"bearer CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"--key=CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-u\", \"me:CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-c\", \"curl -u me:CANARY https://x\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-c\", \"curl https://x/ https://me:CANARY@y/\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-ume:CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"--user=me:CANARY\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nargs = [\"-c\", \"curl --user='me:CANARY' https://x\"]",
                "mcp_servers.a.args",
            ),
            (
                "[mcp_servers.a]\nurl = \"https://x/?key=CANARY\"",
                "mcp_servers.a.url",
            ),
            (
                "[mcp_servers.a]\nurl = \"https://x/?a=b&auth=CANARY\"",
                "mcp_servers.a.url",
            ),
            ("[models]\napi_key = \"CANARY\"", "models.api_key"),
            // No shell reads this one, so the sign belongs to the password.
            ("[a]\ndbPassword = \"$CANARY\"", "a.dbPassword"),
            ("broken = CANARY", "Nieprawidłowy plik TOML"),
        ] {
            f.personal("config.toml", text);
            f.refused(reason);
            let e = format!("{:#}", f.ready().err().unwrap());
            assert!(!e.contains("CANARY"), "{e}");
        }
        for text in [
            "[models]\napi_key_env = \"X_KEY\"\nmax_tokens = 5\ntoken_file = \"/x\"\ntokenizer = \"x\"\nauthorization_mode = \"x\"",
            "[mcp_servers.a]\nbearer_token_env_var = \"X\"\nargs = [\"--token\", \"${X}\"]",
            "[mcp_servers.a.headers]\nAuthorization = \"Bearer ${X}\"\nX-Team = \"${A}:${B:-}\"\nAccept = \"text/plain\"\nx-mcp-session-id = \"{{session_id}}\"",
            "[mcp_servers.a]\ncommand = \"sh\"\nargs = [\"-c\", \"run --token=$X\"]",
            "[mcp_servers.a]\nheaders = { Origin = \"https://x\", X-Title = \"x\", anthropic-beta = \"x\", X-Team = \"x\" }",
            "[model.a]\nenv_http_headers = { Authorization = \"X_TOKEN\" }",
            "[auth]\ncredential_helper = \"x\"\napi_key_source = \"x\"\nsecret_store = \"x\"\ntoken_type = \"x\"",
            "[mcp_servers.secret]\ncommand = \"docker\"\nurl = \"ssh://git@x/y\"\nargs = [\"run\", \"x/token:latest\", \"Authorization: Bearer ${X}\", \"-c\", \"curl -H 'X-Api-Key: $X' x\"]",
            "[mcp_servers.a]\ncommand = \"sh\"\nargs = [\"-c\", \"server --token $X --token-file /x --token --verbose\", \"--header\", \"X-Auth: ${X}\", \"sort_key: name\"]",
            "[mcp_servers.a]\ncommand = \"docker\"\nargs = [\"run\", \"-u\", \"1000:1000\", \"--auth\", \"${X}\", \"--auth-timeout\", \"60\"]",
            "[mcp_servers.a]\nurl = \"https://x/?key=${X}&sort=key\"\nargs = [\"-u1000:1000\", \"--user=1000:1000\", \"-u${A}:${B}\", \"sort?key=name\"]",
            "mcp_servers = { a = { command = \"x\" } }",
            "[model.a]\nheaders = { X-Request-Tags = \"team=example,env=prod\" }\n[auth]\ntoken_header = \"xai\"",
            "",
        ] {
            f.personal("config.toml", text);
            f.ready().unwrap();
        }
        // Only data reach the copy, in an unchanged form.
        let text = "# api_key = \"CANARY\"\nx = 1.5\nat = 2026-01-02T03:04:05Z\nlist = [{ a = 1 }, { b = \"ż\" }]\n[ui]\ntheme = \"x\" # CANARY\n[mcp_servers.\"a.b\"]\ncommand = \"${X}\"\n";
        f.personal("config.toml", text);
        let copy = fs::read_to_string(f.ready().unwrap().home.join("config.toml")).unwrap();
        assert!(!copy.contains("CANARY"), "{copy}");
        let mut copy: Table = toml::from_str(&copy).unwrap();
        let servers = copy["mcp_servers"].as_table_mut().unwrap();
        assert!(servers.remove(SERVER).is_some());
        assert_eq!(copy, toml::from_str::<Table>(text).unwrap());
        fs::create_dir(f.cwd.join(".grok")).unwrap();
        let own = f.cwd.join(".grok/config.toml");
        fs::write(&own, "[mcp_servers.parley_team]\ncommand = \"x\"").unwrap();
        f.refused(".grok/config.toml definiuje");
        fs::remove_file(own).unwrap();
        for path in [f.cwd.join(".grok/mcp.json"), f.source.join("mcp.json")] {
            fs::write(&path, r#"{"mcpServers":{"parley_team":{}}}"#).unwrap();
            f.refused("mcp.json definiuje");
            fs::remove_file(path).unwrap();
        }
        // What lies above the home directory is not a project.
        let above = f.source.parent().unwrap().join(".mcp.json");
        fs::write(&above, r#"{"mcpServers":{"parley_team":{}}}"#).unwrap();
        f.refused("mcp.json definiuje");
        project(&f.source, &f.cwd, above.parent().unwrap()).unwrap();
        fs::remove_file(above).unwrap();
        f.personal("hooks/parley.json", "{}");
        f.refused("zarezerwowana");
        fs::remove_file(f.source.join("hooks/parley.json")).unwrap();
        f.ready().unwrap();
        // The profile itself is never an original.
        let home = f.ready().unwrap().home;
        assert!(prepare(&f.root, &home, &f.cwd, &f.exe).is_err());
    }

    #[test]
    fn credentials_stay_behind_a_checked_link() {
        let f = Fixture::new();
        f.personal("mcp_credentials.json", "{\"oauth\":1}");
        let home = f.ready().unwrap().home;
        let (link, original) = (
            home.join("mcp_credentials.json"),
            f.source.join("mcp_credentials.json"),
        );
        assert_eq!(fs::read_link(&link).unwrap(), original);
        // Grok has replaced the link with a new login.
        fs::remove_file(&link).unwrap();
        fs::write(&link, "{\"oauth\":2}").unwrap();
        f.refused("mcp_credentials.json");
        assert_eq!(fs::read_to_string(&original).unwrap(), "{\"oauth\":1}");
        assert_eq!(fs::read_to_string(&link).unwrap(), "{\"oauth\":2}");
        fs::remove_file(&link).unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(0o644)).unwrap();
        f.refused("chmod 600");
        fs::remove_file(&original).unwrap();
        symlink("/nonexistent/store", &original).unwrap();
        f.refused("Brak danych");
        fs::remove_file(&original).unwrap();
        assert!(!f.ready().unwrap().logged_out);
        assert!(exists(&link).unwrap().is_none());
        // The user has to know that the logins are gone, but only once.
        f.personal("mcp_credentials.json", "{}");
        f.ready().unwrap();
        fs::remove_file(&original).unwrap();
        assert!(f.ready().unwrap().logged_out);
        assert!(!f.ready().unwrap().logged_out);
    }

    #[test]
    fn disabled_hooks_stay_disabled_on_both_sides() {
        let f = Fixture::new();
        let home = f.ready().unwrap().home;
        let (ours, theirs) = (home.join(DISABLED), f.source.join(DISABLED));
        // Grok has saved a choice made in a Parley window.
        fs::write(&ours, "global/a\n").unwrap();
        f.ready().unwrap();
        assert_eq!(fs::read_to_string(&ours).unwrap(), "global/a\n");
        f.personal(DISABLED, "global/b\nglobal/a\n");
        for _ in 0..2 {
            f.ready().unwrap();
            assert_eq!(fs::read_to_string(&ours).unwrap(), "global/a\nglobal/b\n");
        }
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "global/b\nglobal/a\n");
        fs::remove_file(&ours).unwrap();
        f.ready().unwrap();
        assert_eq!(fs::read_link(&ours).unwrap(), theirs);
    }

    #[test]
    fn administrator_can_forbid_automatic_turns() {
        let f = Fixture::new();
        let never = || never_wakes(&[&f.cwd, &f.source]);
        assert!(!never());
        for (text, expected) in [
            ("[features]\nauto_wake = true", false),
            ("[features]\nauto_wake = false", true),
            ("[features]\ndashboard = false", false),
        ] {
            f.personal("requirements.toml", text);
            assert_eq!(never(), expected, "{text}");
        }
    }

    /// The real launch up to the start of Grok, and the record of its rights.
    #[test]
    fn launch_allows_the_helper_before_any_hook_has_run() {
        const TEST: &str =
            "team::launcher::grok::grok_profile::launch_allows_the_helper_before_any_hook_has_run";
        const ROLE: &str = "TEST_PARLEY_GROK_LAUNCH";
        match std::env::var(ROLE).as_deref() {
            Ok("launch") => {
                let args = ["--permission-mode", "acceptEdits"].map(String::from);
                let e = crate::team::launcher::launch(grok::BACKEND, &args, None, false);
                panic!("{e:?}");
            }
            Ok("mode") => {
                let id = std::env::var("PARLEY_RUN").unwrap();
                let rights = || {
                    let mut access = access::Access::current(grok::BACKEND);
                    let _ = access.grok_refresh(&id);
                    (access.check().is_ok(), access.grok_shell())
                };
                let report = |mode: &str| access::Access::grok_observe(&id, mode).is_ok();
                assert_eq!(rights(), (false, false));
                assert!(report("default"));
                assert_eq!(rights(), (true, true));
                // Nobody starts an agent under the rights from before a failure.
                assert!(!report("unheard-of"));
                assert_eq!(rights(), (false, false));
                assert!(report("plan"));
                assert_eq!(rights(), (true, false));
                // The server starts in any directory without some variables.
                let out = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", TEST])
                    .env(ROLE, "server")
                    .env_remove("FIXTURE_USER")
                    .env_remove("GROK_AUTO_WAKE")
                    .current_dir("/")
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{out:?}");
                return;
            }
            Ok("server") => {
                let id = std::env::var("PARLEY_RUN").unwrap();
                let route = route::current().unwrap().unwrap();
                assert_eq!(window(&route).unwrap(), id);
                assert_eq!(std::env::current_dir().unwrap(), route.cwd);
                // What Grok left out comes back, except for its own settings.
                assert_eq!(std::env::var("FIXTURE_USER").unwrap(), "a=${B} \nc");
                assert!(std::env::var_os("GROK_AUTO_WAKE").is_none());
                for name in ["PARLEY_RUN", "PARLEY_PROJECT"] {
                    let right = std::env::var_os(name).unwrap();
                    unsafe { std::env::set_var(name, "/") };
                    assert!(window(&route).is_err(), "{name}");
                    unsafe { std::env::set_var(name, right) };
                }
                return;
            }
            _ => {}
        }
        let f = Fixture::new();
        let home = f.source.parent().unwrap();
        let bin = home.join("bin");
        fs::create_dir(&bin).unwrap();
        let fake = bin.join("grok");
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 'grok 2.0.31 [unified]'; exit; }}\nprintf '%s\\n' \"$@\" > args\n/usr/bin/env > env\n{ROLE}=mode exec '{}' --exact {TEST}\n",
            std::env::current_exe().unwrap().display()
        );
        fs::write(&fake, script).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
        // Without a terminal there is no window to manage.
        let (mut master, mut slave) = (-1, -1);
        let null = std::ptr::null_mut();
        let ok = unsafe {
            libc::openpty(&mut master, &mut slave, null, null.cast(), null.cast()) == 0
                && libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC) == 0
        };
        assert!(ok);
        let (_master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .current_dir(&f.cwd)
            .env_clear()
            .envs(monitor::test_env())
            .env("HOME", home)
            .env("PATH", &bin)
            .env("GROK_HOME", &f.source)
            .env("GROK_AUTO_WAKE", "0")
            .env("GROK_AUTH_PATH", f.source.join("../my grok/auth.json"))
            .env("FIXTURE_USER", "a=${B} \nc")
            .env(ROLE, "launch")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let args = fs::read_to_string(f.cwd.join("args")).unwrap();
        assert!(args.contains("--allow\nBash("), "{args}");
        assert!(args.contains(" team wake-grok *)"), "{args}");
        let env = fs::read_to_string(f.cwd.join("env")).unwrap();
        for line in ["GROK_AUTO_WAKE=1", "PARLEY_GROK_WAKE=1"] {
            assert!(env.lines().any(|l| l == line), "{env}");
        }
        let auth = format!("GROK_AUTH_PATH={}", f.source.join("auth.json").display());
        assert!(env.lines().any(|l| l == auth), "{env}");
    }

    #[test]
    fn local_state_never_hides_personal_data() {
        let f = Fixture::new();
        let home = f.ready().unwrap().home;
        // Grok has made its own stores before the personal ones existed.
        fs::create_dir(home.join("memory")).unwrap();
        fs::create_dir(home.join("rules")).unwrap();
        fs::write(home.join("rules/a.md"), "local").unwrap();
        fs::write(home.join("pager.toml"), "local").unwrap();
        fs::write(home.join("hooks-paths"), "").unwrap();
        f.personal("hooks-paths", "/mine");
        f.personal("memory/a.md", "mine");
        f.personal("pager.toml", "mine");
        f.ready().unwrap();
        assert!(home.join("memory/a.md").exists());
        assert!(home.join("hooks-paths").is_symlink());
        assert_eq!(
            fs::read_to_string(home.join("pager.toml")).unwrap(),
            "local"
        );
        f.personal("rules/b.md", "mine");
        f.refused("rules");
        assert!(home.join("rules/a.md").exists());
        fs::remove_dir_all(home.join("rules")).unwrap();
        f.personal("hooks/gone.json", "{}");
        f.ready().unwrap();
        fs::remove_file(f.source.join("hooks/gone.json")).unwrap();
        f.ready().unwrap();
        assert!(exists(&home.join("hooks/gone.json")).unwrap().is_none());
        // Settings changed in the window are replaced, but not silently.
        fs::write(home.join("config.toml"), "[cli]\ntheme = \"x\"").unwrap();
        assert!(f.ready().unwrap().replaced);
        assert!(!f.ready().unwrap().replaced);
        f.personal("config.toml", "[cli]\ntheme = \"new\"");
        assert!(!f.ready().unwrap().replaced);
    }

    #[test]
    fn trust_follows_every_refusal() {
        let f = Fixture::new();
        // A time and a list are not JSON, but must survive every refresh.
        let text = |list: &[(&str, bool, u64)]| -> String {
            list.iter()
                .map(|(path, trusted, at)| {
                    format!(
                        "[folders.\"{path}\"]\ntrusted = {trusted}\nat = 2027-01-01T10:00:0{at}Z\nby = [\"a\", {{ n = 1.0 }}]\n"
                    )
                })
                .collect()
        };
        let sample = folders(&text(&[("/a", true, 1)]));
        assert!(sample["/a"]["at"].is_datetime());
        assert_eq!(folders(&folders_text(&sample)), sample);
        f.personal(
            "trusted_folders.toml",
            &text(&[("/a b", true, 1), ("/b", true, 1)]),
        );
        let home = f.ready().unwrap().home;
        let path = home.join("trusted_folders.toml");
        let now = || folders(&fs::read_to_string(&path).unwrap());
        assert_eq!(now().len(), 2);
        // In the window: a grant, a refusal and a withdrawn grant.
        fs::write(&path, text(&[("/b", false, 2), ("/c", true, 2)])).unwrap();
        f.ready().unwrap();
        assert!(now()["/b"]["trusted"] == false.into() && now()["/c"]["trusted"] == true.into());
        assert!(!now().contains_key("/a b"));
        // The original withdraws one grant and refuses another.
        f.personal(
            "trusted_folders.toml",
            &text(&[("/c", false, 3), ("/d", true, 3)]),
        );
        f.ready().unwrap();
        assert!(now()["/c"]["trusted"] == false.into() && now()["/d"]["trusted"] == true.into());
        assert!(now()["/b"]["trusted"] == false.into());
        f.personal("trusted_folders.toml", "");
        f.ready().unwrap();
        assert!(!now().contains_key("/d"));
    }

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn arguments_keep_the_session_with_parley() {
        for text in [
            "",
            "fix models",
            "-m grok-4.7 agent-name",
            "--rules -p",
            "-- -p models",
            // `check` refuses these, so they must not go around it.
            "-r models",
            "--worktree mcp",
            "-m x --fork agent",
            "-c models",
            "--continue mcp",
            "--fork-session agent",
            "--restore-code models",
        ] {
            assert!(interactive(&args(text)), "{text}");
        }
        for text in [
            "-p hi",
            "--single=hi",
            "models",
            "agent stdio",
            "-m x mcp list",
            "sessions --resume x",
            "-h",
            "--output-format json",
            "--version",
        ] {
            assert!(!interactive(&args(text)), "{text}");
        }
        for text in [
            "-s x",
            "-sx",
            "--resume",
            "-c",
            "--fork=x",
            "--cwd /x",
            "-w",
            "--leader",
            "--leader-socket=/x",
            "-m x --session-id y",
            "--fork-session",
            "--resume models",
        ] {
            assert!(check(&args(text)).is_err(), "{text}");
        }
        for profile in [
            "workspace",
            "read-only",
            "strict",
            "minimal",
            "enabled",
            "mine",
        ] {
            let e = check(&args(&format!("--sandbox {profile}"))).unwrap_err();
            assert!(e.to_string().contains("parley-team-"), "{e}");
        }
        for text in [
            "--sandbox disabled",
            "--sandbox=off --rules --cwd",
            "--sandbox off -- -c",
        ] {
            check(&args(text)).unwrap();
        }
        let f = Fixture::new();
        let profile = |flag: Option<&str>, env: Option<&str>| {
            configured_sandbox(&f.source, &f.cwd, [flag, env])
                .unwrap()
                .unwrap_or_default()
        };
        assert_eq!(profile(None, None), "");
        let set = |name: &str, profile: &str| {
            f.personal(name, &format!("[sandbox]\nprofile = \"{profile}\""));
        };
        set("managed_config.toml", "default");
        assert_eq!(profile(None, None), "default");
        set("config.toml", "own");
        assert_eq!(profile(Some(""), None), "own");
        assert_eq!(profile(None, Some("env")), "env");
        assert_eq!(profile(Some("flag"), Some("env")), "flag");
        set("requirements.toml", "pinned");
        assert_eq!(profile(Some("flag"), Some("env")), "pinned");
    }

    #[test]
    fn server_reads_only_expanded_variables() {
        const TEST: &str =
            "team::launcher::grok::grok_profile::server_reads_only_expanded_variables";
        if std::env::var_os("TEST_PARLEY_GROK_ENV").is_some() {
            server_env().unwrap();
            assert!(std::env::var_os("PARLEY_PRIVATE").is_none());
            assert!(std::env::var_os("TMUX").is_none());
            assert_eq!(std::env::var("PARLEY_RUN").unwrap(), "team $1");
            return;
        }
        let run = |name: &str, value: &str| {
            let out = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST])
                .env("TEST_PARLEY_GROK_ENV", "1")
                .env("PARLEY_RUN", "team $1")
                .env("PARLEY_PRIVATE", "")
                .env("TMUX", "")
                .env(MANAGER, "1")
                .env(name, value)
                .output()
                .unwrap();
            out.status.success()
        };
        assert!(run("TERM", "xterm"));
        assert!(!run("GROK_HOME", "${PARLEY_GROK_SOURCE}"));
        assert!(!run(MANAGER, ""));
    }
}
