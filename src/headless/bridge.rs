//! `parley __bridge` — most MCP stdio → HTTP brokera.
//!
//! Dla agentów, którym nie da się wstrzyknąć konfiguracji MCP per-sesja flagą ani
//! zmienną (np. `agy`: serwery MCP tylko z plików globalnych/pluginów). Plik pluginu
//! jest statyczny i wskazuje na ten most; tożsamość sesji (id, port, token) przychodzi
//! ze środowiska ustawionego przez wrapper — agent przekazuje je procesom serwerów MCP.
//!
//! Bez zmiennych parley (agent uruchomiony poza wrapperem) most zgłasza się jako
//! pusty serwer bez narzędzi, żeby zwykła sesja nie widziała martwych narzędzi.
use std::io::{BufRead, Write};

use serde_json::{json, Value};

pub const ENV_ID: &str = "PARLEY_AGENT_ID";
pub const ENV_PORT: &str = "PARLEY_PORT";
pub const ENV_TOKEN: &str = "PARLEY_TOKEN";

struct Target {
    url: String,
    id: String,
    token: String,
}

fn target_from_env() -> Option<Target> {
    let id = std::env::var(ENV_ID).ok().filter(|s| !s.is_empty())?;
    let port: u16 = std::env::var(ENV_PORT).ok()?.parse().ok()?;
    let token = std::env::var(ENV_TOKEN).ok().filter(|s| !s.is_empty())?;
    Some(Target { url: format!("http://127.0.0.1:{port}/mcp"), id, token })
}

/// Wyciąga komunikaty JSON-RPC z odpowiedzi brokera: albo czysty JSON, albo strumień
/// SSE (linie `data: {...}`; puste `data:` to keep-alive). Każdy wynik to jedna linia.
pub fn extract_messages(content_type: &str, body: &str) -> Vec<String> {
    let reserialize = |raw: &str| -> Option<String> {
        let v: Value = serde_json::from_str(raw.trim()).ok()?;
        serde_json::to_string(&v).ok()
    };
    if content_type.contains("text/event-stream") {
        body.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(reserialize)
            .collect()
    } else {
        reserialize(body).into_iter().collect()
    }
}

/// Odpowiedź mostu, gdy nie ma brokera (agent poza wrapperem): pusty serwer MCP.
/// `None` dla notyfikacji (bez `id`) — na nie się nie odpowiada.
pub fn offline_reply(req: &Value) -> Option<Value> {
    let id = req.get("id").filter(|v| !v.is_null())?.clone();
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let result = match method {
        "initialize" => json!({
            "protocolVersion": req.pointer("/params/protocolVersion").cloned()
                .unwrap_or_else(|| json!("2025-03-26")),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "parley", "version": env!("CARGO_PKG_VERSION") },
        }),
        "tools/list" => json!({ "tools": [] }),
        "ping" => json!({}),
        _ => {
            return Some(json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": "parley bridge: not connected to a broker" }
            }));
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn error_reply(req: &Value, message: &str) -> Option<Value> {
    let id = req.get("id").filter(|v| !v.is_null())?.clone();
    Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": message } }))
}

pub fn run() -> anyhow::Result<()> {
    let target = target_from_env();
    let client = reqwest::blocking::Client::builder().timeout(None).build()?;
    let mut session: Option<String> = None;
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };

        let replies: Vec<String> = match &target {
            None => offline_reply(&req).map(|v| v.to_string()).into_iter().collect(),
            Some(t) => {
                let mut rb = client
                    .post(&t.url)
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
                    .header("X-Agent-Id", &t.id)
                    .header("X-Parley-Token", &t.token);
                if let Some(s) = &session {
                    rb = rb.header("mcp-session-id", s);
                }
                match rb.body(line.clone()).send() {
                    Ok(resp) => {
                        if let Some(s) =
                            resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok())
                        {
                            session = Some(s.to_string());
                        }
                        let ctype = resp
                            .headers()
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let status = resp.status();
                        let body = resp.text().unwrap_or_default();
                        let msgs = extract_messages(&ctype, &body);
                        if msgs.is_empty() && !status.is_success() {
                            error_reply(&req, &format!("parley broker returned HTTP {status}"))
                                .map(|v| v.to_string())
                                .into_iter()
                                .collect()
                        } else {
                            msgs
                        }
                    }
                    Err(e) => error_reply(&req, &format!("parley broker unreachable: {e}"))
                        .map(|v| v.to_string())
                        .into_iter()
                        .collect(),
                }
            }
        };
        for r in replies {
            writeln!(out, "{r}")?;
        }
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_body_yields_only_json_data_lines() {
        let body = "data: \nid: 0\nretry: 3000\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\nid: 1\n\n";
        assert_eq!(
            extract_messages("text/event-stream", body),
            vec![r#"{"id":1,"jsonrpc":"2.0","result":{}}"#.to_string()]
        );
    }

    #[test]
    fn json_body_is_collapsed_to_one_line() {
        let body = "{\n  \"jsonrpc\": \"2.0\",\n  \"id\": 7,\n  \"result\": {}\n}";
        let out = extract_messages("application/json", body);
        assert_eq!(out.len(), 1);
        assert!(!out[0].contains('\n'));
    }

    #[test]
    fn empty_body_yields_nothing() {
        assert!(extract_messages("", "").is_empty());
    }

    #[test]
    fn offline_exposes_no_tools() {
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}});
        let r = offline_reply(&init).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
        assert_eq!(offline_reply(&list).unwrap()["result"]["tools"], json!([]));
    }

    #[test]
    fn offline_ignores_notifications_and_rejects_calls() {
        let note = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        assert!(offline_reply(&note).is_none());
        let call = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{}});
        assert!(offline_reply(&call).unwrap().get("error").is_some());
    }
}
