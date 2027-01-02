//! Start just one interactive coordinator. Its MCP server is scoped to this
//! invocation. The optional sibling monitor receives the same Parley ID.
use super::{Team, config, demo, journal, mcp, monitor, pane, session};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

pub(super) mod access;
mod claude;
mod codex;
mod grok;
mod pi;

pub const HOSTS: [&str; 4] = ["claude", "codex", "grok", "pi"];

fn ids(entry: &Value) -> Vec<&str> {
    entry["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str().or(m["id"].as_str()))
        .filter(|s| !s.chars().any(char::is_control))
        .collect()
}

fn menu(auto: bool) -> Result<()> {
    let reg = config::adapters()?;
    let data = config::models(&reg, false)?;
    let choices: Vec<_> = HOSTS
        .into_iter()
        .filter(|h| data[h]["installed"] == true)
        .collect();
    println!("\n  PARLEY   /   Koordynator\n");
    for (i, name) in choices.iter().enumerate() {
        let models = ids(&data[name]);
        let summary = match models.len() {
            0 => "brak danych o modelach".to_owned(),
            1..=2 => models.join(", "),
            n => format!("{}, {}  +{}", models[0], models[1], n - 2),
        };
        println!("  {}   parley {name:<9} {summary}", i + 1);
    }
    if choices.is_empty() {
        println!("  Brak koordynatora w PATH. Zainstaluj Claude Code, Codex, Grok Build lub Pi.");
    }
    let mut names = config::backends(&reg);
    names.retain(|n| data[n]["available"] != false);
    let workers = if names.is_empty() {
        "brak".to_owned()
    } else {
        names.join("  ")
    };
    println!(
        "\n  Podagenci   {workers}\n  parley models   ·   parley monitor   ·   parley resume\n"
    );
    if choices.is_empty() || !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Ok(());
    }
    loop {
        print!("  Wybierz 1–{} lub q  › ", choices.len());
        io::stdout().flush()?;
        let mut line = String::new();
        if io::stdin().read_line(&mut line)? == 0 || line.trim() == "q" {
            return Ok(());
        }
        if let Some(host) = choices.iter().enumerate().find_map(|(i, h)| {
            (line.trim() == (i + 1).to_string() || line.trim() == *h).then_some(*h)
        }) {
            return launch(host, &[], None, auto);
        }
    }
}

fn models(args: &[String]) -> Result<()> {
    ensure!(
        args.iter()
            .all(|s| matches!(s.as_str(), "--json" | "--refresh")),
        "parley models [--json] [--refresh]"
    );
    let reg = config::adapters()?;
    let force = args.iter().any(|a| a == "--refresh");
    let data = super::quota::guarded(|| {
        if force && let Err(e) = config::refresh_agy(&reg) {
            eprintln!("Parley · {e}. Pozostawiam poprzedni katalog Antigravity.");
        }
        if force && let Err(e) = config::refresh_grok(&reg) {
            eprintln!("Parley · {e}. Pozostawiam poprzedni katalog Groka.");
        }
        config::models(&reg, !force)
    })?;
    if args.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&data)?);
        return Ok(());
    }
    for (name, entry) in data.as_object().unwrap() {
        let role = if entry["installed"] != true {
            "brak w PATH"
        } else if entry["reason"] == "unsupported_version" {
            "niedostępny · wymagany Grok Build 2.x [unified]"
        } else if name == "grok" && entry["available"] == false {
            "koordynator · podagent niedostępny (sprawdź katalog modeli)"
        } else if entry["available"] == false && entry["coordinator"] == true {
            "koordynator · podagent niedostępny (LM Studio wyłączone lub bez modelu)"
        } else if entry["coordinator"] == true {
            "koordynator + podagent"
        } else {
            "podagent"
        };
        println!(
            "\n  {name:<10} {role}   ·   {}",
            entry["source"].as_str().unwrap_or_default()
        );
        if let Some(age) = entry["age_seconds"].as_u64() {
            println!("    wiek katalogu: {age} s");
        }
        let models = ids(entry);
        if models.is_empty() {
            println!(
                "    {}",
                if matches!(name.as_str(), "agy" | "grok") && entry["installed"] == true {
                    "brak danych · parley models --refresh"
                } else {
                    "brak danych"
                }
            );
        }
        for id in models {
            let selected = if name == "grok" {
                if config::fixed_models(entry).any(|fixed| fixed == id) {
                    "  (effort: brak)"
                } else {
                    "  (nieznany effort · niedostępny)"
                }
            } else if entry["configured_model"] == id {
                "  (wybrany w Pi)"
            } else {
                ""
            };
            println!("    {id}{selected}");
        }
    }
    println!(
        "\n  Lista modeli nie potwierdza dostępu do kont. Dla Pi Parley pyta tylko\n  lokalny serwer LM Studio o listę modeli, bez ich ładowania."
    );
    Ok(())
}

