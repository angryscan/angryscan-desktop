#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use ads_desktop_host::{WebModeConfig, run_web_mode};
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "angryscan-web",
    version,
    about = "Angry Data Scanner headless web host"
)]
struct Cli {
    /// Explicit workspace root directory.
    #[arg(long, value_name = "PATH")]
    workspace: Option<PathBuf>,

    /// Store workspace data next to the executable (`<exe_dir>/data`).
    #[arg(long)]
    portable: bool,

    /// Run in headless browser mode (accepted for CLI compatibility; always enabled in `angryscan-web`).
    #[arg(long)]
    app: bool,

    /// Do not automatically open the system browser on startup.
    #[arg(long)]
    no_open: bool,

    /// Optional SPA directory on disk for local development or testing.
    #[arg(long, value_name = "PATH")]
    spa_dir: Option<PathBuf>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let _ = cli.app;
    let config = WebModeConfig {
        workspace: cli.workspace,
        portable: cli.portable,
        open_browser: !cli.no_open,
        spa_dir: cli.spa_dir,
    };

    if let Err(err) = run_web_mode(config) {
        eprintln!("angryscan-web error: {err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
