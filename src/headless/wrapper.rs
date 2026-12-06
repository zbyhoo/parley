//! Orkiestracja wrappera headless: register → spawn PTY proxy → long-poll → deregister.
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};

use crate::headless::discovery::{ensure_broker, BrokerInfo};
use crate::headless::proxy::{Proxy, ProxyHandle};

pub fn run(as_id: Option<String>, command: Vec<String>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let state_dir = crate::headless::state_dir(&cwd)?;
    // `.parley/` trzyma token brokera i treść rozmów — nie może trafić do repo.
    if let Err(e) = crate::hygiene::ensure_gitignore(&cwd) {
        eprintln!("[parley] warning: failed to update .gitignore: {e}");
    }
    let self_exe = std::env::current_exe()?;
    let info = ensure_broker(&state_dir, &cwd, &self_exe)?;

    let binary = command.first().context("empty command")?.clone();
    let id = register(&info, &binary, as_id.as_deref())?;
    let quiet = std::env::var_os("PARLEY_QUIET").is_some();
    let lang = detect_lang();
    if !quiet {
        eprintln!("{}", banner(&id, &command, &lang));
    }

    // MCP injection — trzy style wg binarki:
    //   codex*    → inline flagi `-c`
    //   opencode* → env OPENCODE_CONFIG_CONTENT (opencode nie ma flagi --mcp-config)
    //   agy*      → projektowy plugin z mostem stdio (`parley __bridge`) + env z id/port/token
    //   reszta (claude) → plik JSON + flaga --mcp-config
    let base = Path::new(&binary).file_name().and_then(|s| s.to_str()).unwrap_or(&binary);
    let mut full = command.clone();
    let mut env: Vec<(String, String)> = Vec::new();
    let mut reply_tool = "the send_to_peer tool";
    if base.starts_with("agy") || base.starts_with("antigravity") {
        use crate::headless::bridge::{ENV_ID, ENV_PORT, ENV_TOKEN};
        crate::config::write_agy_plugin(&cwd, &self_exe)
            .map_err(|e| anyhow::anyhow!("write_agy_plugin: {e}"))?;
        // Plugin zawiera ścieżkę binarki z tej maszyny — nie do repo.
        let entry = format!("{}/", crate::config::AGY_PLUGIN_DIR);
        if let Err(e) = crate::hygiene::ensure_gitignore_entry(&cwd, &entry) {
            eprintln!("[parley] warning: failed to update .gitignore: {e}");
        }
        // agy startuje serwery MCP dopiero przy pierwszej rozmowie, więc w pierwszej
        // turze model może nie mieć narzędzia na liście — podajemy mu nazwę serwera.
        reply_tool = "the send_to_peer tool of the \"parley_peers\" MCP server";
        env.push((ENV_ID.into(), id.clone()));
        env.push((ENV_PORT.into(), info.port.to_string()));
        env.push((ENV_TOKEN.into(), info.token.clone()));
    } else if base.starts_with("opencode") {
        env.push((
            "OPENCODE_CONFIG_CONTENT".into(),
            crate::config::opencode_config_content(&id, info.port, &info.token),
        ));
    } else {
        let cfg_path = state_dir.join(format!("mcp-{id}.json"));
        if !base.starts_with("codex") {
            crate::config::write_mcp_config_json(&cfg_path, &id, info.port, &info.token)
                .map_err(|e| anyhow::anyhow!("write_mcp_config_json: {e}"))?;
        }
        let extra = crate::config::mcp_args_for(&binary, &id, info.port, &info.token, &cfg_path);
        full.extend(extra);
    }

    // Powitanie widoczne w samym agencie: jego pierwszy prompt (oficjalny argument
    // startowy CLI, więc agent sam obsłuży wcześniej dialogi zaufania). Tylko gdy
    // użytkownik nie podał własnych argumentów — nie mieszamy się w `resume` itp.
    if !quiet && command.len() == 1 {
        let args = greeting_args(base, &greeting(&id, &binary, &lang));
        for (i, a) in args.into_iter().enumerate() {
            full.insert(1 + i, a);
        }
    }

    let (handle, proxy_child) = Proxy::spawn(&full, &cwd, &env)?;

    // Long-poll thread gets a clone of the handle (no shared ownership of child).
    let stop = Arc::new(AtomicBool::new(false));
    let _poll_handle = {
        let info = info.clone();
        let id = id.clone();
        let poll_handle_clone = handle.clone();
        let stop = Arc::clone(&stop);
        let binary = binary.clone();
        std::thread::spawn(move || {
            poll_loop(&info, &id, &binary, reply_tool, &poll_handle_clone, &stop)
        })
    };

    // Main thread owns the child; blocks here until agent exits.
    let code = proxy_child.wait();

    // Set stop flag so the poll thread exits its loop, then deregister.
    // We do NOT join the poll thread: it may be mid-long-poll (up to 30 s).
    // process::exit tears down the abandoned thread immediately, so we exit promptly.
    stop.store(true, Ordering::SeqCst);
    let _ = deregister(&info, &id);
    std::process::exit(code);
}