fn quota(args: &[String]) -> Result<()> {
    use super::quota::{Status, guarded, refresh, reset_in};
    ensure!(
        args.is_empty() || args == ["--json"],
        "parley quota [--json]"
    );
    let providers = guarded(|| Ok(refresh()))?;
    let now = super::project::now();
    if !args.is_empty() {
        let mut output = json!(providers);
        for (row, p) in output.as_array_mut().unwrap().iter_mut().zip(&providers) {
            if p.scope().is_some() {
                let pools = p.clone().pools();
                row["pools"] = pools.iter().map(|pool| pool.summary(now)).collect();
                if !pools.is_empty()
                    && pools.iter().all(|pool| pool.is_behind(now))
                    && row["status"] == "ok"
                {
                    row["status"] = json!("behind");
                }
            } else if p.is_behind(now) && row["status"] == "ok" {
                row["status"] = json!("behind");
                row["headroom"] = json!(p.headroom(now));
            }
            if let Some(reason) = p.unknown_reason() {
                row["reason"] = json!(reason);
            }
        }
        println!("{}", serde_json::to_string_pretty(&output)?);
        return Ok(());
    }
    for p in providers {
        let behind_h = (p.scope().is_none() && p.status == Status::Ok && p.is_behind(now))
            .then(|| p.headroom(now))
            .flatten();
        let status = match p.status {
            Status::Ok if behind_h.is_some() => {
                format!("za szybko (zapas {})", behind_h.unwrap())
            }
            Status::Ok => "pozostało".into(),
            Status::Stale => "dane nieaktualne".into(),
            Status::Unknown => "brak danych".into(),
            Status::Local => "lokalnie, bez limitu dostawcy".into(),
        };
        if let Some(reason) = p.unknown_reason() {
            println!("{:<8} {status} · {}", p.backend, reason.message());
        } else {
            println!("{:<8} {status}", p.backend);
        }
        for w in &p.windows {
            print!("  {} · {}", w.scope, w.label);
            if let Some(left) = w.remaining_percent {
                print!("  {left}%");
            }
            if let Some(at) = w.resets_at_ms.filter(|&t| t > now) {
                print!("  ·  odnowienie za {}", reset_in(at - now));
            }
            if p.scope().is_some()
                && w.is_long()
                && let Some(h) = p.pool_behind(&w.scope, now)
            {
                print!("  ·  za szybko (zapas {h})");
            }
            println!();
        }
    }
    Ok(())
}

