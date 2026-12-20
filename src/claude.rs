//! Claude Code watches a file private to the peer. The file is a wakeup
//! signal only. Message bodies stay in the inbox until the hook reads them.
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::{mailbox, wrapper::incoming_text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const SIGNAL: &str = "parley.signal";

pub fn prepare(args: &mut Vec<String>, peer: &Path) -> Result<tempfile::NamedTempFile> {
    ensure!(
        !args
            .iter()
            .take_while(|a| *a != "--")
            .any(|a| a == "--bare"),
        "parley claude requires hooks (omit --bare)"
    );
    fs::File::create_new(peer.join(SIGNAL))?;
    let exe = std::env::current_exe()?;
    let cmd = format!(
        "'{}' __claude",
        exe.display().to_string().replace('\'', "'\"'\"'")
    );
    let mut settings = json!({});
    if let Some(i) = args
        .iter()
        .take_while(|s| *s != "--")
        .position(|s| s == "--settings" || s.starts_with("--settings="))
    {
        let value = if let Some(v) = args[i].strip_prefix("--settings=") {
            let v = v.to_owned();
            args.remove(i);
            v
        } else {
            ensure!(args.len() > i + 1, "missing value for --settings");
            args.remove(i);
            args.remove(i)
        };
        settings = if value.trim_start().starts_with('{') {
            serde_json::from_str(&value)?
        } else {
            serde_json::from_slice(&fs::read(value)?)?
        };
    }
    ensure!(
        settings["disableAllHooks"] != true,
        "parley claude requires hooks"
    );
    let obj = settings
        .as_object_mut()
        .context("Claude settings must be an object")?;
    let hooks = obj
        .entry("hooks")
        .or_insert(json!({}))
        .as_object_mut()
        .context("invalid Claude hooks")?;
    for (name, hook) in [
        ("SessionStart", json!({"type":"command","command":cmd})),
        // Claude resets dynamic file watches when its working directory changes.
        ("CwdChanged", json!({"type":"command","command":cmd})),
        (
            "FileChanged",
            json!({"type":"command","command":cmd,"asyncRewake":true}),
        ),
    ] {
        hooks
            .entry(name)
            .or_insert(json!([]))
            .as_array_mut()
            .context("invalid Claude hook list")?
            .push(json!({"hooks":[hook]}));
    }
    // Never put contents of a user-supplied settings file in the process list.
    let mut file = tempfile::Builder::new()
        .prefix("parley-")
        .suffix(".json")
        .tempfile()?;
    serde_json::to_writer(&mut file, &settings)?;
    args.splice(
        1..1,
        [
            "--settings".into(),
            file.path().to_string_lossy().into_owned(),
        ],
    );
    Ok(file)
}

pub fn run(peer: &Path, stop: &AtomicBool) -> Result<()> {
    let mut last: Option<(std::path::PathBuf, Instant)> = None;
    let mut seq = 0u64;
    while !stop.load(Ordering::Relaxed) {
        if let Some(first) = mailbox::pending(peer).into_iter().next()
            && last
                .as_ref()
                .is_none_or(|(path, t)| *path != first || t.elapsed() >= Duration::from_secs(2))
        {
            seq += 1;
            fs::write(peer.join(SIGNAL), seq.to_string())?;
            last = Some((first, Instant::now()));
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Ok(())
}

pub fn hook() -> Result<()> {
    let event: Value = serde_json::from_reader(io::stdin().lock())?;
    let peer = mailbox::self_peer_dir()?;
    let signal = peer.join(SIGNAL);
    match event["hook_event_name"].as_str() {
        Some(name @ ("SessionStart" | "CwdChanged")) => {
            if name == "SessionStart"
                && let Some(id) = event["session_id"].as_str()
            {
                mailbox::remember_session(&peer, id);
                // Claude allocates an ID before it saves the first message.
                let path = event["transcript_path"].as_str().unwrap_or_default();
                let _ = fs::write(peer.join("resume-transcript"), path);
            }
            println!(
                "{}",
                json!({"hookSpecificOutput":{"hookEventName":name,"watchPaths":[signal]}})
            );
        }
        Some("FileChanged") if event["file_path"].as_str().map(Path::new) == Some(&signal) => {
            // File watchers may deliver multiple events for a single write.
            let lock = fs::File::open(&signal)?;
            if lock.try_lock().is_err() {
                return Ok(());
            }
            if let Some(path) = mailbox::pending(&peer).first() {
                let msg = mailbox::read_message(path)?;
                writeln!(
                    io::stderr().lock(),
                    "{}",
                    incoming_text(&msg.from, &msg.text)
                )?;
                fs::remove_file(path)?;
                // asyncRewake forwards stderr to the model on exit 2.
                std::process::exit(2);
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_session_settings_and_preserves_existing_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my-settings.json");
        let original = json!({
            "env":{"EXAMPLE":"private-value"},
            "hooks":{
                "FileChanged":[{"matcher":"foo","hooks":[]}],
                "CwdChanged":[{"hooks":[{"type":"command","command":"pwd"}]}]
            }
        });
        fs::write(&path, original.to_string()).unwrap();
        let mut args = vec![
            "claude".into(),
            "--resume".into(),
            "abc".into(),
            "--settings".into(),
            path.display().to_string(),
        ];
        let file = prepare(&mut args, dir.path()).unwrap();
        assert_eq!(&args[3..], ["--resume", "abc"]);
        assert!(!args.join(" ").contains("private-value"));
        let settings: Value = serde_json::from_slice(&fs::read(file.path()).unwrap()).unwrap();
        assert_eq!(settings["env"], original["env"]);
        let hooks = &settings["hooks"];
        assert_eq!(hooks["CwdChanged"][0], original["hooks"]["CwdChanged"][0]);
        let start = &hooks["SessionStart"][0]["hooks"][0];
        assert!(start["command"].as_str().unwrap().ends_with(" __claude"));
        assert_eq!(&hooks["CwdChanged"][1]["hooks"][0], start);
        assert_eq!(
            settings["hooks"]["FileChanged"][0],
            original["hooks"]["FileChanged"][0]
        );
        assert_eq!(
            settings["hooks"]["FileChanged"][1]["hooks"][0]["asyncRewake"],
            true
        );
        assert_eq!(fs::read_to_string(path).unwrap(), original.to_string());
    }
}
