//! Headless localhost web host runner (`angryscan-web` and `angryscan-desktop --app`).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::watch;

use crate::HostError;
use crate::dto::TransportModeDto;
use crate::http_server::{BoundServer, ServerConfig, SessionAuth};
use crate::instance::{
    FOCUS_READ_RETRIES, FOCUS_READ_RETRY_DELAY, InstanceAcquireResult, PrimaryInstanceGuard,
    SingleInstanceLock, generate_hex_token_256, read_focus_record_with_retry, send_focus_request,
};
use crate::state::HostState;
use crate::tray::{TrayCallbacks, TrayController, wire_terminal_summary_notifications};
use crate::workspace_resolve::{
    WorkspaceResolveArgs, resolve_workspace_mode_from_env, workspace_data_dir,
};

/// Maximum time allowed for active scans to pause cleanly during graceful shutdown.
pub const SHUTDOWN_PAUSE_TIMEOUT: Duration = Duration::from_secs(10);

/// Configuration for running the headless localhost web host (`angryscan-web` / `--app`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebModeConfig {
    /// Explicit workspace root directory (`--workspace <PATH>`).
    pub workspace: Option<PathBuf>,
    /// Explicit portable workspace mode (`--portable`).
    pub portable: bool,
    /// Whether to automatically open the system browser on startup and focus events (`!no_open`).
    pub open_browser: bool,
    /// Optional SPA directory on disk (dev/testing override).
    pub spa_dir: Option<PathBuf>,
}

impl Default for WebModeConfig {
    fn default() -> Self {
        Self {
            workspace: None,
            portable: false,
            open_browser: true,
            spa_dir: None,
        }
    }
}

/// Runs the standalone headless localhost web host (`127.0.0.1:0`).
///
/// If another instance already holds the workspace lock, forwards a focus request via
/// `.desktop.focus` and returns `Ok(())`.
///
/// On Linux, registers a pure-Rust D-Bus system tray (`ksni`, bounded by 2s).
/// On Windows/macOS, standalone headless web mode does not pump a native Win32 / `CFRunLoop`
/// GUI event loop, so it truthfully disables the system tray (`tray_available = false`) rather
/// than registering an unresponsive tray icon.
pub fn run_web_mode(config: WebModeConfig) -> Result<(), HostError> {
    let mode = resolve_workspace_mode_from_env(&WorkspaceResolveArgs {
        workspace: config.workspace.clone(),
        portable: config.portable,
    })?;

    let data_dir = workspace_data_dir(&mode);

    let guard = match SingleInstanceLock::try_acquire(&data_dir)? {
        InstanceAcquireResult::Secondary { data_dir } => {
            let record = read_focus_record_with_retry(
                &data_dir,
                FOCUS_READ_RETRIES,
                FOCUS_READ_RETRY_DELAY,
            )?;
            if !send_focus_request(&record)? {
                return Err(HostError::FocusRequestFailed(
                    "focus request was rejected".to_owned(),
                ));
            }
            return Ok(());
        }
        InstanceAcquireResult::Primary(guard) => guard,
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_primary_web_host(mode, config, guard))
}

type UiCallback = Arc<dyn Fn() + Send + Sync>;

fn build_open_ui_callbacks(
    open_browser: bool,
    launch_target: Arc<OnceLock<(u16, Arc<SessionAuth>)>>,
    opener: Arc<dyn Fn(&str) + Send + Sync>,
) -> (UiCallback, UiCallback) {
    let open_browser_now: UiCallback = Arc::new(move || {
        if let Some((port, auth)) = launch_target.get() {
            let token = auth.issue_bootstrap_token();
            let url = format!("http://127.0.0.1:{port}/#bootstrap={token}");
            opener(&url);
        }
    });

    let on_auto_open: UiCallback = {
        let open_browser_now = Arc::clone(&open_browser_now);
        Arc::new(move || {
            if !open_browser {
                return;
            }
            open_browser_now();
        })
    };

    (open_browser_now, on_auto_open)
}