pub(crate) fn run(args: &[String], alias: bool) -> Result<()> {
    if alias && args == ["rex-tab"] {
        let _ = super::rex_tab::run();
        return Ok(());
    }
    if alias
        && let [action, rest @ ..] = args
        && action == "wake-grok"
    {
        return super::wake::grok_wait(rest);
    }
    if super::help::handle(args, alias)? {
        return Ok(());
    }
    if let [action, rest @ ..] = args
        && action == "quota"
    {
        return quota(rest);
    }
    let mut args = args.to_vec();
    let mut auto = true;
    if let Some(i) = args
        .iter()
        .take_while(|a| a.as_str() != "--")
        .position(|a| a == "--no-monitor")
    {
        args.remove(i);
        auto = false;
    }
    let Some((action, rest)) = args.split_first() else {
        return menu(auto);
    };
    match action.as_str() {
        "monitor" => monitor::run(rest),
        "models" => models(rest),
        "memory" => super::memory::run(rest),
        "requests" => super::requests::run(rest),
        "request-start" if alias => super::wake::start_requests(rest),
        "stats" => super::stats::show(rest),
        "notify" => super::notify::run(rest),
        "hook" if alias => {
            let mut role_only = false;
            let mut sync_stop = false;
            let Some((host, flags)) = rest.split_first() else {
                bail!("invalid hook arguments");
            };
            for flag in flags {
                match flag.as_str() {
                    "--role-only" => role_only = true,
                    "--sync" => sync_stop = true,
                    _ => bail!("invalid hook arguments"),
                }
            }
            if let Err(e) = super::hooks::run(host, role_only, sync_stop) {
                eprintln!("parley: {e:#}");
                std::process::exit(2);
            }
            Ok(())
        }
        "logs" => journal::show(rest),
        "sessions" if rest.is_empty() => session::list(),
        "demo" if rest.len() <= 2 => demo(rest.first().cloned(), rest.get(1).cloned()),
        "refresh-agy" if alias && rest == ["--detach"] => detach_agy(),
        "refresh-agy" if alias && rest.is_empty() => {
            super::quota::guarded(|| config::refresh_agy(&config::Registry::new()))
        }
        "refresh-quota" if alias && !rest.is_empty() => {
            let parent = rest[0].parse()?;
            let fast = &rest[1..];
            super::quota::guarded(|| {
                super::quota::refresh_for(parent, fast);
                Ok(())
            })
        }
        "resume" => {
            let own = |s: &String| matches!(s.as_str(), "--private" | "--team-write");
            let mut rest = rest.to_vec();
            // The ID comes before the CLI options, whose values depend on the CLI.
            let id = rest
                .iter()
                .position(|s| !own(s))
                .filter(|&i| !rest[i].starts_with('-'))
                .map(|i| rest.remove(i));
            ensure!(
                !rest.iter().any(|a| a == "--background"),
                "{}",
                super::help::REMOVED
            );
            let id = match id {
                None if io::stdin().is_terminal() && io::stdout().is_terminal() => {
                    let Some(id) = session::choose()? else {
                        return Ok(());
                    };
                    Some(id)
                }
                id => id,
            };
            let saved = session::select(id.as_deref())?;
            let options: Vec<_> = rest.iter().filter(|s| !own(s)).cloned().collect();
            ensure!(
                access::resumable(&saved.coordinator, &options),
                "parley resume [id] [--private] [opcje uprawnień CLI] [--add-dir KATALOG]"
            );
            launch(&saved.coordinator, &rest, Some(&saved), auto)
        }
        "serve" if alias => {
            // Delegation uses the parent's action protocol. Reject even legacy
            // workers before binding a session, publishing state or starting hooks.
            ensure!(
                std::env::var_os("PARLEY_WORKER").is_none(),
                "Parley workers cannot start a team server"
            );
            // One static definition serves every Grok window.
            let own_grok = rest == ["--coordinator", super::grok::BACKEND];
            if own_grok {
                grok::server_env()?;
            }
            // Windows opened before an upgrade can still pass these flags. The
            // mode of the CLI now decides alone.
            let legacy = rest
                .last()
                .is_some_and(|s| s == "--team-write" || s == "--read-only");
            let rest = if legacy {
                &rest[..rest.len() - 1]
            } else {
                rest
            };
            let (rest, run_id) = match rest {
                [args @ .., flag, id] if flag == "--id" => {
                    ensure!(session::valid_id(id), "invalid Parley ID");
                    (args, Some(id.clone()))
                }
                _ => (rest, None),
            };
            let (host, id, existing) = match rest {
                [] => ("codex", None, false),
                [flag, id] if flag == "--session" => ("codex", Some(id), true),
                [flag, host, id]
                    if flag == "--coordinator" && matches!(host.as_str(), "claude" | "pi") =>
                {
                    (host.as_str(), Some(id), false)
                }
                _ if own_grok => (super::grok::BACKEND, None, false),
                _ => bail!("invalid team server arguments"),
            };
            let route = super::route::enter(host)?;
            let run_id = match &route {
                Some(r) if own_grok => Some(grok::window(r)?),
                None if own_grok => bail!("foreign coordinator process"),
                _ => run_id,
            };
            if let Some(r) = &route {
                ensure!(
                    run_id.as_deref() == Some(&r.launch),
                    "foreign coordinator process"
                );
                // Pi starts one server per chat. The others keep the first ID.
                ensure!(
                    host != "pi" || id == Some(&r.current.native),
                    "coordinator changed conversation"
                );
            }
            // These hosts can keep several connections open.
            let many = matches!(host, "codex" | "grok") && route.is_some();
            let foreground = if many {
                super::route::foreground()?
            } else {
                None
            };
            let standby = many && foreground.is_none();
            let mut team = Team::new(match host {
                "claude" => "Claude Code · MCP",
                "pi" => "Pi · MCP",
                "grok" => super::grok::LABEL,
                _ => "Codex · MCP",
            })?;
            team.coordinator = host.into();
            team.native = access::Access::current(host);
            team.native.refresh();
            if let Some(id) = run_id {
                team.id = id;
            }
            let moved = route.as_ref().is_some_and(|r| r.launch != r.current.id);
            // The MCP loop opens the team of another chat and reports errors to
            // the caller, instead of leaving the whole chat without a server.
            let id = if standby || moved {
                team.id.clear();
                None
            } else if let Some(r) = &route {
                (!r.current.native.is_empty()).then_some(&r.current.native)
            } else {
                id
            };
            if let Some(id) = id {
                let deadline = std::time::Instant::now() + super::wake::RECONNECT;
                let activity = loop {
                    // Read published activity before bind() overwrites it.
                    let activity = route
                        .as_ref()
                        .and_then(|r| super::route::activity(&r.current.id));
                    match team.bind(id, existing) {
                        Err(e)
                            if matches!(
                                e.downcast_ref::<std::fs::TryLockError>(),
                                Some(std::fs::TryLockError::WouldBlock)
                            ) && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(std::time::Duration::from_millis(25));
                        }
                        // Another window holds the team. The MCP loop opens it
                        // when that window ends.
                        Err(e) if route.is_some() && e.is::<std::fs::TryLockError>() => {
                            team.id.clear();
                            break None;
                        }
                        result => {
                            result?;
                            break activity;
                        }
                    }
                };
                if !team.id.is_empty()
                    && let Some(r) = super::route::current().ok().flatten().or(route)
                    && r.current.id == team.id
                {
                    super::wake::take_back(&mut team, &r.current, activity.as_ref());
                    team.publish();
                }
            }
            // MCP owns the request lock, including changes to the bound team.
            let wake = if super::wake::enabled(&team) {
                super::wake::listen(&team).unwrap_or_else(|_| {
                    eprintln!("Parley · Budzenie niedostępne. Użyj wait().");
                    None
                })
            } else {
                None
            };
            let result = mcp::serve(team, wake, foreground);
            super::wake::drain();
            result
        }
        host if HOSTS.contains(&host) => {
            let separator = rest.first().is_some_and(|s| s == "--");
            ensure!(
                !alias || rest.is_empty() || separator,
                "parley team {host} -- [arguments]"
            );
            launch(host, &rest[usize::from(alias && separator)..], None, auto)
        }
        "agy" | "antigravity" => bail!(
            "Antigravity jest dostępne jako podagent. Uruchom parley, aby wybrać koordynatora."
        ),
        _ => bail!("Nieznana komenda. Zobacz parley --help"),
    }
}

