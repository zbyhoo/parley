//! A separate stdio adapter. Never bind a coordinator session or import team tools.
use super::*;
use std::io::{BufRead, Read, Write};

fn tools(write: bool) -> Value {
    let text = json!({"type":"string"});
    let tool = |name: &str, desc: &str, fields: Value, required: Value| json!({"name":name,"description":desc,"inputSchema":{"type":"object","properties":fields,"additionalProperties":false,"required":required}});
    let mut tools = vec![
        tool(
            "status",
            "Stan dozwolonego zadania",
            json!({"id":text}),
            json!(["id"]),
        ),
        tool(
            "events",
            "Zdarzenia dozwolonego zadania po kursorze",
            json!({"id":text,"cursor":{"type":"integer","minimum":0}}),
            json!(["id"]),
        ),
    ];
    if write {
        tools.push(tool(
            "submit",
            "Zleć gotowe zadanie. Użyj tego samego klucza przy ponowieniu.",
            json!({"project":text,"task":text,"key":text}),
            json!(["project", "task", "key"]),
        ))
    }
    json!({"tools":tools})
}
fn call(params: &Value, write: bool) -> Result<Value> {
    let name = params["name"].as_str().context("name")?;
    if !matches!(name, "status" | "events") && !(write && name == "submit") {
        let reason = if name == "submit" {
            "Zlecanie wymaga uruchomienia adaptera z --submit."
        } else {
            "Narzędzie niedostępne w adapterze usługi."
        };
        return Err(ipc::Refusal(reason.into()).into());
    }
    let mut args = params["arguments"].as_object().context("args")?.clone();
    ensure!(args.insert("op".into(), json!(name)).is_none(), "op");
    ipc::call(&serde_json::from_value(Value::Object(args))?, true)
}
pub fn serve(write: bool) -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut out = std::io::stdout().lock();
    loop {
        let mut line = Vec::new();
        if input.by_ref().take(16384).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        ensure!(line.last() == Some(&b'\n'), "frame");
        let Ok(q) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let Some(id) = q.get("id").filter(|id| id.is_string() || id.is_number()) else {
            continue;
        };
        if q["jsonrpc"] != "2.0" {
            continue;
        }
        let mut response = json!({"id":id,"jsonrpc":"2.0"});
        let p = &q["params"];
        match q["method"].as_str() {
            Some("initialize") => {
                response["result"] = json!({"protocolVersion":p["protocolVersion"].as_str().filter(|v|matches!(*v,"2024-11-05"|"2025-03-26"|"2025-06-18")).unwrap_or("2025-11-25"),"capabilities":{"tools":{}},"serverInfo":{"name":"parley_service","version":env!("CARGO_PKG_VERSION")}})
            }
            Some("ping") => response["result"] = json!({}),
            Some("tools/list") => response["result"] = tools(write),
            Some("tools/call") => {
                let result = call(p, write);
                let error = result.is_err();
                let text = match result {
                    Ok(value) => value.to_string(),
                    Err(e) if e.is::<store::ChoiceError>() || e.is::<ipc::Refusal>() => {
                        e.to_string()
                    }
                    Err(_) => "Niepoprawne argumenty lub brak połączenia z usługą.".into(),
                };
                response["result"] =
                    json!({"isError":error,"content":[{"type":"text","text":text}]});
            }
            _ => response["error"] = json!({"code":-32601,"message":"Method not found"}),
        }
        writeln!(out, "{response}")?;
        out.flush()?;
    }
}
