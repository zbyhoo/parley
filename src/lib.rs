mod claude;
mod codex;
pub mod cli;
#[cfg(unix)]
pub mod herdr;
pub mod hygiene;
pub mod mailbox;
mod opencode;
mod pi;
pub mod proxy;
mod resume;
pub mod skill;
mod team;
pub mod timeline;
pub mod wrapper;

use std::io::Read;

use anyhow::{bail, Result};
use cli::Invocation;

pub fn dispatch(args: Vec<String>) -> Result<()> {
    if args == ["__claude"] {
        return claude::hook();
    }
    if args == ["__pi"] {
        return pi::next();
    }
    match cli::parse(&args).map_err(anyhow::Error::msg)? {
        Invocation::Help => {
            println!("{}", cli::HELP);
            Ok(())
        }
        Invocation::Version => {
            println!("parley {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Invocation::Peers { project } => cmd_peers(project),
        Invocation::Monitor(args) => team::monitor::run(&args),
        Invocation::Team(args) => team::run(&args),
        Invocation::Resume { dry_run } => resume::run(dry_run),
        Invocation::Send { to, message, from } => cmd_send(to, message, from),
        Invocation::Rename { name } => cmd_rename(name),
        Invocation::InstallSkill => cmd_install_skill(),
        Invocation::Wrapper { as_id, command } => wrapper::run(as_id, command),
    }
}

fn peer_context(allow_external: bool) -> Result<(std::path::PathBuf, Option<String>)> {
    if allow_external && mailbox::self_token_from_env().is_none() {
        return Ok((mailbox::resolve_state_dir(&std::env::current_dir()?), None));
    }
    let (dir, token) = mailbox::session_from_env()?;
    Ok((dir, Some(token)))
}

fn cmd_peers(project: bool) -> Result<()> {
    let (state_dir, self_token) = peer_context(project)?;
    let peers = mailbox::list_peers(&state_dir)?;
    if let Some(token) = &self_token {
        mailbox::require_live(&peers, token)?;
    }
    if peers.is_empty() {
        println!("no peers connected");
        return Ok(());
    }
    for p in peers {
        let you = if self_token.as_deref() == Some(p.token.as_str()) { " (you)" } else { "" };
        println!("{} ({}){you}", p.name, p.binary);
    }
    Ok(())
}

fn cmd_send(to: String, message: Option<String>, from: Option<String>) -> Result<()> {
    let (state_dir, self_token) = peer_context(from.is_some())?;
    if let Some(name) = &from {
        mailbox::validate_name(name).map_err(anyhow::Error::msg)?;
    }
    let text = match message {
        Some(m) => m,
        None => {
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            buf.trim_end_matches(&['\r', '\n'][..]).to_string()
        }
    };
    if text.trim().is_empty() {
        bail!("message is empty");
    }
    match mailbox::send(&state_dir, self_token.as_deref(), from.as_deref(), &to, &text)? {
        mailbox::SendReport::Delivered(names) => {
            println!("queued for {}", names.join(", "));
            Ok(())
        }
        mailbox::SendReport::NoPeers => {
            println!("no peers to deliver to");
            Ok(())
        }
        mailbox::SendReport::NoSuchPeer { to, present } => {
            bail!("no such peer '{to}'; present: [{}]", present.join(", "))
        }
    }
}

fn cmd_rename(name: String) -> Result<()> {
    let (state_dir, token) = mailbox::session_from_env()?;
    let (old, new) = mailbox::rename(&state_dir, &token, name.trim())?;
    println!("your peer name is now '{new}' (was '{old}')");
    Ok(())
}

fn cmd_install_skill() -> Result<()> {
    let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
        bail!("HOME is not set");
    };
    let paths = skill::install_in(std::path::Path::new(&home))?;
    for p in paths {
        println!("installed {}", p.display());
    }
    Ok(())
}