// Claude accepts a caller-selected session UUID. Bind the very same ID to
// its private server so that resume never guesses from cwd or modification time.
fn uuid() -> Result<String> {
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

pub(super) fn short_id() -> Result<String> {
    Ok(uuid()?.replace('-', "")[..12].to_owned())
}

fn host_command(host: &str, private: bool) -> Command {
    let mut cmd = Command::new(host);
    // The host's own hooks and MCP server must see the coordinator role.
    // Never strip a worker marker inherited from a real subagent.
    cmd.env("PARLEY_COORDINATOR", "1")
        .env_remove(super::route::KEY)
        .env_remove("PARLEY_HOOK_SESSION")
        .env_remove("PARLEY_HOOK_BINDING")
        .env_remove("PARLEY_HOOK_ACCESS")
        .env_remove("PARLEY_GUIDE_IN_SYSTEM")
        .env_remove(access::OPTIONS)
        .env_remove("PARLEY_WAKE")
        .env_remove("PARLEY_PENDING_REQUESTS")
        .env_remove("PARLEY_LAUNCH")
        .env_remove("PARLEY_RUN")
        .env_remove("PARLEY_SCREEN")
        .env_remove("PARLEY_PROJECT")
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .env_remove(super::STABLE_EXE_ENV)
        .env_remove(super::CANONICAL_EXE_ENV);
    if private {
        cmd.env("PARLEY_PRIVATE", "1");
    } else {
        cmd.env_remove("PARLEY_PRIVATE");
    }
    cmd
}

// Codex gives an MCP server only basic variables and the ones listed by name.
const CODEX_ENV: [&str; 25] = [
    super::route::KEY,
    "PARLEY_HOOK_ACCESS",
    "PARLEY_WORKER",
    "PARLEY_COORDINATOR",
    "PARLEY_PRIVATE",
    "PARLEY_RUN",
    "PARLEY_PROJECT",
    "PARLEY_LOG",
    "PATH",
    "PI_CODING_AGENT_DIR",
    "CODEX_HOME",
    "CLAUDE_CONFIG_DIR",
    "TERM_PROGRAM",
    "REX_BLOCK",
    "REX_SERVER",
    "STY",
    "PARLEY_REX_TAB",
    "TMUX",
    "TMUX_PANE",
    "TERM",
    "KITTY_WINDOW_ID",
    "HERDR_ENV",
    "HERDR_PANE_ID",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
];

fn codex_team(
    cmd: &mut Command,
    exe: &super::ExePaths,
    args: &[&str],
    options: Option<&str>,
    timeout_sec: u64,
) -> Result<()> {
    // Agents need the same environment as a CLI started in this terminal,
    // e.g. tokens, the SSH agent and proxies. Pass names, never values.
    let mut names: std::collections::BTreeSet<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| !name.is_empty() && !name.starts_with("PARLEY_"))
        .collect();
    names.extend(CODEX_ENV.map(String::from));
    if cmd
        .get_envs()
        .any(|(key, value)| key == "PARLEY_WAKE" && value.is_some())
    {
        names.insert("PARLEY_WAKE".into());
    }
    let names: Vec<_> = names.iter().map(|name| codex::quote(name)).collect();
    // These options are already in the arguments of this very process.
    let env = options.map_or(String::new(), |value| {
        format!("env={{{}={}}},", access::OPTIONS, codex::quote(value))
    });
    let (command, full_args) = exe.exec_command(args)?;
    let config = format!(
        "mcp_servers.parley_team={{command={},args={},cwd={},{env}env_vars=[{}],tool_timeout_sec={timeout_sec},required=true}}",
        json!(command),
        json!(full_args),
        json!(std::env::current_dir()?),
        names.join(",")
    );
    cmd.args([
        "--no-daemon",
        "--disable",
        "multi_agent",
        "--disable",
        "multi_agent_v2",
        "-c",
        &config,
    ]);
    Ok(())
}

