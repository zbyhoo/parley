pub mod bridge;
pub mod cli;
pub mod discovery;
pub mod hub;
pub mod mcp_cfg;
pub mod peer;
pub mod proxy;
pub mod wrapper;

use anyhow::Result;
use cli::Invocation;

pub enum Dispatch {
    /// Uruchom istniejące TUI (obsługiwane w main.rs).
    RunTui,
    /// Headless załatwił sprawę.
    Done,
}

/// Katalog stanu headless — ten sam, którego używa broker (`hub::serve`), żeby
/// wrapper, `stop` i `mcp` znajdowały `broker.json` także przy ustawionym `state_dir`.
pub fn state_dir(cwd: &std::path::Path) -> Result<std::path::PathBuf> {
    Ok(crate::config::Config::load(cwd)?.state_dir_for(cwd))
}

pub fn dispatch(args: Vec<String>) -> Result<Dispatch> {
    match cli::parse(&args).map_err(anyhow::Error::msg)? {
        Invocation::Tui => Ok(Dispatch::RunTui),
        Invocation::Serve => {
            let cwd = std::env::current_dir()?;
            hub::serve(cwd)?;
            Ok(Dispatch::Done)
        }
        Invocation::Bridge => {
            bridge::run()?;
            Ok(Dispatch::Done)
        }
        Invocation::Stop => {
            let cwd = std::env::current_dir()?;
            let state_dir = state_dir(&cwd)?;
            discovery::stop_broker(&state_dir)?;
            Ok(Dispatch::Done)
        }
        Invocation::Mcp => {
            mcp_cfg::run()?;
            Ok(Dispatch::Done)
        }
        Invocation::Help => {
            println!("{}", cli::HELP);
            Ok(Dispatch::Done)
        }
        Invocation::Version => {
            println!("parley {}", env!("CARGO_PKG_VERSION"));
            Ok(Dispatch::Done)
        }
        Invocation::Wrapper { as_id, command } => {
            wrapper::run(as_id, command)?;
            Ok(Dispatch::Done)
        }
    }
}
