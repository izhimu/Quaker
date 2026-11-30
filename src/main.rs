use anyhow::Result;
use std::env;

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let Some(result) = quaker_backend::cli::dispatch(&args) {
        return result;
    }
    match args.as_slice() {
        [] => {}
        [arg] if arg == "--daemon" => {}
        [m, mode] if m == "mcp" && mode == "--stdio" => return quaker_backend::mcp::run(),
        [arg] if arg == "--version" => {
            println!("quakerd {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        [arg] if arg == "--help" => {
            println!(
                "Usage: quakerd [--version | --help | <command>]\nRun the Quaker IPC server in the foreground.\n\nCommands:\n{}",
                quaker_backend::cli::HELP
            );
            return Ok(());
        }
        _ => anyhow::bail!("未知参数，请使用 quakerd --help"),
    }
    quaker_backend::run()
}