// A short-lived intermediary is reaped before exec (or starting Pi).
// Its child owns the refresh in a separate session, with no controlling
// terminal. On intermediary exit the system adopts and reaps that child.
fn detach_agy() -> Result<()> {
    let mut cmd = Command::new(super::current_exe()?);
    cmd.args(["team", "refresh-agy"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()?;
    Ok(())
}

// Only an interactive host can accept a follow-up turn. In print mode
// Claude waits for asyncRewake before exiting, even after printing the answer.
// The caller passes only arguments before the literal "--".
fn interactive(host: &str, opts: &[String]) -> bool {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return false;
    }
    if host == "codex" {
        return !opts
            .iter()
            .any(|a| matches!(a.as_str(), "--help" | "-h" | "--version" | "-V"))
            && codex::interactive(opts);
    }
    if host == "grok" {
        return grok::interactive(opts);
    }
    let mut args = opts.iter().map(String::as_str).peekable();
    let mut first_positional = true;
    while let Some(arg) = args.next() {
        if !arg.starts_with('-') {
            if first_positional && subcommand(host, arg) {
                return false;
            }
            first_positional = false;
            continue;
        }
        let (key, attached) = match arg.split_once('=') {
            Some((key, value)) => (key, Some(value)),
            None => (arg, None),
        };
        match (host, key) {
            (_, "--help" | "-h" | "--version" | "-v" | "-V" | "--print" | "-p") => return false,
            ("pi", "--list-models" | "--export") => return false,
            ("pi", "--mode") => {
                if attached.or_else(|| args.next()) != Some("text") {
                    return false;
                }
            }
            (
                "claude",
                "--output-format" | "--input-format" | "--init-only" | "--bg" | "--desktop",
            ) => return false,
            // Optional arguments must not consume a following option, especially -p.
            (
                "claude",
                "-d"
                | "--debug"
                | "-w"
                | "--worktree"
                | "--cloud"
                | "--from-pr"
                | "--prompt-suggestions"
                | "--remote-control"
                | "--teleport",
            ) => {
                if attached.is_none() {
                    args.next_if(|v| !v.starts_with('-'));
                }
            }
            _ if takes_list(host, key) => {
                // Lists end at the next option, even with an inline first value.
                while args.next_if(|v| !v.starts_with('-')).is_some() {}
            }
            _ if takes_value(host, key) => {
                // Required values can themselves look exactly like a flag.
                if attached.is_none() && args.next().is_none() {
                    return false;
                }
            }
            ("claude", short) if !short.starts_with("--") => {
                let letters = &short[1..];
                if letters.starts_with('p') {
                    return false;
                }
                if letters.bytes().all(|b| b.is_ascii_alphabetic()) {
                    for flag in letters.bytes() {
                        match flag {
                            // Debug, name and worktree consume the rest of the token.
                            b'd' | b'n' | b'w' => break,
                            b'c' => continue,
                            _ => return false,
                        }
                    }
                }
            }
            _ => {}
        }
    }
    true
}

fn takes_list(host: &str, key: &str) -> bool {
    host == "claude"
        && matches!(
            key,
            "--add-dir"
                | "--allowedTools"
                | "--allowed-tools"
                | "--disallowedTools"
                | "--disallowed-tools"
                | "--betas"
                | "--file"
                | "--mcp-config"
                | "--tools"
        )
}

// Single required values from the host CLIs. Keep optional and variadic
// arguments separate so a real print flag cannot disappear into them.
fn takes_value(host: &str, key: &str) -> bool {
    if matches!(
        key,
        "--append-system-prompt" | "--system-prompt" | "--model" | "--name" | "-n"
    ) {
        return true;
    }
    match host {
        "claude" => matches!(
            key,
            "--agent"
                | "--agents"
                | "--autocompact"
                | "--debug-file"
                | "--effort"
                | "--environment"
                | "--fallback-model"
                | "--json-schema"
                | "--max-budget-usd"
                | "--permission-mode"
                | "--permission-prompts"
                | "--plugin-dir"
                | "--plugin-url"
                | "--remote-control-session-name-prefix"
                | "--setting-sources"
                | "--settings"
                | "--system-prompt-snapshot"
        ),
        "pi" => matches!(
            key,
            "--provider"
                | "--api-key"
                | "--session-dir"
                | "--agent-dir"
                | "--models"
                | "--tools"
                | "-t"
                | "--perm"
                | "--exclude-tools"
                | "-xt"
                | "--thinking"
                | "--extension"
                | "-e"
                | "--skill"
                | "--prompt-template"
                | "--theme"
                | "--use-theme"
                | "--tui-mode"
        ),
        "grok" => matches!(
            key,
            "--add-dir"
                | "--agent"
                | "--agents"
                | "--allow"
                | "--allowedTools"
                | "--allowed-tools"
                | "--cwd"
                | "--debug-file"
                | "--deny"
                | "--disallowedTools"
                | "--disallowed-tools"
                | "--effort"
                | "--json-schema"
                | "--leader-socket"
                | "-m"
                | "--max-turns"
                | "--output-format"
                | "--permission-mode"
                | "--prompt-file"
                | "--prompt-json"
                | "--reasoning-effort"
                | "--mode"
                | "--exclude-tools"
                | "--ref"
                | "--rules"
                | "-s"
                | "--sandbox"
                | "--session-id"
                | "--system-prompt-file"
                | "--system-prompt-override"
                | "--tools"
                | "--worktree-ref"
        ),
        _ => false,
    }
}

fn subcommand(host: &str, arg: &str) -> bool {
    match host {
        "claude" => matches!(
            arg,
            "accept-program"
                | "agents"
                | "attach"
                | "auth"
                | "auto-mode"
                | "doctor"
                | "gateway"
                | "import"
                | "install"
                | "logs"
                | "mcp"
                | "plugin"
                | "plugins"
                | "purge"
                | "respawn"
                | "rm"
                | "setup-token"
                | "stop"
                | "kill"
                | "ultrareview"
                | "update"
                | "upgrade"
                | "help"
        ),
        "pi" => matches!(
            arg,
            "install" | "remove" | "uninstall" | "update" | "list" | "config" | "auth" | "mcp"
        ),
        "grok" => matches!(
            arg,
            "about"
                | "agent"
                | "agent-host"
                | "ah"
                | "automations"
                | "bedrock"
                | "clone"
                | "cloud"
                | "completions"
                | "dashboard"
                | "disk-usage"
                | "doctor"
                | "du"
                | "env"
                | "export"
                | "generate-rule"
                | "help"
                | "inspect"
                | "leader"
                | "login"
                | "logout"
                | "mcp"
                | "memory"
                | "models"
                | "persist"
                | "plugin"
                | "rule"
                | "sessions"
                | "setup"
                | "team"
                | "trace"
                | "update"
                | "usage"
                | "v"
                | "version"
                | "whoami"
                | "worker"
                | "worktree"
                | "wrap"
        ),
        _ => false,
    }
}

// A read-only launch also limits later resumes. Keyed by the Parley ID,
// because a new Codex chat gets its native ID only after the first message.
fn limit_file(run_id: &str) -> Result<std::path::PathBuf> {
    Ok(session::private_dir("teams")?.join(format!("{run_id}.read-only")))
}

pub(super) fn save_limit(run_id: &str) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(limit_file(run_id)?)?;
    Ok(())
}

