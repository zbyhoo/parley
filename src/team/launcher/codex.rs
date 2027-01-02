//! Interactive Codex only. Never promote a project's (possibly untrusted)
//! configuration to a command-line override.
use super::mcp;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const LEGACY: &str = "The separate parley skill (PARLEY_SELF, PARLEY_DIR) describes a legacy messaging mode. Ignore it here. Its session check says nothing about parley_team.";

pub(super) fn takes_value(arg: &str) -> bool {
    matches!(arg, "-p" | "--profile" | "-c" | "--config" | "-C" | "--cd")
        || matches!(
            arg,
            "-m" | "--model" | "-i" | "--image" | "-s" | "--sandbox"
        )
        || matches!(
            arg,
            "-a" | "--ask-for-approval" | "--enable" | "--disable" | "--add-dir"
        )
        || matches!(
            arg,
            "--remote" | "--remote-auth-token-env" | "--env" | "--local-provider"
        )
}

// A queued message is only meaningful in a TUI. Check the command before
// Parley inserts its own flags. In particular, -p is a profile, not print,
// and its value can itself be the name of a command (e.g. "review").
pub(super) fn interactive(opts: &[String]) -> bool {
    let mut args = opts.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if takes_value(arg) {
            args.next();
            continue;
        }
        match arg {
            "exec" | "e" | "review" | "queue" | "exec-server" | "app-server" | "mcp-server" => {
                return false;
            }
            "login" | "logout" | "mcp" | "plugin" | "remote-control" | "app" | "completion" => {
                return false;
            }
            "update" | "doctor" | "sandbox" | "debug" | "features" | "help" | "apply" | "cloud" => {
                return false;
            }
            "archive" | "delete" | "migrate-rollouts" | "migrate-nfs-db" | "unarchive" => {
                return false;
            }
            "tcp-tunnel" | "execpolicy" | "git-credential" | "responses-api-proxy" => return false,
            _ => {}
        }
    }
    true
}

/// Whether the options or the configuration turn off the hooks of Codex. Hooks
/// that wait for approval show up as a missing first hook instead.
pub(super) fn hooks_off(opts: &[String]) -> bool {
    hooks_off_in(opts, |profile| {
        crate::team::config::local_codex_settings(profile)
            .map_or([None; 2], |s| [s.hooks, s.codex_hooks])
    })
}

fn hooks_off_in(opts: &[String], saved: impl Fn(Option<&str>) -> [Option<bool>; 2]) -> bool {
    // The older name only counts when nothing sets the current one.
    const NAMES: [&str; 2] = ["hooks", "codex_hooks"];
    let mut profile = None;
    let (mut config, mut enabled, mut disabled) = ([None; 2], [false; 2], [false; 2]);
    let mut args = opts.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, value),
            _ if takes_value(arg) => (arg, args.next().unwrap_or_default()),
            _ if arg.starts_with("-c") || arg.starts_with("-p") => {
                (&arg[..2], arg[2..].trim_start_matches('='))
            }
            _ => continue,
        };
        let table = || toml::from_str::<toml::Table>(value).ok();
        match flag {
            "-p" | "--profile" => profile = Some(value),
            "-c" | "--config" => {
                if let Some(features) = table().as_ref().and_then(|t| t.get("features")) {
                    for (name, config) in NAMES.iter().zip(&mut config) {
                        let set = features.get(name).and_then(toml::Value::as_bool);
                        *config = set.or(*config);
                    }
                }
            }
            "--enable" | "--disable" => {
                if let Some(i) = NAMES.iter().position(|name| *name == value) {
                    let list = if flag == "--enable" {
                        &mut enabled
                    } else {
                        &mut disabled
                    };
                    list[i] = true;
                }
            }
            _ => {}
        }
    }
    let saved = saved(profile);
    // --disable wins over --enable in any order, and both over -c.
    let state = |i: usize| {
        if disabled[i] {
            Some(false)
        } else if enabled[i] {
            Some(true)
        } else {
            config[i].or(saved[i])
        }
    };
    state(0).or(state(1)) == Some(false)
}

