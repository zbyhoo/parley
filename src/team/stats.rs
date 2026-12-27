//! Aggregations never read prompts or bodies from memory.
use super::journal;
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::Path;

#[derive(Default, Serialize)]
struct Metric {
    turns: u64,
    done: u64,
    failed: u64,
    timeout: u64,
    interrupted: u64,
    reported: u64,
    input: u64,
    output: u64,
    cached: u64,
    total: u64,
    tools: u64,
    duration_ms: u64,
}
/// For agents over MCP. Skips private sessions and events from versions that did
/// not record visibility. The user's own views count everything.
pub fn data() -> Result<Value> {
    collect(&journal::directory()?, true)
}

fn collect(dir: &Path, shared_only: bool) -> Result<Value> {
    let mut groups = BTreeMap::new();
    for f in std::fs::read_dir(dir)?.flatten() {
        if !f.file_type()?.is_file() || f.path().extension().is_none_or(|x| x != "jsonl") {
            continue;
        }
        let Ok(file) = journal::open(&f.path(), false) else {
            continue;
        };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["event"] != "turn_finished" || (shared_only && v["shared"] != true) {
                continue;
            }
            let field = |k: &str| {
                v[format!("reported_{k}")]
                    .as_str()
                    .or(v[k].as_str())
                    .unwrap_or("—")
                    .to_string()
            };
            let mut key = (field("backend"), field("model"), field("effort"));
            if key.0 == "agy"
                && key.2 == "—"
                && let Some(level) = super::agent::agy_effort(&key.1)
            {
                key.2 = level.to_owned();
            }
            let m: &mut Metric = groups.entry(key).or_default();
            m.turns += 1;
            match v["status"].as_str() {
                Some("done") => m.done += 1,
                Some("timeout") => m.timeout += 1,
                Some("failed") => m.failed += 1,
                _ => m.interrupted += 1,
            }
            m.duration_ms += v["duration_ms"].as_u64().unwrap_or_default();
            m.tools += v["tools"].as_u64().unwrap_or_default();
            if v["usage"].is_object() {
                m.reported += 1;
                let tokens = |k: &str| v["usage"][k].as_u64().unwrap_or(0);
                m.input += tokens("input");
                m.cached += tokens("cached");
                m.output += tokens("output");
                m.total += tokens("total");
            }
        }
    }
    let mut rows = vec![];
    for ((backend, model, effort), m) in groups {
        let mut v = json!(m);
        v["backend"] = json!(backend);
        v["model"] = json!(model);
        v["effort"] = json!(effort);
        v["mean_ms"] = json!(m.duration_ms / m.turns);
        rows.push(v)
    }
    Ok(json!(rows))
}
pub fn lines(width: usize) -> Result<Vec<String>> {
    let mut lines = vec![];
    let values = collect(&journal::directory()?, false)?;
    let rows = values.as_array().unwrap();
    let max = rows
        .iter()
        .filter_map(|v| v["total"].as_u64())
        .max()
        .unwrap_or(0)
        .max(1);
    for v in rows {
        let field = |k: &str| v[k].as_str().unwrap_or("—").replace(char::is_control, " ");
        lines.push(format!(
            " {}  ·  {}  /  {}",
            field("backend"),
            field("model"),
            field("effort")
        ));
        lines.push(format!(
            "   ✓ {}/{}   błędy {}   limit {}   przerwane {}   ø {} ms",
            v["done"], v["turns"], v["failed"], v["timeout"], v["interrupted"], v["mean_ms"]
        ));
        if v["reported"] == 0 {
            lines.push("   brak danych o tokenach".into())
        } else {
            let slots = width.saturating_sub(20).min(42);
            let fill = (v["total"].as_u64().unwrap_or_default() as f64 / max as f64 * slots as f64)
                .round() as usize;
            lines.push(format!(
                "   {}{}  {} tok.",
                "█".repeat(fill),
                "░".repeat(slots - fill),
                v["total"]
            ));
            lines.push(format!(
                "   ↓ {}  cache {}  ↑ {}   raporty {}/{}",
                v["input"], v["cached"], v["output"], v["reported"], v["turns"]
            ));
        }
    }
    if lines.is_empty() {
        lines.push(" Brak zakończonych tur w dziennikach projektu.".into())
    }
    Ok(lines)
}
pub fn show(args: &[String]) -> Result<()> {
    if args == ["--json"] {
        println!("{}", collect(&journal::directory()?, false)?)
    } else {
        ensure!(args.is_empty(), "parley stats [--json]");
        println!(
            " PODAGENCI   /   zakończone procesy · projekt\n{}",
            lines(68)?.join("\n")
        );
    }
    Ok(())
}

#[test]
fn agents_see_only_turns_recorded_as_shared() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let mut file = journal::open(&dir.path().join("log.jsonl"), true).unwrap();
    // Visibility belongs to each event, a session can be resumed as private.
    for (shared, total) in [
        (json!(true), 1),
        (json!(false), 10),
        (json!(null), 100),
        (json!("true"), 1000),
    ] {
        let mut row = json!({"event":"turn_finished","backend":"b","model":"m","effort":"e",
            "status":"done","usage":{"total":total}});
        if !shared.is_null() {
            row["shared"] = shared;
        }
        writeln!(file, "{row}").unwrap();
    }
    for (shared_only, turns, total) in [(true, 1, 1), (false, 4, 1111)] {
        let rows = collect(dir.path(), shared_only).unwrap();
        assert_eq!(rows[0]["turns"], turns);
        assert_eq!(rows[0]["total"], total);
    }
}
