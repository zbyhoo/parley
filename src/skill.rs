//! Instalacja globalnego skilla `parley` (`SKILL.md`) dla agentów CLI:
//! - `~/.agents/skills/parley/SKILL.md` (standard Agent Skills: `codex`, `pi`, `opencode`)
//! - `~/.claude/skills/parley/SKILL.md` (`claude`)
//! - `~/.codex/skills/parley/SKILL.md` (starsze wersje `codex`, tylko jeśli katalog już istnieje)

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const SKILL_MD: &str = r#"---
name: parley
description: Communicate with other AI agent CLIs running in the same project directory via `parley`. Use when running inside a parley session (`PARLEY_SELF` is set), when receiving a `[parley message from ...]` prompt, or when the user asks to list, message, broadcast to, or rename peer agents.
---

# Parley — Peer Agent Messaging

When launched via `parley <agent>` (`codex`, `claude`, `pi` or `opencode`), you can exchange messages with other live agent CLIs in the same project directory using standard shell commands.

## Critical Rule

Other agents **cannot see your normal chat text**.
- Your regular reply is only visible to the human user.
- To actually reply to `[parley message from <name>]` or talk to another peer, you **must** run `parley send <name> "..."` in the shell.

## Commands

- **List connected peers** (your own entry is marked `(you)`):
  ```bash
  parley peers
  ```
- **Send a message to one peer or broadcast to all peers**:
  ```bash
  parley send <name> "your message"
  parley send all "broadcast message"
  ```
- **Send multiline text or text with quotes/backticks** (use stdin):
  ```bash
  parley send <name> <<'EOF'
  Multiline reply with "quotes" and `code`.
  EOF
  ```
- **Rename yourself** (1-32 chars from `A-Z a-z 0-9 . _ -`, not `all`):
  ```bash
  parley rename <new_name>
  ```

## Etiquette

- If the user asks what your name is or who else is connected, run `parley peers`.
- Reply concisely and directly to peer messages; avoid endless back-and-forth "thanks/ok" loops once a conversation is complete.
- If `PARLEY_SELF` is not set, you were not launched under `parley` (you can still run `parley peers` or `parley send --from <name> <target> "..."` to message wrapped peers).
"#;

/// Ścieżki globalnego skilla względem katalogu domowego `home`.
pub fn target_paths(home: &Path) -> Vec<PathBuf> {
    let mut paths = vec![
        home.join(".agents/skills/parley/SKILL.md"),
        home.join(".claude/skills/parley/SKILL.md"),
    ];
    if home.join(".codex/skills").is_dir() {
        paths.push(home.join(".codex/skills/parley/SKILL.md"));
    }
    paths
}

/// Instaluje lub aktualizuje `SKILL.md` we wszystkich wykrytych katalogach skilli pod `home`.
/// Zwraca listę ścieżek docelowych. Idempotentne (pomija zapis gdy treść jest aktualna).
pub fn install_in(home: &Path) -> io::Result<Vec<PathBuf>> {
    let paths = target_paths(home);
    for path in &paths {
        write_if_changed(path, SKILL_MD)?;
    }
    Ok(paths)
}

/// Automatycznie instaluje globalny skill w `$HOME` (pomijane przy `PARLEY_NO_SKILL=1`).
pub fn ensure_installed() -> io::Result<Vec<PathBuf>> {
    if std::env::var_os("PARLEY_NO_SKILL").is_some() {
        return Ok(Vec::new());
    }
    let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
        return Ok(Vec::new());
    };
    install_in(Path::new(&home))
}

fn write_if_changed(path: &Path, content: &str) -> io::Result<()> {
    if fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_file_name(format!(".SKILL.{}.tmp", std::process::id()));
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_to_agents_and_claude_and_is_idempotent() {
        let home = tempfile::tempdir().unwrap();
        let paths = install_in(home.path()).unwrap();
        assert_eq!(paths.len(), 2);
        for p in &paths {
            assert_eq!(fs::read_to_string(p).unwrap(), SKILL_MD);
        }

        // Nadpisanie nieaktualnej wersji przy kolejnym wywołaniu
        fs::write(&paths[0], "old version").unwrap();
        install_in(home.path()).unwrap();
        assert_eq!(fs::read_to_string(&paths[0]).unwrap(), SKILL_MD);
    }

    #[test]
    fn includes_codex_skills_dir_when_present() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join(".codex/skills")).unwrap();
        let paths = install_in(home.path()).unwrap();
        assert_eq!(paths.len(), 3);
        assert!(home.path().join(".codex/skills/parley/SKILL.md").exists());
    }
}
