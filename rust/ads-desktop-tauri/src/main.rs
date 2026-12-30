#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use ads_desktop_host::dto::{TauriBootstrapDto, TransportModeDto};
use ads_desktop_host::fs_browser::validate_requested_path;
use ads_desktop_host::http_server::{BoundServer, ServerConfig};
use ads_desktop_host::instance::{
    FOCUS_READ_RETRIES, FOCUS_READ_RETRY_DELAY, InstanceAcquireResult, PrimaryInstanceGuard,
    SingleInstanceLock, generate_hex_token_256, read_focus_record_with_retry, send_focus_request,
};
use ads_desktop_host::state::HostState;
use ads_desktop_host::tray::{
    TrayCallbacks, TrayController, should_close_to_tray, wire_terminal_summary_notifications,
};
use ads_desktop_host::web_runner::SHUTDOWN_PAUSE_TIMEOUT;
use ads_desktop_host::workspace_resolve::{
    WorkspaceResolveArgs, resolve_workspace_mode_from_env, workspace_data_dir,
};
use ads_desktop_host::{WebModeConfig, run_web_mode};
use tauri::{Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_dialog::DialogExt;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct CliArgs {
    workspace: Option<PathBuf>,
    portable: bool,
    app: bool,
    no_open: bool,
}

fn parse_cli_args(args: &[String]) -> Result<CliArgs, String> {
    let mut parsed = CliArgs::default();
    let mut idx = 0;

    while idx < args.len() {
        let arg = args[idx].as_str();
        if arg == "--" {
            break;
        }
        if arg == "--portable" {
            parsed.portable = true;
        } else if arg == "--app" {
            parsed.app = true;
        } else if arg == "--no-open" {
            parsed.no_open = true;
        } else if arg == "--workspace" {
            let Some(val) = args.get(idx + 1) else {
                return Err("missing path value for --workspace".to_owned());
            };
            if val.is_empty() || val == "--" {
                return Err("missing path value for --workspace".to_owned());
            }
            parsed.workspace = Some(PathBuf::from(val));
            idx += 1;
        } else if let Some(val) = arg.strip_prefix("--workspace=") {
            if val.is_empty() {
                return Err("missing path value for --workspace".to_owned());
            }
            parsed.workspace = Some(PathBuf::from(val));
        } else {
            return Err(format!("unknown argument: {arg}"));
        }
        idx += 1;
    }

    if parsed.no_open && !parsed.app {
        return Err("--no-open requires --app".to_owned());
    }

    Ok(parsed)
}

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

#[derive(Clone)]
struct ShutdownContext {
    host_state: Arc<HostState>,
    tray: Arc<Mutex<Option<Arc<TrayController>>>>,
    instance_guard: Arc<Mutex<Option<PrimaryInstanceGuard>>>,
    server_shutdown_tx: Arc<Mutex<Option<tauri::async_runtime::Sender<()>>>>,
    server_task: Arc<Mutex<Option<tauri::async_runtime::JoinHandle<()>>>>,
    shutting_down: Arc<AtomicBool>,
    shutdown_complete: Arc<AtomicBool>,
}

struct TauriAppState {
    bootstrap: TauriBootstrapDto,
    shutdown: ShutdownContext,
}

fn focus_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn initiate_graceful_shutdown(app: tauri::AppHandle, ctx: ShutdownContext) {
    if ctx.shutting_down.swap(true, Ordering::SeqCst) {
        return;
    }

    tauri::async_runtime::spawn(async move {
        ctx.host_state
            .scans()
            .pause_all_active_with_timeout(SHUTDOWN_PAUSE_TIMEOUT)
            .await;

        let tx = ctx
            .server_shutdown_tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(tx) = tx {
            let _ = tx.send(()).await;
        }

        let task = ctx
            .server_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(task) = task {
            let _ = task.await;
        }

        ctx.host_state.scans().clear_terminal_summary_hook();

        let tray = ctx
            .tray
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(tray) = tray {
            tray.shutdown_async().await;
        }

        let _ = ctx
            .instance_guard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();

        ctx.shutdown_complete.store(true, Ordering::SeqCst);
        app.exit(0);
    });
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
fn get_bootstrap(state: tauri::State<'_, TauriAppState>) -> TauriBootstrapDto {
    state.bootstrap.clone()
}

#[tauri::command]
async fn pick_directories(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    app.dialog().file().pick_folders(move |folders| {
        let _ = tx.try_send(folders);
    });
    let folders = rx.recv().await.flatten().unwrap_or_default();
    Ok(folders
        .into_iter()
        .filter_map(|p| {
            p.into_path()
                .ok()
                .map(|pb| pb.to_string_lossy().into_owned())
        })
        .collect())
}

#[tauri::command]
async fn pick_files(
    app: tauri::AppHandle,
    extensions: Option<Vec<String>>,
) -> Result<Vec<String>, String> {
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    let mut builder = app.dialog().file();
    if let Some(exts) = extensions.as_ref().filter(|list| !list.is_empty()) {
        let refs: Vec<&str> = exts.iter().map(String::as_str).collect();
        builder = builder.add_filter("Files", &refs);
    }
    builder.pick_files(move |files| {
        let _ = tx.try_send(files);
    });
    let files = rx.recv().await.flatten().unwrap_or_default();
    Ok(files
        .into_iter()
        .filter_map(|p| {
            p.into_path()
                .ok()
                .map(|pb| pb.to_string_lossy().into_owned())
        })
        .collect())
}

#[tauri::command]
async fn save_file(
    app: tauri::AppHandle,
    default_name: Option<String>,
) -> Result<Option<String>, String> {
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    let mut builder = app.dialog().file();
    if let Some(name) = default_name.as_deref().filter(|n| !n.is_empty()) {
        builder = builder.set_file_name(name);
    }
    builder.save_file(move |file| {
        let _ = tx.try_send(file);
    });
    let selected = rx.recv().await.flatten();
    Ok(selected.and_then(|p| {
        p.into_path()
            .ok()
            .map(|pb| pb.to_string_lossy().into_owned())
    }))
}

fn validate_reveal_path(raw: &str) -> Result<PathBuf, String> {
    let validated = validate_requested_path(raw).map_err(|err| err.to_string())?;
    if !validated.exists() {
        return Err("requested path does not exist".to_owned());
    }
    Ok(validated)
}

fn reveal_target_on_os(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let spawned = {
        let target_dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        Command::new("xdg-open").arg(target_dir).spawn()
    };

    #[cfg(target_os = "macos")]
    let spawned = Command::new("open").args(["-R", "--"]).arg(path).spawn();

    #[cfg(target_os = "windows")]
    let spawned = if path.is_dir() {
        Command::new("explorer.exe").arg(path).spawn()
    } else {
        Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn()
    };

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let spawned: std::io::Result<std::process::Child> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "unsupported platform",
    ));

    let mut child =
        spawned.map_err(|err| format!("failed to launch system file manager: {err}"))?;
    tauri::async_runtime::spawn_blocking(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
fn reveal_in_folder(path: String) -> Result<(), String> {
    let validated = validate_reveal_path(&path)?;
    reveal_target_on_os(&validated)
}

fn setup_tray_and_notifications(handle: &tauri::AppHandle, shutdown: &ShutdownContext) {
    let initial_locale = shutdown
        .host_state
        .prefs
        .load_or_default()
        .unwrap_or_default()
        .locale;
    let callbacks = TrayCallbacks {
        on_open_ui: {
            let handle = handle.clone();
            Arc::new(move || focus_main_window(&handle))
        },
        on_quit: {
            let handle = handle.clone();
            let shutdown = shutdown.clone();
            Arc::new(move || {
                initiate_graceful_shutdown(handle.clone(), shutdown.clone());
            })
        },
    };

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let tray = {
        let dispatch_handle = handle.clone();
        let dispatcher: ads_desktop_host::tray::MainThreadDispatcher = Arc::new(move |job| {
            let _ = dispatch_handle.run_on_main_thread(job);
        });
        Arc::new(TrayController::start_sync_with_dispatcher(
            initial_locale,
            callbacks,
            shutdown.host_state.tray_available_flag(),
            dispatcher,
        ))
    };

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let tray = Arc::new(tauri::async_runtime::block_on(
        TrayController::start_with_availability_flag(
            initial_locale,
            callbacks,
            shutdown.host_state.tray_available_flag(),
        ),
    ));

    shutdown
        .host_state
        .set_tray_available(tray.tray_available());
    *shutdown.tray.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&tray));
    wire_terminal_summary_notifications(&shutdown.host_state, &tray);
}

