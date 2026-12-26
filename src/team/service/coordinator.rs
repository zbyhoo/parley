//! One private Codex turn. The runner owns stdin, process group and outcome.
//! Only the ordinary team server can attest to the end of consultations.
use super::*;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ExitStatus, Stdio};

pub(super) fn validate_path(path: &Path) -> Result<()> {
    ensure!(path.canonicalize()?.as_os_str() == path.as_os_str(), "path");
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME")?).canonicalize()?;
    let codex = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));
    for protected in [
        store::dir()?.canonicalize()?.parent().unwrap().to_owned(),
        home.join(".config/parley"),
        codex,
        std::env::current_exe()?,
    ] {
        let protected = protected.canonicalize().unwrap_or(protected);
        ensure!(
            !path.starts_with(&protected) && !protected.starts_with(path),
            "protected"
        );
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        if let Ok(exe) = dir.join("codex").canonicalize() {
            ensure!(!exe.starts_with(path), "codex");
        }
    }
    Ok(())
}

// Ordinary Parley sessions can coexist. Only a queued writer needs exclusivity.
pub(in crate::team) fn worktree_lock(write: bool) -> Result<File> {
    let lock = journal::open(
        &super::super::monitor::directory()?.join("coordinator.lock"),
        true,
    )?;
    if write {
        lock.try_lock()
    } else {
        lock.try_lock_shared()
    }
    .context("Katalog zajęty przez innego koordynatora Parley")?;
    Ok(lock)
}

// Codex can probe and reopen the same server. An earlier clean shutdown
// must never mask an interrupted second instance.
pub(in crate::team) fn begin_consultations(id: &str) -> Result<String> {
    let server = launcher::uuid()?;
    runner::retry_busy(|| {
        store::database()?.run(
            "INSERT INTO consultations(id,server,state) VALUES(?,?,'active')",
            &[id, &server],
        )
    })?;
    Ok(server)
}

pub(in crate::team) fn finish_consultations(team: Team, server: &str) -> Result<()> {
    let id = team.id.clone();
    let state = if team
        .jobs
        .iter()
        .any(|j| j.info["status"] == "needs_confirmation")
    {
        "needs_decision"
    } else if team
        .jobs
        .iter()
        .all(|j| matches!(j.info["status"].as_str(), Some("idle" | "done")))
    {
        "finished"
    } else {
        "uncertain"
    };
    drop(team);
    runner::retry_busy(|| {
        store::database()?.run(
            "UPDATE consultations SET state=? WHERE id=? AND server=?",
            &[state, &id, server],
        )
    })
}

fn stop(child: &mut Child) -> Result<()> {
    // The unreaped leader pins its process group through escalation.
    let group = -(child.id() as i32);
    unsafe {
        libc::kill(group, libc::SIGTERM);
    }
    std::thread::sleep(Duration::from_millis(300));
    unsafe {
        libc::kill(group, libc::SIGKILL);
    }
    child.wait()?;
    Ok(())
}