fn register(info: &BrokerInfo, binary: &str, as_id: Option<&str>) -> Result<String> {
    let url = format!("http://127.0.0.1:{}/register?token={}", info.port, info.token);
    let body = serde_json::json!({ "binary": binary, "as": as_id });
    let resp: serde_json::Value = reqwest::blocking::Client::new()
        .post(&url).json(&body).send()?.json()?;
    if resp.get("error").and_then(|v| v.as_str()) == Some("collision") {
        anyhow::bail!("id '{}' already in use", as_id.unwrap_or(binary));
    }
    if let Some(id) = resp.get("id").and_then(|v| v.as_str()) {
        return Ok(id.to_string());
    }
    anyhow::bail!("register failed: {resp}")
}

fn deregister(info: &BrokerInfo, id: &str) -> Result<()> {
    let url = format!("http://127.0.0.1:{}/deregister?token={}", info.port, info.token);
    reqwest::blocking::Client::new()
        .post(&url)
        .json(&serde_json::json!({ "id": id }))
        .send()?;
    Ok(())
}

/// Język komunikatów parley: `PARLEY_LANG`, potem locale systemu; domyślnie angielski.
fn detect_lang() -> String {
    ["PARLEY_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

/// Baner startowy: że to parley, pod jakim id agent jest widoczny i jak to id zmienić.
fn banner(id: &str, command: &[String], lang: &str) -> String {
    let cmd = command.join(" ");
    if lang.to_lowercase().starts_with("pl") {
        format!(
            "[parley] Ten agent działa pod parley i może rozmawiać z innymi agentami w tym katalogu.\r\n\
             [parley] Nazywa się: {id}\r\n\
             [parley] Inna nazwa: uruchom  parley --as <nazwa> {cmd}\r\n\
             [parley] Napisz agentowi np. „wyślij do <nazwa>: …” albo „pokaż listę peerów”."
        )
    } else {
        format!(
            "[parley] This agent runs under parley and can talk to other agents in this directory.\r\n\
             [parley] Its name is: {id}\r\n\
             [parley] Different name: start it with  parley --as <name> {cmd}\r\n\
             [parley] Ask the agent e.g. \"send to <name>: ...\" or \"list peers\"."
        )
    }
}

/// Pierwszy prompt agenta: prosi go, żeby sam przedstawił użytkownikowi parley.
fn greeting(id: &str, cmd: &str, lang: &str) -> String {
    if lang.to_lowercase().starts_with("pl") {
        format!(
            "[parley] Uruchomiono Cię pod parley jako „{id}”. Możesz rozmawiać z innymi agentami \
             w tym katalogu narzędziami list_peers i send_to_peer, a nazwę zmieniasz \
             narzędziem set_name. Teraz nie wywołuj żadnych \
             narzędzi. Odpowiedz użytkownikowi po polsku, w 3 krótkich punktach: (1) parley \
             działa i nazywasz się „{id}”; (2) nazwę można zmienić w każdej chwili, pisząc Ci \
             „zmień nazwę na <nazwa>” (albo przy starcie: `parley --as <nazwa> {cmd}`); (3) może Ci napisać np. „wyślij do <nazwa>: …” albo \
             „pokaż listę agentów”."
        )
    } else {
        format!(
            "[parley] You were started under parley as \"{id}\". You can talk to other agents in \
             this directory with the list_peers and send_to_peer tools, and rename yourself with \
             set_name. Do not call any tools \
             now. Reply to the user in 3 short bullet points: (1) parley is running and your \
             name is \"{id}\"; (2) the name can be changed any time by telling you \
             \"rename yourself to <name>\" (or at start: `parley --as <name> {cmd}`); (3) they can ask you e.g. \"send to <name>: ...\" or \
             \"list the agents\"."
        )
    }
}

/// Argumenty CLI przekazujące prompt startowy danemu agentowi (wstawiane zaraz po
/// binarce: flagi `--mcp-config`/`--allowedTools` claude są wieloargumentowe i
/// połknęłyby prompt podany po nich). Pusto = agent bez znanego sposobu.
fn greeting_args(base: &str, text: &str) -> Vec<String> {
    if base.starts_with("agy") || base.starts_with("antigravity") {
        vec!["-i".into(), text.into()]
    } else if base.starts_with("codex") || base.starts_with("claude") {
        vec![text.into()]
    } else {
        vec![]
    }
}

/// Tekst wstrzykiwany agentowi dla wiadomości od peera.
fn incoming_text(from: &str, text: &str, reply_tool: &str) -> String {
    format!("[incoming message from {from} — to reply, call {reply_tool} with to=\"{from}\"]: {text}")
}

fn poll_loop(
    info: &BrokerInfo,
    id: &str,
    binary: &str,
    reply_tool: &str,
    handle: &ProxyHandle,
    stop: &AtomicBool,
) {
    let url = format!("http://127.0.0.1:{}/poll/{id}?token={}", info.port, info.token);
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    while !stop.load(Ordering::SeqCst) {
        match client.get(&url).send().and_then(|r| r.json::<serde_json::Value>()) {
            Ok(v) => {
                // Broker nas nie zna (zreapował lub wyrejestrował to id): wróć pod
                // to samo id — konfiguracja MCP agenta ma je na stałe. Bez tego
                // /poll wraca natychmiast i pętla kręci się na pełnym CPU.
                if v.get("gone").and_then(|g| g.as_bool()) == Some(true) {
                    if register(info, binary, Some(id)).is_err() {
                        std::thread::sleep(Duration::from_secs(2));
                    }
                    continue;
                }
                if let Some(msg) = v.get("message").filter(|m| !m.is_null()) {
                    let from = msg.get("from").and_then(|s| s.as_str()).unwrap_or("peer");
                    let text = msg.get("text").and_then(|s| s.as_str()).unwrap_or("");
                    let kind = msg.get("kind").and_then(|s| s.as_str()).unwrap_or("peer");
                    let injected = if kind == "system" {
                        text.to_string()
                    } else {
                        incoming_text(from, text, reply_tool)
                    };
                    handle.inject(&injected);
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_names_peer_and_rename_command_in_user_language() {
        let cmd = vec!["codex".to_string(), "resume".to_string()];
        let pl = banner("codex-2", &cmd, "pl_PL.UTF-8");
        assert!(pl.contains("Nazywa się: codex-2"));
        assert!(pl.contains("parley --as <nazwa> codex resume"));
        let en = banner("codex-2", &cmd, "en_US.UTF-8");
        assert!(en.contains("Its name is: codex-2"));
        assert!(en.contains("parley --as <name> codex resume"));
        // Nieznany/pusty język → angielski.
        assert_eq!(banner("a", &cmd, ""), banner("a", &cmd, "de_DE"));
    }

    #[test]
    fn greeting_args_per_agent() {
        assert_eq!(greeting_args("agy", "hi"), vec!["-i", "hi"]);
        assert_eq!(greeting_args("codex", "hi"), vec!["hi"]);
        assert_eq!(greeting_args("claude", "hi"), vec!["hi"]);
        assert!(greeting_args("opencode", "hi").is_empty());
    }

    #[test]
    fn greeting_carries_id_and_rename_command() {
        let pl = greeting("agy-2", "agy", "pl");
        assert!(pl.contains("„agy-2”") && pl.contains("parley --as <nazwa> agy"));
        let en = greeting("agy-2", "agy", "en_US.UTF-8");
        assert!(en.contains("\"agy-2\"") && en.contains("parley --as <name> agy"));
    }

    #[test]
    fn incoming_text_names_sender_and_reply_tool() {
        let t = incoming_text("codex", "hi", "the send_to_peer tool");
        assert_eq!(
            t,
            "[incoming message from codex — to reply, call the send_to_peer tool with to=\"codex\"]: hi"
        );
    }
}
