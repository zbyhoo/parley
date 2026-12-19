//! Pi loads a session extension that polls this peer's inbox and hands each
//! message to Pi's own queue (`sendUserMessage`). Nothing is typed into the TUI.
use std::fs;
use std::path::Path;

use anyhow::Result;
use serde_json::json;

use crate::{mailbox, wrapper::incoming_text};

const EXTENSION: &str = include_str!("pi.js");
const FILE: &str = "parley-pi.js";

/// Pi recognizes these only as the first argument. Behind a flag they become a prompt.
const COMMANDS: [&str; 8] = [
    "install", "remove", "uninstall", "update", "list", "config", "auth", "mcp",
];

pub fn prepare(args: &mut Vec<String>, peer: &Path) -> Result<()> {
    if args.get(1).is_some_and(|a| COMMANDS.contains(&a.as_str())) {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let path = peer.join(FILE);
    fs::write(&path, extension(&exe, &peer.join("inbox")))?;
    // An explicit --extension still loads with --no-extensions.
    args.splice(
        1..1,
        ["--extension".into(), path.to_string_lossy().into_owned()],
    );
    Ok(())
}

fn extension(exe: &Path, inbox: &Path) -> String {
    let quote = |p: &Path| json!(p.to_string_lossy()).to_string();
    EXTENSION
        .replace("__PARLEY__", &quote(exe))
        .replace("__INBOX__", &quote(inbox))
}

/// `parley __pi`: prints the oldest pending message as JSON, or `null`.
/// The extension removes the file after Pi has taken the message.
pub fn next() -> Result<()> {
    let peer = mailbox::self_peer_dir()?;
    let out = match mailbox::pending(&peer).first() {
        Some(path) => {
            let msg = mailbox::read_message(path)?;
            json!({"path": path.to_string_lossy(), "text": incoming_text(&msg.from, &msg.text)})
        }
        None => json!(null),
    };
    println!("{out}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_extension_with_quoted_paths_before_user_args() {
        let dir = tempfile::tempdir().unwrap();
        let mut args = vec!["pi".to_string(), "--continue".to_string()];
        prepare(&mut args, dir.path()).unwrap();
        let path = dir.path().join(FILE);
        assert_eq!(args, ["pi", "--extension", path.to_str().unwrap(), "--continue"]);

        let mut command = vec!["pi".to_string(), "list".to_string()];
        prepare(&mut command, dir.path()).unwrap();
        assert_eq!(command, ["pi", "list"]);

        let js = extension(Path::new("/opt/it's \"here\"/parley"), Path::new("/p/inbox"));
        assert!(js.contains(r#"const PARLEY = "/opt/it's \"here\"/parley";"#));
        assert!(js.contains(r#"const INBOX = "/p/inbox";"#));
        assert!(!js.contains("__PARLEY__") && !js.contains("__INBOX__"));
    }
}
