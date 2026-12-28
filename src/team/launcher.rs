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
mod pi;

pub const HOSTS: [&str; 3] = ["claude", "codex", "pi"];

const HELP: &str = "parley  ·  jeden czat i zespół agentów

  parley                         Wybierz zainstalowanego koordynatora
  parley codex [argumenty]       Codex
  parley claude [argumenty]      Claude Code
  parley pi [argumenty]          Pi z obsługą MCP
  parley models [--json]         Lokalne katalogi CLI i modeli
  parley models --refresh        Odśwież katalog przez agy models
  parley quota [--json]          Pozostałe limity dostawców
  parley monitor [--history]     Aktywne sesje lub historia ze wszystkich projektów
                                 Enter → sesja → agent → szczegóły, Esc cofa o poziom
  parley monitor --project TEKST Filtr projektu lub klucza
  parley monitor [id|--local|--all]  Lokalny podgląd zespołu lub zespołów
  parley monitor --once          Migawka dowolnego widoku
  parley codex --no-monitor      Bez automatycznego panelu w Rex i Herdr
  parley logs [id]               Historia zespołu (domyślnie ostatni log)
  parley logs [id] --agent NAME  Historia agenta, opcjonalnie --json
  parley logs [id] --path        Ścieżka do pliku JSONL
  parley sessions                Zapisane zespoły w tym katalogu
  parley requests list | link KATALOG | unlink KLUCZ | block KLUCZ|KATALOG | unblock KLUCZ|KATALOG
                                 Pierwsze zgłoszenie na Twoje polecenie łączy projekty.
                                 Odbiorca podejmuje pracę w swoim katalogu.
  parley resume [id]             Wznów zespół i czat koordynatora. Start tylko do odczytu
                                 obowiązuje, dopóki nie podasz innego trybu,
                                 np. --sandbox workspace-write
  parley demo [model [effort]]   Przykładowe zadanie dla dwóch agentów Pi
  parley memory --help          Pamięć projektu i wyszukiwanie (domyślnie wł.)
  parley stats [--json]         Statystyki modeli w tym katalogu
  parley codex --sandbox read-only
  parley claude --permission-mode plan
                                 Zespół też tylko czyta. Domyślnie może edytować
                                 pliki projektu, bez flag i pytań o zgodę
  parley codex --private        Bez pamięci i kontaktu z innymi zespołami
  parley codex --background     Sesja w GNU Screen, w tle
  parley ps | attach ID | detach ID | stop ID
  parley notify on|off|status   Powiadomienia z tego projektu
  parley schedule --help        Cykliczne zadania tylko do odczytu
  parley service --help         Lokalna kolejka i zdarzenia koordynatora
  parley wait --id ID --json    Zdarzenia od kursora
  parley --version               Wersja Parley

Podagenci: agy (Antigravity), claude, codex, pi (LM Studio) i własne adaptery.
Treść zadań i wyniki mogą trafiać do dostawców wybranych CLI.";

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
        println!("  Brak koordynatora w PATH. Zainstaluj Codex, Claude Code lub Pi.");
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
        config::models(&reg, !force)
    })?;
    if args.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&data)?);
        return Ok(());
    }
    for (name, entry) in data.as_object().unwrap() {
        let role = if entry["installed"] != true {
            "brak w PATH"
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
                if name == "agy" && entry["installed"] == true {
                    "brak danych · parley models --refresh"
                } else {
                    "brak danych"
                }
            );
        }
        for id in models {
            let selected = if entry["configured_model"] == id {
                "  (wybrany w Pi)"
            } else {
                ""
            };
            println!("    {id}{selected}");
        }
    }
    println!(
        "\n  Dane lokalne. Dostęp do kont nie został sprawdzony. Dla Pi Parley pyta tylko\n  lokalny serwer LM Studio o listę modeli, bez ich ładowania."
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
    if !args.is_empty() {
        let mut output = json!(providers);
        for (row, p) in output.as_array_mut().unwrap().iter_mut().zip(&providers) {
            if let Some(reason) = p.unknown_reason() {
                row["reason"] = json!(reason);
            }
        }
        println!("{}", serde_json::to_string_pretty(&output)?);
        return Ok(());
    }
    let now = super::project::now();
    for p in providers {
        let status = match p.status {
            Status::Ok => "pozostało",
            Status::Stale => "dane nieaktualne",
            Status::Unknown => "brak danych",
            Status::Local => "lokalnie, bez limitu dostawcy",
        };
        if let Some(reason) = p.unknown_reason() {
            println!("{:<8} {status} · {}", p.backend, reason.message());
        } else {
            println!("{:<8} {status}", p.backend);
        }
        for w in p.windows {
            print!("  {} · {}", w.scope, w.label);
            if let Some(left) = w.remaining_percent {
                print!("  {left}%");
            }
            if let Some(at) = w.resets_at_ms.filter(|&t| t > now) {
                print!("  ·  odnowienie za {}", reset_in(at - now));
            }
            println!();
        }
    }
    Ok(())
}