#[test]
fn hooks_follow_the_precedence_of_codex() {
    // Checked against `codex features list` 0.180.
    let none = [None, None];
    let (on, off) = (Some(true), Some(false));
    for (args, saved, expected) in [
        ("", none, false),
        ("", [off, on], true),
        ("", [on, off], false),
        ("", [None, off], true),
        ("--enable hooks", [off, None], false),
        ("--enable hooks", [None, off], false),
        ("--disable codex_hooks", none, true),
        ("--disable=codex_hooks", none, true),
        ("--disable codex_hooks", [on, None], false),
        ("--disable hooks", [on, None], true),
        ("--disable hooks --enable hooks", none, true),
        ("--disable hooks -c features.hooks=true", none, true),
        ("--disable web_search", none, false),
        ("-c features.codex_hooks=false", none, true),
        ("-cfeatures.hooks=false", none, true),
        ("--config=features={hooks=false}", none, true),
        ("-c features.hooks=true", [off, None], false),
        ("-c model=\"x\" --search", none, false),
        ("-m --disable hooks", none, false),
    ] {
        let opts: Vec<_> = args.split_whitespace().map(str::to_owned).collect();
        assert_eq!(hooks_off_in(&opts, |_| saved), expected, "{args} {saved:?}");
    }
    let opts = ["-p", "work"].map(str::to_owned);
    assert!(hooks_off_in(&opts, |p| [Some(p != Some("work")), None]));
}

// Accept simple TOML strings only. Leave more complex syntax to Codex.
fn string(value: &str) -> Option<String> {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('\'') {
        let (s, tail) = rest.split_once('\'')?;
        return matches!(tail.trim().chars().next(), None | Some('#')).then(|| s.to_owned());
    }
    let mut de = serde_json::Deserializer::from_str(value).into_iter::<String>();
    let s = de.next()?.ok()?;
    matches!(
        value[de.byte_offset()..].trim().chars().next(),
        None | Some('#')
    )
    .then_some(s)
}

// JSON quotes C0 controls, but TOML also requires DEL to be escaped.
pub(super) fn quote(text: &str) -> String {
    serde_json::Value::from(text)
        .to_string()
        .replace('\u{7f}', "\\u007F")
        .replace('\u{85}', "\\u0085")
}

fn read(path: &Path, user_file: bool) -> Option<String> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() || (user_file && meta.is_symlink() && path.is_file()) => {
            std::fs::read_to_string(path).ok()
        }
        Ok(_) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(_) => None,
    }
}

fn saved(cwd: &Path, selected: Option<&str>, ignore_user: bool) -> Option<String> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".codex")))?;
    if !home.is_absolute() {
        return None;
    }
    let home = home.canonicalize().unwrap_or(home);
    let user = home.join("config.toml");
    let cwd = cwd.canonicalize().ok()?;
    let paths = cwd
        .ancestors()
        .map(|d| d.join(".codex/config.toml"))
        .chain([PathBuf::from("/etc/codex/config.toml")]);
    for path in paths {
        if path != user {
            let layer = read(&path, false)?;
            if layer.contains("developer_instructions")
                || layer.contains("profile")
                || layer.contains("\\u")
                || layer.contains("\\U")
            {
                return None;
            }
        }
    }
    let mut base = if ignore_user {
        Settings::default()
    } else {
        parse(&read(&user, true)?)?
    };
    let active = selected.or(base.profile.as_deref());
    let Some(name) = active else {
        return Some(base.instructions.unwrap_or_default());
    };
    if !valid_profile(name) {
        return None;
    }
    let path = home.join(format!("{name}.config.toml"));
    let layer = parse(&read(&path, true)?)?;
    if layer.profile.is_some() || !layer.overrides.is_empty() {
        return None;
    }
    Some(
        layer
            .instructions
            .or_else(|| base.overrides.remove(name))
            .or(base.instructions)
            .unwrap_or_default(),
    )
}

fn valid_profile(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains(['/', '\\']) && !name.chars().any(char::is_control)
}

#[derive(Default)]
struct Settings {
    profile: Option<String>,
    instructions: Option<String>,
    overrides: BTreeMap<String, String>,
}

