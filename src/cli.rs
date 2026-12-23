//! Parsowanie argumentów CLI `parley`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    /// `parley` (bez argumentów) lub `parley -h|--help|help`.
    Help,
    /// `parley -V|--version`.
    Version,
    /// Sesja koordynatora i jej lokalne procesy potomne.
    Team(Vec<String>),
    Monitor(Vec<String>),
    /// `parley peers --project` pozwala na ręczny podgląd spoza sesji.
    Peers { project: bool },
    /// Ostatnia zapisana rozmowa każdego agenta w tym projekcie.
    Resume { dry_run: bool },
    /// `parley send [--from <id>] <to|all> [wiadomość...]` (brak treści lub `-` → stdin).
    Send { to: String, message: Option<String>, from: Option<String> },
    /// `parley rename <nazwa>` → zmiana własnej nazwy w locie.
    Rename { name: String },
    /// `parley install-skill` → instalacja globalnego skilla SKILL.md w `~/`.
    InstallSkill,
    /// `parley [--as <id>] <cmd...>` → uruchomienie agenta w przezroczystym PTY.
    Wrapper { as_id: Option<String>, command: Vec<String> },
}

pub const HELP: &str = "\
parley — peer messaging between Codex CLI, Claude Code, Pi and OpenCode

USAGE:
    parley <agent> [args...]        Run codex, claude, pi or opencode with its peers
    parley --as <id> <agent>...     Connect with an explicit peer name
    parley team codex               Start Codex with dynamic Pi, Codex, Claude and Antigravity workers
    parley monitor [--once]         Watch the project’s agent tree and live activity
    parley team sessions            List saved teams for this project
    parley team resume [thread-id]  Resume the Codex chat and its team
    parley team demo                Run two Pi workers on a sample task
    parley peers                    List peers from an active Parley session
    parley peers --project          List peers explicitly from another shell
    parley resume [--dry-run]       Reopen saved project sessions or preview the commands
    parley send <to|all> <msg...>   Send as the current peer (omit <msg> or use '-' for stdin)
    parley send --from <id> <to|all> <msg...>   Send explicitly from another shell
    parley rename <name>            Rename the current peer while running
    parley install-skill            Install/update the global parley SKILL.md
    parley -h, --help               Show this help
    parley -V, --version            Show version

EXAMPLES:
    parley claude                   Wrap claude (auto peer name: \"claude\")
    parley codex resume --last      Wrap codex with extra args
    parley --as reviewer claude     Wrap claude with custom peer name \"reviewer\"
    parley send codex \"check tests\" Send a message from a connected agent
    parley send --from user codex \"check tests\"   Send manually

Use '--' to stop parley flag parsing, e.g.  parley -- codex --help";

pub fn parse(args: &[String]) -> Result<Invocation, String> {
    if args.is_empty() {
        return Ok(Invocation::Help);
    }

    let mut as_id: Option<String> = None;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "--" => {
                i += 1;
                break;
            }
            "--as" => {
                let v = args.get(i + 1).ok_or("--as requires a value")?;
                as_id = Some(v.clone());
                i += 2;
            }
            "peers" if i == 0 => {
                return match &args[1..] {
                    [] => Ok(Invocation::Peers { project: false }),
                    [flag] if flag == "--project" => Ok(Invocation::Peers { project: true }),
                    _ => Err("usage: parley peers [--project]".into()),
                };
            }
            "monitor" if i == 0 => return Ok(Invocation::Monitor(args[1..].to_vec())),
            "team" if i == 0 => return Ok(Invocation::Team(args[1..].to_vec())),
            "send" if i == 0 => return parse_send(&args[1..]),
            "resume" if i == 0 => {
                return match &args[1..] {
                    [] => Ok(Invocation::Resume { dry_run: false }),
                    [flag] if flag == "--dry-run" => Ok(Invocation::Resume { dry_run: true }),
                    _ => Err("usage: parley resume [--dry-run]".into()),
                };
            }
            "rename" if i == 0 => {
                if args.len() != 2 {
                    return Err("usage: parley rename <name>".into());
                }
                return Ok(Invocation::Rename { name: args[1].clone() });
            }
            "install-skill" if i == 0 => {
                if args.len() > 1 {
                    return Err("`parley install-skill` takes no arguments".into());
                }
                return Ok(Invocation::InstallSkill);
            }
            "-h" | "--help" | "help" if i == 0 => return Ok(Invocation::Help),
            "-V" | "--version" if i == 0 => return Ok(Invocation::Version),
            _ => break,
        }
    }

    let command: Vec<String> = args[i..].to_vec();
    if command.is_empty() {
        return Err("no agent command given".into());
    }
    Ok(Invocation::Wrapper { as_id, command })
}

