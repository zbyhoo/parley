//! Start just one interactive coordinator. Its MCP server is scoped to this
//! invocation. The optional sibling monitor receives the same Parley ID.
use super::{Team, config, demo, journal, mcp, monitor, pane, session};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::Command;

pub const HOSTS: [&str; 3] = ["claude", "codex", "pi"];

const HELP: &str = "parley  ·  jeden czat i zespół agentów

  parley                         Wybierz zainstalowanego koordynatora
  parley codex [argumenty]       Codex
  parley claude [argumenty]      Claude Code
  parley pi [argumenty]          Pi z obsługą MCP
  parley models [--json]         Lokalne katalogi CLI i modeli
  parley models --refresh        Odśwież katalog przez agy models
  parley monitor [id|--all]      Wybierz zespół lub pokaż wszystkie
  parley monitor --once [id]     Jednorazowy podgląd
  parley codex --no-monitor      Bez automatycznego panelu w Rex i Herdr
  parley logs [id]               Historia zespołu (domyślnie ostatni log)
  parley logs [id] --agent NAME  Historia agenta, opcjonalnie --json
  parley logs [id] --path        Ścieżka do pliku JSONL
  parley sessions                Zapisane zespoły w tym katalogu
  parley resume [id]             Wznów zespół i czat koordynatora
  parley demo [model]            Przykładowe zadanie dla dwóch agentów Pi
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
    let data = config::models(&reg)?;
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
    let names = config::backends(&reg);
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
    if args.iter().any(|a| a == "--refresh")
        && let Err(e) = config::refresh_agy(&reg)
    {
        eprintln!("Parley · {e}. Pozostawiam poprzedni katalog Antigravity.");
    }
    let data = config::models(&reg)?;
    if args.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&data)?);
        return Ok(());
    }
    for (name, entry) in data.as_object().unwrap() {
        let role = if entry["installed"] != true {
            "brak w PATH"
        } else if entry["coordinator"] == true {
            "koordynator + podagent"
        } else {
            "podagent"
        };
        println!(
            "\n  {name:<10} {role}   ·   {}",
            entry["source"].as_str().unwrap_or_default()
        );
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
                "  (domyślny)"
            } else {
                ""
            };
            println!("    {id}{selected}");
        }
    }
    println!("\n  Dane lokalne. Dostęp konta i gotowość modelu nie zostały sprawdzone.");
    Ok(())
}

pub(crate) fn run(args: &[String], alias: bool) -> Result<()> {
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
        "logs" => journal::show(rest),
        "sessions" if rest.is_empty() => session::list(),
        "demo" if rest.len() <= 1 => demo(rest.first().cloned()),
        "resume" if rest.len() <= 1 => {
            let saved = session::select(rest.first().map(String::as_str))?;
            launch(&saved.coordinator, &[], Some(&saved), auto)
        }
        "serve" if alias => {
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
            let mut team = Team::new(match host {
                "claude" => "Claude Code · MCP",
                "pi" => "Pi · MCP",
                _ => "Codex · MCP",
            })?;
            team.coordinator = host.into();
            if let Some(id) = run_id {
                team.id = id;
            }
            if let Some(id) = id {
                team.bind(id, existing)?;
            }
            mcp::serve(team)
        }
        host if HOSTS.contains(&host) => {
            let separator = rest.first().is_some_and(|s| s == "--");
            ensure!(
                !alias || rest.is_empty() || separator,
                "parley team {host} -- [arguments]"
            );
            launch(host, &rest[usize::from(separator)..], None, auto)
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

fn launch(host: &str, cli: &[String], saved: Option<&session::Resume>, auto: bool) -> Result<()> {
    let resume = saved.map(|s| s.id.as_str());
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
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(host);
    cmd.env_remove("PARLEY_DIR").env_remove("PARLEY_SELF");
    let open_monitor = || {
        if io::stderr().is_terminal() {
            eprintln!("[parley] {host} · {run_id}   /   parley monitor {run_id}");
        }
        if auto {
            pane::automatic(host, cli, &exe, &run_id);
        }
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
            let config = format!(
                "mcp_servers.parley_team={{command={},args={},cwd={},env_vars=[\"PATH\",\"PI_CODING_AGENT_DIR\",\"CODEX_HOME\",\"CLAUDE_CONFIG_DIR\",\"PARLEY_LOG\"],required=true}}",
                json!(exe),
                json!(args),
                json!(std::env::current_dir()?)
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
            let config = json!({"mcpServers":{"parley_team":{"command":exe,"args":["team","serve","--coordinator","claude",id,"--id",run_id]}}});
            cmd.arg("--mcp-config")
                .arg(config.to_string())
                .arg(if resume.is_some() {
                    "--resume"
                } else {
                    "--session-id"
                })
                .arg(&id);
        }
        "pi" => {
            ensure!(
                !cli.iter()
                    .any(|arg| arg == "--no-mcp" || arg == "--no-session"),
                "Pi wymaga MCP i zapisu sesji"
            );
            let mut extension = tempfile::Builder::new()
                .prefix("parley-")
                .suffix(".mjs")
                .tempfile()?;
            writeln!(
                extension,
                "export default function(pi) {{\n  pi.on('session_start', (_, ctx) => {{\n    pi.registerMcpServer('parley_team', {{command: {}, args: ['team','serve','--coordinator','pi',ctx.sessionManager.getSessionId(),'--id','{run_id}'], exposure: 'direct'}});\n  }});\n}}",
                json!(exe)
            )?;
            cmd.arg("--extension").arg(extension.path());
            if let Some(id) = resume {
                cmd.args(["--session", id]);
            }
            open_monitor();
            let result = cmd.args(cli).status().context("starting Pi")?;
            ensure!(result.success(), "pi: {result}");
            return Ok(());
        }
        _ => unreachable!(),
    }
    open_monitor();
    Err(cmd.args(cli).exec()).with_context(|| format!("starting {host}"))
}