fn acquire_primary_or_focus(data_dir: &Path) -> Result<Option<PrimaryInstanceGuard>, String> {
    match SingleInstanceLock::try_acquire(data_dir).map_err(|e| e.to_string())? {
        InstanceAcquireResult::Secondary { data_dir } => {
            let record =
                read_focus_record_with_retry(&data_dir, FOCUS_READ_RETRIES, FOCUS_READ_RETRY_DELAY)
                    .map_err(|err| err.to_string())?;
            if !send_focus_request(&record).map_err(|err| err.to_string())? {
                return Err("focus request was rejected".to_owned());
            }
            Ok(None)
        }
        InstanceAcquireResult::Primary(guard) => Ok(Some(guard)),
    }
}

fn handle_main_window_event(window: &tauri::Window, event: &WindowEvent) {
    if window.label() != "main" {
        return;
    }
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            let state = window.state::<TauriAppState>();
            let close_to_tray = state
                .shutdown
                .host_state
                .prefs
                .load_or_default()
                .is_ok_and(|p| p.close_to_tray);
            api.prevent_close();
            if should_close_to_tray(close_to_tray, state.shutdown.host_state.tray_available()) {
                let _ = window.hide();
            } else {
                initiate_graceful_shutdown(window.app_handle().clone(), state.shutdown.clone());
            }
        }
        WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
            let dropped: Vec<String> = paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let _ = window.emit("ads://file-drop", dropped);
        }
        _ => {}
    }
}

