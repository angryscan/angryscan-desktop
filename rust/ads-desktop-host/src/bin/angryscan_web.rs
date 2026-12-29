#![forbid(unsafe_code)]

use std::process::ExitCode;

use ads_desktop_host::{HostConfig, run_web_mode};
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "angryscan-web",
    version,
    about = "Angry Data Scanner headless web host"
)]
struct Cli {
    /// Do not automatically open the system browser on startup.
    #[arg(long)]
    no_open: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let config = HostConfig {
        open_browser: !cli.no_open,
    };

    if let Err(err) = run_web_mode(config) {
        eprintln!("angryscan-web error: {err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
