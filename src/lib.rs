mod team;

pub fn dispatch(args: Vec<String>) -> anyhow::Result<()> {
    match args.first().map(String::as_str) {
        Some("-V" | "--version") => {
            println!("parley {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        // Already-running coordinators may reconnect using the previous MCP command.
        Some("team") => team::run(&args[1..], true),
        _ => team::run(&args, false),
    }
}