fn launch(host: &str, cli: &[String], saved: Option<&session::Resume>, auto: bool) -> Result<()> {
    let resume = saved.map(|s| s.id.as_str());
    let mut cli = cli.to_vec();
    let mut take_flag = |name: &str| {
        if let Some(i) = cli
            .iter()
            .take_while(|v| v.as_str() != "--")
            .position(|s| s == name)
        {
            cli.remove(i);
            true
        } else {
            false
        }
    };
    let private = take_flag("--private");
    ensure!(!take_flag("--background"), "{}", super::help::REMOVED);
    // Legacy spelling is accepted, but cannot lift the native read-only ceiling.
    take_flag("--team-write");
    let worker = std::env::var_os("PARLEY_WORKER").is_some();
    let run_id = match saved.and_then(|s| s.parley_id.as_deref()) {
        Some(id) => {
            ensure!(session::valid_id(id), "invalid Parley ID");
            id.to_owned()
        }
        None => short_id()?,
    };
    ensure!(HOSTS.contains(&host), "unknown coordinator");
    ensure!(
        config::installed(host, &config::Registry::new()),
        "Brak wykonywalnego CLI {host} w PATH"
    );
    let private = private || saved.is_some_and(|s| s.private);
    if host == "pi" {
        ensure!(
            !cli.iter()
                .take_while(|arg| *arg != "--")
                .any(|arg| matches!(
                    arg.split('=').next(),
                    Some(
                        "--session"
                            | "--session-id"
                            | "--resume"
                            | "-r"
                            | "--continue"
                            | "-c"
                            | "--fork"
                    )
                )),
            "Wznów zespół przez parley resume [id]"
        );
    }
    let separator = |cli: &[String]| cli.iter().position(|v| v == "--").unwrap_or(cli.len());
    if host == "grok" {
        let opts = &cli[..separator(&cli)];
        // Without a window there is nobody to manage a team.
        if resume.is_none() && !interactive(host, opts) {
            let mut cmd = host_command(host, private);
            super::grok::original(&mut cmd)?;
            cmd.env_remove("PARLEY_COORDINATOR");
            return Err(cmd.args(&cli).exec()).with_context(|| format!("starting {host}"));
        }
        grok::check(opts)?;
    }
    let limited = resume.is_some() && limit_file(&run_id)?.try_exists()?;
    if limited && !access::Access::parse(host, &cli).chooses_mode() {
        let mode = match host {
            "claude" | "grok" => ["--permission-mode", "plan"],
            "pi" if config::pi_modes() => ["--perm", "plan"],
            "pi" => ["--tools", "read,grep,find,ls"],
            _ => ["--sandbox", "read-only"],
        };
        cli.splice(0..0, mode.map(String::from));
    }
    // Only explicit launch options count, never a prompt or a configuration file.
    let opts = &cli[..separator(&cli)];
    let interactive = interactive(host, opts);
    let mut native = access::Access::parse(host, opts);
    if host == "claude" {
        native.no_hooks = claude::hooks_off(opts);
    }
    native.passable()?;
    if !native.unsupported.is_empty() {
        eprintln!(
            "Parley · Te opcje dotyczą tylko zarządcy i nie ograniczą agentów: {}.",
            native.unsupported.join(", ")
        );
    }
    let own = native.own_cli_only();
    if !own.is_empty() {
        eprintln!(
            "Parley · Te zakazy obejmą tylko agentów {host}{}, bo inne CLI nie mają odpowiednika: {}.",
            if host == "claude" {
                " i grok (gdy Grok ma to narzędzie)"
            } else {
                ""
            },
            own.join(", ")
        );
    }
    if native.agy_unenforced_web_search() {
        eprintln!(
            "Parley · Zakaz wyszukiwania w sieci nie zadziała u agentów Antigravity (agy), bo CLI agy nie umie wyłączyć search_web."
        );
    }
    let claude_version = if host == "claude" && !worker {
        claude::version(!private)?
    } else {
        None
    };
    let read_only = native.read_only();
    if read_only {
        if save_limit(&run_id).is_err() {
            eprintln!(
                "Parley · Nie udało się zapisać trybu tylko do odczytu. Przy wznowieniu podaj go ponownie."
            );
        }
    } else if limited {
        std::fs::remove_file(limit_file(&run_id)?)?;
    }
    if resume.is_some() {
        // Claude and Pi report their mode after the start of the chat.
        let mode = if native.chooses_mode() {
            native.describe()
        } else {
            "takie jak zarządcy"
        };
        eprintln!("Parley · Uprawnienia zespołu: {mode}");
    }
    let exe = super::exe_paths()?;
    let mut cmd = host_command(host, private);
    super::grok::original(&mut cmd)?;
    if let Some(canonical) = &exe.canonical {
        cmd.env(super::STABLE_EXE_ENV, &exe.stable)
            .env(super::CANONICAL_EXE_ENV, canonical);
    }
    // Attaching waits for the mode that only a hook can report.
    let grok_wake = interactive && !private && !worker && native.grok_shell();
    native.attach(&mut cmd)?;
    let options = native.server_options()?;
    // 2.1.333 added protection against rapid asyncRewake loops.
    let channel = (interactive
        && !private
        && !worker
        && match host {
            "claude" => claude_version >= Some([2, 1, 333]) && !native.no_hooks,
            "codex" => !codex::hooks_off(opts),
            // A helper in the background of the chat replaces the socket.
            "grok" => false,
            _ => true,
        })
    .then(|| super::wake::channel().ok())
    .flatten();
    if let Some(path) = &channel {
        cmd.env("PARLEY_WAKE", path);
    }
    if host == "codex" && codex::manager(&mut cmd, &mut cli, resume.is_some()).is_none() {
        eprintln!(
            "Parley · zachowuję ustawienia developer_instructions Codexa. Rola zarządcy może nie dotrzeć."
        );
    }
    let open_monitor = || {
        // exec replaces this process (including its threads). Keep refresh independent
        // of the host and never let it inherit the terminal or MCP streams.
        if config::installed("agy", &config::Registry::new()) {
            let _ = Command::new(exe.preferred())
                .args(["team", "refresh-agy", "--detach"])
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        if io::stderr().is_terminal() {
            eprintln!("[parley] {host} · {run_id}   /   parley monitor {run_id}");
        }
        if auto && interactive {
            pane::automatic(&exe, &run_id);
        }
    };
    let start_session = || {
        // The host can run before, between and after its MCP connections.
        let shared = interactive && !private && !worker;
        if shared {
            let _ = super::requests::remember_project();
        }
        let _ = monitor::host_marker(host, &run_id, private || worker, shared);
        open_monitor();
    };
    let user_timeout_ms = config::parley_tool_timeout_ms(host, &cli);
    let client_timeout_sec = user_timeout_ms.map_or(120, |ms| (ms / 1000).clamp(1, 120));
    let route_wait_limit_ms = match host {
        "claude" => Some(user_timeout_ms.unwrap_or(120_000)),
        _ => Some(client_timeout_sec.saturating_mul(1000)),
    };
    match host {
        "codex" => {
            ensure!(
                !cli.iter()
                    .any(|a| matches!(a.as_str(), "resume" | "--last")),
                "Wznów zespół przez parley resume [id]"
            );
            let mut args = vec!["team", "serve"];
            if let Some(id) = resume {
                args.extend(["--session", id]);
            }
            args.extend(["--id", &run_id]);
            codex_team(
                &mut cmd,
                &exe,
                &args,
                options.as_deref(),
                client_timeout_sec,
            )?;
            super::route::install(
                &mut cmd,
                host,
                &run_id,
                resume,
                read_only,
                route_wait_limit_ms,
                channel.is_some(),
            )?;
            super::hooks::bind(&mut cmd, resume)?;
            super::hooks::attach(&mut cmd, host, &run_id, private, claude_version)?;
            if let Some(id) = resume {
                cmd.args(["resume", id]);
            }
        }
        "claude" => {
            ensure!(
                !cli.iter().any(|arg| matches!(
                    arg.split('=').next(),
                    Some(
                        "--session-id" | "--resume" | "-r" | "--continue" | "-c" | "--fork-session"
                    )
                )),
                "Wznów zespół przez parley resume [id]"
            );
            let id = match resume {
                Some(id) => id.to_owned(),
                None => uuid()?,
            };
            let mut env = if private {
                json!({"PARLEY_PRIVATE":"1"})
            } else {
                json!({"PARLEY_RUN":run_id})
            };
            if let Some(path) = &channel {
                env["PARLEY_WAKE"] = json!(path);
            }
            if let Some(value) = &options {
                env[access::OPTIONS] = json!(value);
            }
            let args = vec![
                "team",
                "serve",
                "--coordinator",
                "claude",
                &id,
                "--id",
                &run_id,
            ];
            let (command, full_args) = exe.exec_command(&args)?;
            let config = json!({"mcpServers":{"parley_team":{"command":command,"env":env,"args":full_args}}});
            cmd.arg("--mcp-config").arg(config.to_string());
            if resume.is_none() {
                cmd.arg("--session-id").arg(&id);
            }
            super::route::install(
                &mut cmd,
                host,
                &run_id,
                Some(&id),
                read_only,
                route_wait_limit_ms,
                channel.is_some(),
            )?;
            super::hooks::bind(&mut cmd, Some(&id))?;
            super::hooks::attach(&mut cmd, host, &run_id, private, claude_version)?;
            if native.no_hooks {
                eprintln!(
                    "Parley · disableAllHooks w Twoich ustawieniach wyłącza hooki Parley. Agenci zachowają tryb ze startu, także gdy przełączysz go w trakcie rozmowy. Zmienisz go przez parley resume z nowym trybem."
                );
            } else if let Some((i, start)) = access::settings_value(&cli) {
                if let Some(value) = super::hooks::merge(&cmd, &cli[i][start..]) {
                    cli[i].replace_range(start.., &value);
                } else {
                    // Claude ignores our --settings, but not hooks of a plugin.
                    super::hooks::plugin(&mut cmd, &run_id)?;
                }
            }
            if resume.is_some() {
                cmd.arg("--resume").arg(&id);
            }
        }
        "grok" => {
            let id = match resume {
                Some(id) => {
                    ensure!(super::grok::valid(id), "invalid coordinator session ID");
                    id.to_owned()
                }
                None => super::grok::uuid()?,
            };
            grok::attach(
                &mut cmd,
                &cli,
                &grok::Launch {
                    exe: &exe,
                    native: &id,
                    resume: resume.is_some(),
                    private,
                    wake: grok_wake,
                },
            )?;
            if let Some(value) = &options {
                cmd.env(access::OPTIONS, value);
            }
            super::route::install(
                &mut cmd,
                host,
                &run_id,
                Some(&id),
                read_only,
                route_wait_limit_ms,
                interactive && !private && !worker,
            )?;
            super::hooks::bind(&mut cmd, Some(&id))?;
            super::hooks::attach(&mut cmd, host, &run_id, private, claude_version)?;
        }
        "pi" => {
            ensure!(
                !cli.iter()
                    .any(|arg| arg == "--no-mcp" || arg == "--no-session"),
                "Pi wymaga MCP i zapisu sesji"
            );
            return super::quota::guarded(|| {
                super::route::install(
                    &mut cmd,
                    host,
                    &run_id,
                    resume,
                    read_only,
                    route_wait_limit_ms,
                    channel.is_some(),
                )?;
                let mut extension = tempfile::Builder::new()
                    .prefix("parley-")
                    .suffix(".mjs")
                    .tempfile()?;
                super::hooks::attach(&mut cmd, host, &run_id, private, claude_version)?;
                if let Some(value) = &options {
                    cmd.env(access::OPTIONS, value);
                }
                extension.write_all(
                    super::hooks::pi_extension(
                        &exe,
                        &run_id,
                        private,
                        channel.is_some(),
                        client_timeout_sec,
                    )?
                    .as_bytes(),
                )?;
                cmd.arg("--extension").arg(extension.path());
                if let Some(id) = resume {
                    cmd.args(["--session", id]);
                }
                let startup = if private {
                    None
                } else {
                    super::wake::startup(&mut cmd, &run_id, &cli, read_only, resume)
                };
                start_session();
                let result = pi::run(cmd.args(&cli), startup);
                if let Ok(Some(dir)) = monitor::existing_directory() {
                    let _ = std::fs::remove_file(dir.join(format!("{}.host", std::process::id())));
                }
                result
            });
        }
        _ => unreachable!(),
    }
    let _startup = if private {
        None
    } else {
        super::wake::startup(&mut cmd, &run_id, &cli, read_only, resume)
    };
    start_session();
    Err(cmd.args(&cli).exec()).with_context(|| format!("starting {host}"))
}