fn parse_send(args: &[String]) -> Result<Invocation, String> {
    let mut from: Option<String> = None;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                let v = args.get(i + 1).ok_or("--from requires a value")?;
                from = Some(v.clone());
                i += 2;
            }
            "--" => {
                i += 1;
                break;
            }
            _ => break,
        }
    }

    let to = args
        .get(i)
        .ok_or("usage: parley send [--from <name>] <to|all> [message...]")?
        .clone();
    i += 1;

    // Pozwala na `parley send codex -- -message`
    if args.get(i).map(|s| s.as_str()) == Some("--") {
        i += 1;
    }

    let rest = &args[i..];
    let message = match rest {
        [] => None,
        [single] if single == "-" => None,
        parts => Some(parts.join(" ")),
    };

    Ok(Invocation::Send { to, message, from })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Result<Invocation, String> {
        let v: Vec<String> = a.iter().map(|s| s.to_string()).collect();
        parse(&v)
    }

    #[test]
    fn empty_and_help_flags_show_help() {
        assert_eq!(p(&[]), Ok(Invocation::Help));
        assert_eq!(p(&["-h"]), Ok(Invocation::Help));
        assert_eq!(p(&["--help"]), Ok(Invocation::Help));
        assert_eq!(p(&["help"]), Ok(Invocation::Help));
    }

    #[test]
    fn version_flags() {
        assert_eq!(p(&["-V"]), Ok(Invocation::Version));
        assert_eq!(p(&["--version"]), Ok(Invocation::Version));
    }

    #[test]
    fn peers_rename_and_install_skill() {
        assert_eq!(p(&["peers"]), Ok(Invocation::Peers { project: false }));
        assert_eq!(p(&["peers", "--project"]), Ok(Invocation::Peers { project: true }));
        assert!(p(&["peers", "extra"]).is_err());
        assert_eq!(p(&["rename", "reviewer"]), Ok(Invocation::Rename { name: "reviewer".into() }));
        assert!(p(&["rename"]).is_err());
        assert!(p(&["rename", "a", "b"]).is_err());
        assert_eq!(p(&["install-skill"]), Ok(Invocation::InstallSkill));
        assert!(p(&["install-skill", "x"]).is_err());
    }

    #[test]
    fn send_inline_multiword_and_stdin() {
        assert_eq!(
            p(&["send", "codex", "hello", "world"]),
            Ok(Invocation::Send {
                to: "codex".into(),
                message: Some("hello world".into()),
                from: None,
            })
        );
        assert_eq!(
            p(&["send", "codex"]),
            Ok(Invocation::Send { to: "codex".into(), message: None, from: None })
        );
        assert_eq!(
            p(&["send", "codex", "-"]),
            Ok(Invocation::Send { to: "codex".into(), message: None, from: None })
        );
        assert_eq!(
            p(&["send", "--from", "ci", "all", "- item"]),
            Ok(Invocation::Send {
                to: "all".into(),
                message: Some("- item".into()),
                from: Some("ci".into()),
            })
        );
        assert!(p(&["send"]).is_err());
        assert!(p(&["send", "--from"]).is_err());
    }

    #[test]
    fn wrapper_passes_through_agent_flags() {
        assert_eq!(
            p(&["claude", "-h"]),
            Ok(Invocation::Wrapper { as_id: None, command: vec!["claude".into(), "-h".into()] })
        );
        assert_eq!(
            p(&["--as", "reviewer", "codex", "resume", "--last"]),
            Ok(Invocation::Wrapper {
                as_id: Some("reviewer".into()),
                command: vec!["codex".into(), "resume".into(), "--last".into()],
            })
        );
    }

    #[test]
    fn separator_protects_reserved_subcommands() {
        assert_eq!(
            p(&["--", "send", "--flag"]),
            Ok(Invocation::Wrapper { as_id: None, command: vec!["send".into(), "--flag".into()] })
        );
        assert!(p(&["--as"]).is_err());
        assert!(p(&["--as", "x"]).is_err());
    }
}
