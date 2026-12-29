#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

use ads_desktop_host::{HostConfig, run_web_mode};

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn configure_linux_webkit_env() {
    // SAFETY: Invoked at the start of `main` before spawning any threads.
    unsafe {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
}

fn should_dispatch_web_mode(args: &[String]) -> Option<HostConfig> {
    if !args.iter().any(|arg| arg == "--app") {
        return None;
    }

    let no_open = args.iter().any(|arg| arg == "--no-open");
    Some(HostConfig {
        open_browser: !no_open,
    })
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    configure_linux_webkit_env();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(config) = should_dispatch_web_mode(&args) {
        if let Err(err) = run_web_mode(config) {
            eprintln!("angryscan-desktop (--app) error: {err}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    // Full Tauri v2 command wiring (get_bootstrap, pick_directories, pick_files,
    // save_file, reveal_in_folder) is implemented in task 3.6.
    if let Err(err) = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .run(tauri::generate_context!())
    {
        eprintln!("angryscan-desktop error: {err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