pub(crate) fn run(args: &[String], alias: bool) -> Result<()> {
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
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            Ok(())
        }
        "monitor" => monitor::run(rest),
        "models" => models(rest),
        "service" => super::service::run(rest),
        "wait" => super::service::run(&args),
        "memory" => super::memory::run(rest),
        "requests" => super::requests::run(rest),
        "request-start" if alias => super::wake::start_requests(rest),
        "stats" => super::stats::show(rest),
        "ps" | "attach" | "detach" | "stop" | "schedule" | "notify" => {
            super::background::run(action, rest)
        }
        "hook" if alias => {
            let (host, role_only) = match rest {
                [host] => (host, false),
                [host, mode] if mode == "--role-only" => (host, true),
                _ => bail!("invalid hook arguments"),
            };
            let _ = super::hooks::run(host, role_only);
            Ok(())
        }
        "logs" => journal::show(rest),
        "sessions" if rest.is_empty() => session::list(),
        "demo" if rest.len() <= 2 => demo(rest.first().cloned(), rest.get(1).cloned()),
        "refresh-agy" if alias && rest == ["--detach"] => detach_agy(),
        "refresh-agy" if alias && rest.is_empty() => {
            super::quota::guarded(|| config::refresh_agy(&config::Registry::new()))
        }
        "refresh-quota" if alias && rest.len() == 1 => {
            let parent = rest[0].parse()?;
            super::quota::guarded(|| {
                super::quota::refresh_for(parent);
                Ok(())
            })
        }
        "resume" => {
            let own =
                |s: &String| matches!(s.as_str(), "--private" | "--background" | "--team-write");
            let mut rest = rest.to_vec();
            // The ID comes before the CLI options, whose values depend on the CLI.
            let id = rest
                .iter()
                .position(|s| !own(s))
                .filter(|&i| !rest[i].starts_with('-'))
                .map(|i| rest.remove(i));
            let saved = session::select(id.as_deref())?;
            let options: Vec<_> = rest.iter().filter(|s| !own(s)).cloned().collect();
            ensure!(
                access::resumable(&saved.coordinator, &options),
                "parley resume [id] [--private] [--background] [opcje uprawnień CLI] [--add-dir KATALOG]"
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
            let consultations = rest.last().is_some_and(|s| s == "--consult-only");
            let read_only = rest.last().is_some_and(|s| s == "--read-only");
            // Sessions opened before an upgrade can still pass --team-write.
            let legacy = rest.last().is_some_and(|s| s == "--team-write");
            let rest = if consultations || read_only || legacy {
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
                _ => bail!("invalid team server arguments"),
            };
            let route = super::route::enter(host)?;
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
            let routed_codex = host == "codex" && route.is_some();
            let foreground = if routed_codex {
                super::route::foreground()?
            } else {
                None
            };
            let standby = routed_codex && foreground.is_none();
            let mut team = Team::new(match host {
                "claude" => "Claude Code · MCP",
                "pi" => "Pi · MCP",
                _ => "Codex · MCP",
            })?;
            team.coordinator = host.into();
            if !consultations {
                team.native = access::Access::current(host);
                team.native.refresh();
            }
            team.write = !consultations && !read_only;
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
                loop {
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
                            break;
                        }
                        result => {
                            result?;
                            break;
                        }
                    }
                }
            }
            // MCP owns the request lock, including changes to the bound team.
            let wake = if !consultations && super::wake::enabled(&team) {
                super::wake::listen(&team).unwrap_or_else(|_| {
                    eprintln!("Parley · Budzenie niedostępne. Użyj wait().");
                    None
                })
            } else {
                None
            };
            let result = mcp::serve(team, consultations, wake, foreground);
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
pub(super) fn uuid() -> Result<String> {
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
        .env_remove(access::OPTIONS)
        .env_remove("PARLEY_WAKE")
        .env_remove("PARLEY_PENDING_REQUESTS")
        .env_remove("PARLEY_LAUNCH")
        .env_remove("PARLEY_RUN")
        .env_remove("PARLEY_SCREEN")
        .env_remove("PARLEY_PROJECT")
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF");
    if private {
        cmd.env("PARLEY_PRIVATE", "1");
    } else {
        cmd.env_remove("PARLEY_PRIVATE");
    }
    cmd
}