fn run_gui_mode(cli: CliArgs) -> Result<(), String> {
    let mode = resolve_workspace_mode_from_env(&WorkspaceResolveArgs {
        workspace: cli.workspace,
        portable: cli.portable,
    })
    .map_err(|err| err.to_string())?;

    let data_dir = workspace_data_dir(&mode);
    let Some(guard) = acquire_primary_or_focus(&data_dir)? else {
        return Ok(());
    };

    let focus_token = generate_hex_token_256().map_err(|err| err.to_string())?;
    let host_state = Arc::new(
        HostState::open(mode, TransportModeDto::Tauri, false, focus_token.clone())
            .map_err(|err| err.to_string())?,
    );

    let app_handle_slot: Arc<OnceLock<tauri::AppHandle>> = Arc::new(OnceLock::new());
    let on_focus = {
        let slot = Arc::clone(&app_handle_slot);
        Arc::new(move || {
            if let Some(app) = slot.get() {
                focus_main_window(app);
            }
        })
    };

    let server = tauri::async_runtime::block_on(BoundServer::bind(
        Arc::clone(&host_state),
        ServerConfig {
            on_focus: Some(on_focus),
            ..ServerConfig::default()
        },
    ))
    .map_err(|err| err.to_string())?;

    let port = server.port();
    let bootstrap = TauriBootstrapDto {
        base_url: server.base_url(),
        token: server.session_token().to_owned(),
        transport: TransportModeDto::Tauri,
        platform: std::env::consts::OS.to_owned(),
    };

    let (server_shutdown_tx, mut server_shutdown_rx) = tauri::async_runtime::channel::<()>(1);
    let server_task = tauri::async_runtime::spawn(async move {
        let _ = server
            .serve_with_shutdown(async move {
                let _ = server_shutdown_rx.recv().await;
            })
            .await;
    });

    let shutdown = ShutdownContext {
        host_state,
        tray: Arc::new(Mutex::new(None)),
        instance_guard: Arc::new(Mutex::new(Some(guard))),
        server_shutdown_tx: Arc::new(Mutex::new(Some(server_shutdown_tx))),
        server_task: Arc::new(Mutex::new(Some(server_task))),
        shutting_down: Arc::new(AtomicBool::new(false)),
        shutdown_complete: Arc::new(AtomicBool::new(false)),
    };

    let app_state = TauriAppState {
        bootstrap,
        shutdown: shutdown.clone(),
    };

    let setup_handle_slot = Arc::clone(&app_handle_slot);
    let setup_shutdown = shutdown.clone();
    let exit_shutdown = shutdown;

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(app_state)
        .setup(move |app| {
            let handle = app.handle().clone();
            let _ = setup_handle_slot.set(handle.clone());
            if let Some(guard) = setup_shutdown
                .instance_guard
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_mut()
            {
                guard
                    .write_focus_record(port, &focus_token)
                    .map_err(|err| Box::new(err) as Box<dyn std::error::Error>)?;
            }
            setup_tray_and_notifications(&handle, &setup_shutdown);
            Ok(())
        })
        .on_window_event(handle_main_window_event)
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            pick_directories,
            pick_files,
            save_file,
            reveal_in_folder
        ])
        .build(tauri::generate_context!())
        .map_err(|err| err.to_string())?;

    app.run(move |app_handle, event| {
        if let RunEvent::ExitRequested { api, .. } = event {
            if !exit_shutdown.shutdown_complete.load(Ordering::SeqCst) {
                api.prevent_exit();
                initiate_graceful_shutdown(app_handle.clone(), exit_shutdown.clone());
            }
        }
    });

    Ok(())
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_cli_args(&raw_args) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("angryscan-desktop argument error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if cli.app {
        let config = WebModeConfig {
            workspace: cli.workspace,
            portable: cli.portable,
            open_browser: !cli.no_open,
            spa_dir: None,
        };
        if let Err(err) = run_web_mode(config) {
            eprintln!("angryscan-desktop (--app) error: {err}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    #[cfg(target_os = "linux")]
    configure_linux_webkit_env();

    if let Err(err) = run_gui_mode(cli) {
        eprintln!("angryscan-desktop error: {err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{CliArgs, parse_cli_args, validate_reveal_path};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parse_cli_args_stops_at_double_dash() {
        let parsed = parse_cli_args(&args(&[
            "--portable",
            "--app",
            "--no-open",
            "--",
            "--unknown-after-dash",
            "--workspace",
            "/ignored",
        ]))
        .expect("parse valid args before --");

        assert_eq!(
            parsed,
            CliArgs {
                workspace: None,
                portable: true,
                app: true,
                no_open: true,
            }
        );
    }

    #[test]
    fn parse_cli_args_supports_workspace_forms() {
        let split = parse_cli_args(&args(&["--workspace", "/tmp/ws1"])).expect("split workspace");
        assert_eq!(split.workspace, Some(PathBuf::from("/tmp/ws1")));

        let inline = parse_cli_args(&args(&["--workspace=/tmp/ws2"])).expect("inline workspace");
        assert_eq!(inline.workspace, Some(PathBuf::from("/tmp/ws2")));
    }

    #[test]
    fn parse_cli_args_rejects_no_open_without_app() {
        let err = parse_cli_args(&args(&["--no-open"])).expect_err("must reject --no-open");
        assert!(err.contains("--app"));
    }

    #[test]
    fn parse_cli_args_rejects_unknown_flags_before_double_dash() {
        let err = parse_cli_args(&args(&["--bogus-flag"])).expect_err("must reject unknown flag");
        assert!(err.contains("--bogus-flag"));
    }

    #[test]
    fn validate_reveal_path_rejects_unsafe_and_missing_paths() {
        assert!(validate_reveal_path("relative/path.txt").is_err());
        assert!(validate_reveal_path("/tmp/bad\0path").is_err());
        assert!(validate_reveal_path(r"\\server\share\file.txt").is_err());
        assert!(validate_reveal_path("//server/share/file.txt").is_err());
        assert!(validate_reveal_path("/nonexistent_ads_reveal_test_path_999999").is_err());

        let existing = std::env::temp_dir();
        let ok = validate_reveal_path(&existing.to_string_lossy()).expect("temp dir exists");
        assert_eq!(ok, existing);
    }
}