fn parse(file: &str) -> Option<Settings> {
    if file.contains("\\u") || file.contains("\\U") {
        return None;
    }
    if !file.contains("developer_instructions") && !file.contains("profile") {
        return Some(Settings::default());
    }
    if file.contains("\"\"\"") || file.contains("'''") {
        return None;
    }
    let mut section = "";
    let mut settings = Settings::default();
    for line in file.lines().map(str::trim).filter(|s| !s.starts_with('#')) {
        if line.starts_with('[') {
            section = line
                .split('#')
                .next()?
                .trim()
                .strip_prefix('[')?
                .strip_suffix(']')?
                .trim();
        } else if let Some((key, value)) = line.split_once('=') {
            match key.trim().trim_matches(['"', '\'']) {
                "profile" => {
                    // This line parser cannot distinguish a section header
                    // from a nested row of a multiline array. Never skip a
                    // possible root profile and override its instructions.
                    if !section.is_empty() || settings.profile.replace(string(value)?).is_some() {
                        return None;
                    }
                }
                "developer_instructions" if section.is_empty() => {
                    if settings.instructions.replace(string(value)?).is_some() {
                        return None;
                    }
                }
                "developer_instructions" => {
                    let name = section.strip_prefix("profiles.")?.trim_matches(['"', '\'']);
                    if name.contains(['\\', '"', '\''])
                        || settings
                            .overrides
                            .insert(name.to_owned(), string(value)?)
                            .is_some()
                    {
                        return None;
                    }
                }
                _ if line.contains("developer_instructions") => return None,
                _ => {}
            }
        } else if line.contains("developer_instructions") {
            return None;
        }
    }
    Some(settings)
}

// Rewrite an explicit override in place, including after 'exec'. Do not touch
// any arguments unless we can preserve the original setting.
pub(super) fn manager(
    cmd: &mut std::process::Command,
    cli: &mut [String],
    resumed: bool,
) -> Option<()> {
    let mut cwd = std::env::current_dir().ok()?;
    let mut profile = None;
    let mut direct = None;
    let mut ignore_user = false;
    let mut args = cli.iter().enumerate().take_while(|(_, a)| *a != "--");
    while let Some((i, arg)) = args.next() {
        let (flag, index, value) = match arg.as_str() {
            "-c" | "--config" | "-p" | "--profile" | "-C" | "--cd" => {
                let (j, v) = args.next()?;
                (arg.as_str(), j, v.as_str())
            }
            "--ignore-user-config" => {
                ignore_user = true;
                continue;
            }
            s if s.starts_with("-c") || s.starts_with("-p") || s.starts_with("-C") => {
                (&s[..2], i, s[2..].strip_prefix('=').unwrap_or(&s[2..]))
            }
            s => match s.split_once('=') {
                Some((flag, v)) => (flag, i, v),
                None => continue,
            },
        };
        match flag {
            "-p" | "--profile" if profile.is_some() => return None,
            "-p" | "--profile" => profile = Some(value.to_owned()),
            "-C" | "--cd" => cwd = PathBuf::from(value),
            "-c" | "--config" => {
                let (key, val) = value.split_once('=')?;
                match key.trim() {
                    "profile" if profile.is_some() => return None,
                    "profile" => profile = Some(cli_value(val)?),
                    "developer_instructions" => {
                        direct = Some((index, cli[index].len() - val.len(), cli_value(val)?))
                    }
                    k if k.contains("developer_instructions") || k.starts_with("profiles") => {
                        return None;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if profile.as_deref().is_some_and(|name| !valid_profile(name)) {
        return None;
    }
    let mut text = match &direct {
        Some((_, _, value)) => value.clone(),
        None => saved(&cwd, profile.as_deref(), ignore_user)?,
    };
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    // host_command sets the effective mode, including private resumes.
    let private = cmd
        .get_envs()
        .any(|(key, value)| key == "PARLEY_PRIVATE" && value.is_some_and(|v| v == "1"));
    let wake_enabled = !private
        && cmd
            .get_envs()
            .any(|(key, value)| key == "PARLEY_WAKE" && value.is_some());
    text.push_str(&mcp::manager_guide(private, wake_enabled));
    text.push(' ');
    text.push_str(LEGACY);
    let value = serde_json::to_string(&text).ok()?;
    if let Some((i, start, _)) = direct {
        cli[i].replace_range(start.., &value);
    } else {
        cmd.arg("-c").arg(format!("developer_instructions={value}"));
    }
    if !resumed {
        cmd.env("PARLEY_GUIDE_IN_SYSTEM", "1");
    }
    Some(())
}

fn cli_value(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.starts_with(['"', '\'']) {
        string(raw)
    } else {
        Some(raw.to_owned())
    }
}