pub(super) fn run(db: &Db, id: &str, prompt: &str) -> Result<(&'static str, Value)> {
    let Ok(lock) = worktree_lock(true) else {
        return Ok(("denied", Value::Null));
    };
    let dir = store::dir()?;
    let mut input = tempfile::tempfile_in(&dir)?;
    input.write_all(prompt.as_bytes())?;
    input.rewind()?;
    let mut output = tempfile::tempfile_in(&dir)?;
    let mut cmd = launcher::service_codex(id)?;
    cmd.args([
        "exec",
        "--json",
        "--sandbox",
        "workspace-write",
        "--ephemeral",
        "-c",
        r#"approval_policy="never""#,
        "-c",
        "sandbox_workspace_write.writable_roots=[]",
        "-c",
        "sandbox_workspace_write.network_access=false",
        "-c",
        "sandbox_workspace_write.exclude_slash_tmp=true",
        "-c",
        "sandbox_workspace_write.exclude_tmpdir_env_var=true",
        "-",
    ])
    .stdin(input)
    .stdout(output.try_clone()?)
    .stderr(Stdio::null())
    .process_group(0);
    runner::inherit_slot(&mut cmd);
    runner::inherit_lock(&mut cmd, &lock);
    if runner::cancelling(db, id)? {
        return Ok(("cancelled", Value::Null));
    }
    let Ok(mut child) = cmd.spawn() else {
        return Ok(("failed", Value::Null));
    };
    let mut preview = super::super::monitor::Preview::new().ok();
    let exit = loop {
        if let Some(p) = &mut preview
            && p.poll(&output, id).is_err()
        {
            preview = None;
        }
        match runner::cancelling(db, id) {
            Ok(false) => (),
            Err(e) if e.is::<super::super::db::Busy>() => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            cancel => {
                stop(&mut child)?;
                cancel?;
                break None;
            }
        }
        match child.try_wait() {
            Ok(Some(exit)) => break Some(exit),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                stop(&mut child)?;
                return Err(e.into());
            }
        }
    };
    drop(preview);
    // A descendant can outlive the group leader. Keep the queue slot and
    // require a fresh exclusive lock before reporting completion or cancel.
    let deadline = Instant::now() + Duration::from_secs(2);
    // Never signal a reaped leader's possibly recycled process group.
    while unsafe { libc::kill(-(child.id() as i32), 0) } != -1
        || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    {
        if Instant::now() >= deadline {
            return Ok(("uncertain", Value::Null));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(lock);
    let _exclusive = loop {
        match worktree_lock(true) {
            Ok(lock) => break lock,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return Ok(("uncertain", Value::Null)),
        }
    };
    let Some(exit) = exit else {
        return Ok(("cancelled", Value::Null));
    };
    output.rewind()?;
    let answer = match final_answer(BufReader::new(output), exit) {
        Ok(answer) => answer,
        Err(state) => return Ok((state, Value::Null)),
    };
    let states =
        runner::retry_busy(|| db.rows("SELECT state FROM consultations WHERE id=?", &[id]))?;
    if states.is_empty()
        || states
            .iter()
            .any(|s| !matches!(s.as_str(), "finished" | "needs_decision"))
    {
        return Ok(("uncertain", Value::Null));
    }
    if states.iter().any(|s| s == "needs_decision") {
        return Ok(("needs_decision", Value::Null));
    }
    Ok((
        "coordinator_finished",
        json!([{"agent":"codex","answer":answer}]),
    ))
}

fn final_answer(
    input: impl BufRead,
    exit: ExitStatus,
) -> std::result::Result<String, &'static str> {
    if exit.code().is_none() {
        return Err("uncertain");
    }
    let mut answer = None;
    let mut completed = false;
    for line in input.lines() {
        let event: Value =
            serde_json::from_str(&line.map_err(|_| "failed")?).map_err(|_| "failed")?;
        if completed {
            return Err("failed");
        }
        match event["type"].as_str() {
            Some("error" | "turn.failed") => {
                let limited = [&event["code"], &event["error"]["code"]]
                    .iter()
                    .filter_map(|v| v.as_str())
                    .any(super::super::stream::is_limit);
                if limited {
                    return Err("limit");
                }
                if event["type"] == "turn.failed"
                    || !event["code"].is_null()
                    || !event["error"].is_null()
                {
                    return Err("failed");
                }
                // Codex can report a transient connection error. Only a new
                // answer followed by an explicit completion can recover.
                answer = None;
            }
            Some("turn.completed") if event["error"].is_null() => {
                for key in ["status", "stop_reason"] {
                    if event[key].is_null() {
                        continue;
                    }
                    match event[key].as_str() {
                        Some("done" | "success" | "completed" | "stop" | "end_turn") => (),
                        Some(code) if super::super::stream::is_limit(code) => return Err("limit"),
                        _ => return Err("failed"),
                    }
                }
                completed = true;
            }
            Some("item.started" | "item.updated" | "item.completed")
                if event["item"]["type"] == "todo_list" => {}
            Some("item.completed") if event["item"]["type"] == "agent_message" => {
                answer = event["item"]["text"].as_str().map(str::to_owned);
            }
            Some(
                "turn.started" | "thread.started" | "item.started" | "item.updated"
                | "item.completed",
            ) => answer = None,
            _ => return Err("failed"),
        }
    }
    let answer = answer.filter(|s| !s.trim().is_empty()).ok_or("failed")?;
    if !completed || !exit.success() {
        return Err("failed");
    }
    if let Ok(v) = serde_json::from_str::<Value>(&answer)
        && v["parley"] == 1
        && v.get("confirm").is_some()
    {
        return Err("needs_decision");
    }
    Ok(answer)
}
