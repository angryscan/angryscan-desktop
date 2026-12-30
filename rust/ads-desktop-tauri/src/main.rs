#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

use ads_desktop_host::{HostConfig, run_web_mode};

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn configure_linux_webkit_env() {
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        // SAFETY: Invoked in `main` before spawning any threads (and only in GUI mode).
        unsafe {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(config) = should_dispatch_web_mode(&args) {
        if let Err(err) = run_web_mode(config) {
            eprintln!("angryscan-desktop (--app) error: {err}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    #[cfg(target_os = "linux")]
    configure_linux_webkit_env();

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