async fn run_primary_web_host(
    mode: ads_config::WorkspaceMode,
    config: WebModeConfig,
    mut guard: PrimaryInstanceGuard,
) -> Result<(), HostError> {
    let focus_token = generate_hex_token_256()?;
    let state = Arc::new(HostState::open(
        mode,
        TransportModeDto::Web,
        false,
        focus_token.clone(),
    )?);

    let launch_target: Arc<OnceLock<(u16, Arc<SessionAuth>)>> = Arc::new(OnceLock::new());
    let (open_browser_now, on_auto_open) = build_open_ui_callbacks(
        config.open_browser,
        Arc::clone(&launch_target),
        Arc::new(|url| {
            let _ = open::that_detached(url);
        }),
    );

    let (quit_tx, mut quit_rx) = watch::channel(false);
    let quit_tx = Arc::new(quit_tx);
    let on_quit: UiCallback = {
        let quit_tx = Arc::clone(&quit_tx);
        Arc::new(move || {
            let _ = quit_tx.send(true);
        })
    };

    // Bind the HTTP server, start serving, and write `.desktop.focus` BEFORE tray registration
    // so a 2s StatusNotifierWatcher timeout cannot starve a secondary instance's 600ms focus retry.
    let server = BoundServer::bind(
        Arc::clone(&state),
        ServerConfig {
            on_focus: Some(Arc::clone(&on_auto_open)),
            spa_dir: config.spa_dir,
            ..ServerConfig::default()
        },
    )
    .await?;

    let port = server.port();
    let base_url = server.base_url();
    let _ = launch_target.set((port, server.auth()));

    let (server_shutdown_tx, mut server_shutdown_rx) = watch::channel(false);
    let mut server_task = tokio::spawn(async move {
        server
            .serve_with_shutdown(async move {
                while !*server_shutdown_rx.borrow() {
                    if server_shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await
    });

    if let Err(err) = guard.write_focus_record(port, &focus_token) {
        let _ = server_shutdown_tx.send(true);
        let _ = server_task.await;
        return Err(err);
    }

    // Print ONLY the safe loopback base URL (never bootstrap, session, or focus tokens).
    println!("{base_url}");
    if config.open_browser {
        (on_auto_open)();
    }

    let initial_locale = state.prefs.load_or_default().unwrap_or_default().locale;
    let tray = Arc::new(
        TrayController::start_with_availability_flag(
            initial_locale,
            TrayCallbacks {
                on_open_ui: open_browser_now,
                on_quit,
            },
            state.tray_available_flag(),
        )
        .await,
    );
    state.set_tray_available(tray.tray_available());
    wire_terminal_summary_notifications(&state, &tray);

    let early_server_result = tokio::select! {
        () = wait_for_shutdown_trigger(&mut quit_rx) => None,
        res = &mut server_task => Some(res),
    };

    // A second SIGINT during graceful shutdown forces immediate exit (code 130).
    let force_exit_task = tokio::spawn(async {
        if tokio::signal::ctrl_c().await.is_ok() {
            std::process::exit(130);
        }
    });

    state
        .scans()
        .pause_all_active_with_timeout(SHUTDOWN_PAUSE_TIMEOUT)
        .await;
    let _ = server_shutdown_tx.send(true);

    let join_res = match early_server_result {
        Some(res) => res,
        None => server_task.await,
    };

    force_exit_task.abort();

    // Always clear hooks and tear down the tray handle before dropping the lock/focus guard.
    state.scans().clear_terminal_summary_hook();
    tray.shutdown_async().await;
    drop(tray);
    drop(guard);

    join_res.map_err(|_| HostError::Io(std::io::Error::other("HTTP server task panicked")))?
}

async fn wait_for_shutdown_trigger(quit_rx: &mut watch::Receiver<bool>) {
    let quit_wait = async {
        while !*quit_rx.borrow() {
            if quit_rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut sigterm = signal(SignalKind::terminate()).ok();
        let sigterm_wait = async {
            match sigterm.as_mut() {
                Some(stream) => {
                    let _ = stream.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = sigterm_wait => {}
            () = quit_wait => {}
        }
    }

    #[cfg(not(unix))]
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = quit_wait => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, OnceLock};

    use super::{WebModeConfig, build_open_ui_callbacks};
    use crate::http_server::SessionAuth;

    #[test]
    fn default_web_mode_config_opens_browser() {
        let cfg = WebModeConfig::default();
        assert!(cfg.open_browser);
        assert!(!cfg.portable);
        assert!(cfg.workspace.is_none());
        assert!(cfg.spa_dir.is_none());
    }

    #[test]
    fn tray_open_ui_opens_browser_even_when_no_open_is_set() {
        let auth = Arc::new(SessionAuth::generate().expect("session auth"));
        let launch_target: Arc<OnceLock<(u16, Arc<SessionAuth>)>> = Arc::new(OnceLock::new());
        let _ = launch_target.set((43210, Arc::clone(&auth)));

        let launched_urls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let launch_fn = {
            let launched_urls = Arc::clone(&launched_urls);
            Arc::new(move |url: &str| {
                launched_urls.lock().expect("lock").push(url.to_owned());
            })
        };

        let (on_tray_open_ui, on_auto_open) =
            build_open_ui_callbacks(false, Arc::clone(&launch_target), launch_fn);

        // `--no-open` suppresses startup/focus auto-open.
        on_auto_open();
        assert!(launched_urls.lock().expect("lock").is_empty());

        // Explicit tray "Open UI" click ALWAYS issues a fresh bootstrap token and opens browser.
        on_tray_open_ui();
        let urls = launched_urls.lock().expect("lock");
        assert_eq!(urls.len(), 1);
        let token = urls[0]
            .strip_prefix("http://127.0.0.1:43210/#bootstrap=")
            .expect("bootstrap url prefix");
        assert_eq!(token.len(), 64);
        assert!(auth.exchange_bootstrap_token(token));
    }
}
