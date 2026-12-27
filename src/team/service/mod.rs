//! Per-user service. No ambient session, shell or model in the listener.
mod adapter;
pub(super) mod coordinator;
pub(super) mod events;
mod ipc;
mod runner;
pub(super) use runner::{inherit_lock, inherit_slot};
mod store;
mod units;
use super::{Task, Team, config, db::Db, journal, launcher, project, session};
use anyhow::{Context, Result, bail, ensure};
use ipc::Request;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const HELP: &str = "parley service run [--idle-seconds N]
parley service install|uninstall|status [--dry-run [macos|linux]]
parley service submit PROJEKT ZADANIE KLUCZ
parley service status [ID] | history | result ID | cancel ID
parley wait --json --id ID [--cursor N] [--timeout SEKUNDY]
parley service mcp [--submit]
Konfiguracja i instrukcje w README.md. Brak domyślnych zadań.";

pub(super) fn run(args: &[String]) -> Result<()> {
    let Some((op, rest)) = args.split_first() else {
        println!("{HELP}");
        return Ok(());
    };
    let req = match (op.as_str(), rest) {
        ("--help" | "-h", []) => {
            println!("{HELP}");
            return Ok(());
        }
        ("install" | "uninstall" | "status", [dry, ..]) if dry == "--dry-run" => {
            return units::manage(op, &rest[1..], true);
        }
        ("install" | "uninstall", []) => return units::manage(op, &[], false),
        ("run", []) => return ipc::serve(300),
        ("run", [flag, n]) if flag == "--idle-seconds" => return ipc::serve(n.parse()?),
        ("worker", [id]) => return runner::worker(id),
        ("mcp", []) => return adapter::serve(false),
        ("mcp", [flag]) if flag == "--submit" => return adapter::serve(true),
        ("status", []) => Request::Ping,
        ("status", [id]) => Request::Status { id: id.clone() },
        ("cancel", [id]) => Request::Cancel { id: id.clone() },
        ("history", []) => Request::History,
        ("result", [id]) => Request::Result { id: id.clone() },
        ("submit", [project, task, key]) => Request::Submit {
            project: project.clone(),
            task: task.clone(),
            key: key.clone(),
        },
        ("wait", args) => {
            let result = wait(args);
            if result.is_err() && args.iter().any(|a| a == "--json") {
                println!("{}", json!({"error":"wait_failed","events":[]}));
            }
            return result;
        }
        _ => bail!(HELP),
    };
    println!("{}", ipc::call(&req, false)?);
    Ok(())
}
fn wait(args: &[String]) -> Result<()> {
    let (mut id, mut cursor, mut timeout) = (None, 0, 25u64);
    let mut args = args.iter();
    while let Some(k) = args.next() {
        match k.as_str() {
            "--json" => {}
            "--id" => id = Some(args.next().context(HELP)?.clone()),
            "--cursor" => cursor = args.next().context(HELP)?.parse()?,
            "--timeout" => timeout = args.next().context(HELP)?.parse()?,
            _ => bail!(HELP),
        }
    }
    let id = id.context(HELP)?;
    let start = Instant::now();
    // A restart of the listener cannot disconnect a read-only event consumer.
    let db = store::reader()?;
    loop {
        let out = store::events(&db, &id, cursor, false)?;
        if out["events"] != json!([])
            || out["terminal"] == true
            || start.elapsed() >= Duration::from_secs(timeout)
        {
            println!("{out}");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(feature = "desktop")]
pub(super) fn desktop_plans() -> Result<Value> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut plans = Vec::new();
    for (project, policy) in store::policy()? {
        if !session::valid_id(&project) {
            continue;
        }
        for (task, plan) in policy.tasks {
            if session::valid_id(&task) && policy.path.is_absolute() {
                // Detect edits while a human reviews a submission. The daemon
                // remains authoritative and checks its policy on every submit.
                let mut revision = DefaultHasher::new();
                policy.path.hash(&mut revision);
                serde_json::to_vec(&plan)?.hash(&mut revision);
                plans.push(json!({"project":project,"task":task,
                    "revision":revision.finish().to_string(), "write": matches!(plan, store::Plan::Coordinator{..})}));
            }
        }
    }
    Ok(json!(plans))
}