// Codex gives an MCP server only basic variables and the ones listed by name.
const CODEX_ENV: [&str; 24] = [
    super::route::KEY,
    "PARLEY_LAUNCH",
    "PARLEY_HOOK_ACCESS",
    "PARLEY_WORKER",
    "PARLEY_COORDINATOR",
    "PARLEY_PRIVATE",
    "PARLEY_RUN",
    "PARLEY_PROJECT",
    "PARLEY_LOG",
    "PARLEY_SCREEN",
    "PATH",
    "PI_CODING_AGENT_DIR",
    "CODEX_HOME",
    "CLAUDE_CONFIG_DIR",
    "TERM_PROGRAM",
    "REX_BLOCK",
    "STY",
    "TMUX",
    "TERM",
    "KITTY_WINDOW_ID",
    "HERDR_ENV",
    "HERDR_PANE_ID",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
];

fn codex_team(
    cmd: &mut Command,
    exe: &std::path::Path,
    args: &[&str],
    options: Option<&str>,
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
    let config = format!(
        "mcp_servers.parley_team={{command={},args={},cwd={},{env}env_vars=[{}],tool_timeout_sec=75,required=true}}",
        json!(exe),
        json!(args),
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

// The queue worker already holds the exclusive worktree lock. Configure
// its private coordinator in-process, without a launcher bypass via env.
pub(super) fn service_codex(id: &str) -> Result<Command> {
    let mut cmd = host_command("codex", true);
    codex_team(
        &mut cmd,
        &std::env::current_exe()?,
        &["team", "serve", "--id", id, "--consult-only"],
        None,
    )?;
    Ok(cmd)
}

// A short-lived intermediary is reaped before exec (or starting Pi).
// Its child owns the refresh in a separate session, with no controlling
// terminal. On intermediary exit the system adopts and reaps that child.
fn detach_agy() -> Result<()> {
    let mut cmd = Command::new(std::env::current_exe()?);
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
        _ => false,
    }
}

// A read-only launch also limits later resumes. Keyed by the Parley ID,
// because a new Codex chat gets its native ID only after the first message.
fn limit_file(run_id: &str) -> Result<std::path::PathBuf> {
    Ok(session::private_dir("teams")?.join(format!("{run_id}.read-only")))
}

/// Unknown counts as limited.
pub(super) fn limited(run_id: &str) -> bool {
    limit_file(run_id)
        .and_then(|path| Ok(path.try_exists()?))
        .unwrap_or(true)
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
    let background = take_flag("--background");
    // Legacy spelling is accepted, but cannot lift the native read-only ceiling.
    take_flag("--team-write");
    let worker = std::env::var_os("PARLEY_WORKER").is_some();
    let run_id = match saved.and_then(|s| s.parley_id.as_deref()) {
        Some(id) => {
            ensure!(session::valid_id(id), "invalid Parley ID");
            id.to_owned()
        }
        // A new window can inherit another team's Screen environment.
        None => match std::env::var("PARLEY_SCREEN") {
            Ok(id) if !background && !worker && session::valid_id(&id) => id,
            _ => short_id()?,
        },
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
    if background {
        return super::background::start(host, &cli, private, &run_id, resume);
    }
    let limited = resume.is_some() && limit_file(&run_id)?.try_exists()?;
    if limited && !access::Access::parse(host, &cli).chooses_mode() {
        let mode = match host {
            "claude" => ["--permission-mode", "plan"],
            _ => ["--sandbox", "read-only"],
        };
        cli.splice(0..0, mode.map(String::from));
    }
    // Only explicit launch options count, never a prompt or a configuration file.
    let opts = &cli[..cli.iter().position(|v| v == "--").unwrap_or(cli.len())];
    let interactive = interactive(host, opts);
    let mut native = access::Access::parse(host, opts);
    if !native.unsupported.is_empty() {
        eprintln!(
            "Parley · Te opcje dotyczą tylko zarządcy i nie ograniczą agentów: {}. Zapis całego zespołu wyłączysz przez update({{\"team_permissions\":\"read-only\"}}).",
            native.unsupported.join(", ")
        );
    }
    let claude_version = if host == "claude" && !private && !worker {
        claude::version()?
    } else {
        None
    };
    let lock = super::service::coordinator::worktree_lock(false)?;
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
    if let Some(id) = resume {
        let revoked = session::Store::open(id, true)
            .ok()
            .and_then(|(_, state)| state)
            .is_some_and(|state| state.read_only);
        let mode = if revoked && !read_only {
            "tylko odczyt · team_permissions".into()
        } else {
            native.describe()
        };
        eprintln!("Parley · Uprawnienia zespołu: {mode}");
    }
    let exe = std::env::current_exe()?;
    let mut cmd = host_command(host, private);
    native.attach(&mut cmd)?;
    let options = native.server_options()?;
    super::service::inherit_lock(&mut cmd, &lock);
    let launch = if private || worker {
        None
    } else {
        super::service::events::attach(host, &run_id, resume).unwrap_or_else(|_| {
            eprintln!("Parley · nie udało się włączyć obserwacji zdarzeń");
            None
        })
    };
    if let Some(token) = &launch {
        cmd.env("PARLEY_LAUNCH", token);
    }
    // 2.1.333 added protection against rapid asyncRewake loops.
    let channel = (interactive
        && !private
        && !worker
        && (host != "claude" || claude_version >= Some([2, 1, 333])))
    .then(|| super::wake::channel().ok())
    .flatten();
    if let Some(path) = &channel {
        cmd.env("PARLEY_WAKE", path);
    }
    if host == "codex" && codex::manager(&mut cmd, &mut cli).is_none() {
        eprintln!(
            "Parley · zachowuję ustawienia developer_instructions Codexa. Rola zarządcy może nie dotrzeć."
        );
    }
    let open_monitor = || {
        // exec replaces this process (including its threads). Keep refresh independent
        // of the host and never let it inherit the terminal or MCP streams.
        if config::installed("agy", &config::Registry::new()) {
            let _ = Command::new(&exe)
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
            if read_only {
                args.push("--read-only");
            }
            codex_team(&mut cmd, &exe, &args, options.as_deref())?;
            super::route::install(&mut cmd, host, &run_id, resume, read_only)?;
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
            } else if let Some(token) = &launch {
                json!({"PARLEY_RUN":run_id,"PARLEY_LAUNCH":token})
            } else {
                json!({"PARLEY_RUN":run_id})
            };
            if let Some(path) = &channel {
                env["PARLEY_WAKE"] = json!(path);
            }
            if let Some(value) = &options {
                env[access::OPTIONS] = json!(value);
            }
            let mut args = vec![
                "team",
                "serve",
                "--coordinator",
                "claude",
                &id,
                "--id",
                &run_id,
            ];
            if read_only {
                args.push("--read-only");
            }
            let config =
                json!({"mcpServers":{"parley_team":{"command":exe,"env":env,"args":args}}});
            cmd.arg("--mcp-config").arg(config.to_string());
            if resume.is_none() {
                cmd.arg("--session-id").arg(&id);
            }
            super::route::install(&mut cmd, host, &run_id, Some(&id), read_only)?;
            super::hooks::bind(&mut cmd, Some(&id))?;
            super::hooks::attach(&mut cmd, host, &run_id, private, claude_version)?;
            if let Some((i, start)) = access::settings_value(&cli) {
                let merged = super::hooks::merge(&cmd, &cli[i][start..]);
                if let Some(value) = merged {
                    cli[i].replace_range(start.., &value);
                } else {
                    eprintln!(
                        "Parley · Claude Code używa ostatniego --settings. Twoje ustawienia zastąpią hooki Parley dla tej rozmowy. Późniejsze przejście w plan nie ograniczy agentów. Poproś wtedy zarządcę o update({{\"team_permissions\":\"read-only\"}}). Ustawienia podane w wierszu poleceń jako JSON zachowują hooki."
                    );
                }
            }
            if resume.is_some() {
                cmd.arg("--resume").arg(&id);
            }
        }
        "pi" => {
            ensure!(
                !cli.iter()
                    .any(|arg| arg == "--no-mcp" || arg == "--no-session"),
                "Pi wymaga MCP i zapisu sesji"
            );
            return super::quota::guarded(|| {
                super::route::install(&mut cmd, host, &run_id, resume, read_only)?;
                let mut extension = tempfile::Builder::new()
                    .prefix("parley-")
                    .suffix(".mjs")
                    .tempfile()?;
                super::hooks::attach(&mut cmd, host, &run_id, private, claude_version)?;
                if let Some(value) = &options {
                    cmd.env(access::OPTIONS, value);
                }
                extension.write_all(
                    super::hooks::pi_extension(&exe, &run_id, private, channel.is_some())
                        .as_bytes(),
                )?;
                cmd.arg("--extension").arg(extension.path());
                if let Some(id) = resume {
                    cmd.args(["--session", id]);
                }
                if !private {
                    super::wake::startup(&mut cmd, &run_id, &cli, read_only, resume);
                }
                start_session();
                let result = pi::run(cmd.args(&cli));
                if let Ok(dir) = monitor::directory() {
                    let _ = std::fs::remove_file(dir.join(format!("{}.host", std::process::id())));
                }
                result
            });
        }
        _ => unreachable!(),
    }
    if !private {
        super::wake::startup(&mut cmd, &run_id, &cli, read_only, resume);
    }
    start_session();
    Err(cmd.args(&cli).exec()).with_context(|| format!("starting {host}"))
}

#[test]
fn service_codex_has_no_interactive_manager_override() {
    let command = service_codex("test").unwrap();
    let args = command
        .get_args()
        .map(|s| s.to_str().unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(args.contains("--consult-only"));
    assert!(!args.contains("PARLEY_WAKE"));
    assert!(!args.contains("developer_instructions") && !args.contains("Parley manager"));
}
