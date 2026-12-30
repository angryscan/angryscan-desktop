//! Core desktop host state: `HostState`, `ScanManager`, `OpenedScanCache`, `EventHub`,
//! and `UnlockRateLimiter`.

mod event_hub;
mod opened_cache;
mod rate_limiter;
mod scan_manager;

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ads_app::{AppErrorCode, Workspace, WorkspaceOpenOptions};
use ads_config::{KeyProviderSetting, WorkspaceMode, WorkspaceStore};
use zeroize::Zeroizing;

use crate::HostError;
use crate::dto::{
    KeyProviderDto, KeySourceDto, KeyStatusDto, KeyWarningDto, SseEventDto, SystemStatusDto,
    TransportModeDto, WorkspaceModeDto,
};
use crate::instance::{FOCUS_DEBOUNCE_DURATION, FocusGate};
use crate::prefs::DesktopPrefsStore;
use crate::workspace_resolve::reconcile_workspace_scans;

pub use event_hub::{EVENT_HUB_CAPACITY, EventHub};
pub use opened_cache::{OPENED_SCAN_CACHE_CAPACITY, OpenedScanCache};
pub use rate_limiter::UnlockRateLimiter;
pub use scan_manager::{
    DELETE_SCAN_LOCK_TIMEOUT, DISPLAY_LABEL_MAX_CHARS, ScanManager, TerminalSummaryCallback,
    sanitize_display_label,
};

/// Shared application state for the desktop host (Axum HTTP/SSE routes, Tauri shell, and tray).
pub struct HostState {
    /// Opened `ads-app` workspace.
    pub workspace: Arc<Workspace>,
    /// Atomic desktop UI preferences store (`desktop.toml`).
    pub prefs: DesktopPrefsStore,
    /// Mutex serializing `.adspack` import/delete operations.
    pub packs_lock: Arc<Mutex<()>>,
    /// Active scan and cached read-only scan manager.
    pub scans: ScanManager,
    /// Multiplexed SSE event broadcast hub.
    pub events: EventHub,
    /// Concurrency + soft backoff limiter for `POST /api/v1/auth/unlock`.
    pub unlock_limiter: UnlockRateLimiter,
    /// Whether a native system tray icon is available in the current session.
    pub tray_available: Arc<AtomicBool>,
    /// Constant-time validator and debounce gate for `POST /internal/focus`.
    pub focus_gate: Arc<FocusGate>,
    /// Active desktop transport mode.
    pub transport: TransportModeDto,
    /// Active workspace storage mode.
    pub workspace_mode: WorkspaceModeDto,
}

impl fmt::Debug for HostState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostState")
            .field("prefs", &self.prefs)
            .field("scans", &self.scans)
            .field("events", &self.events)
            .field("unlock_limiter", &self.unlock_limiter)
            .field(
                "tray_available",
                &self.tray_available.load(Ordering::Relaxed),
            )
            .field("focus_gate", &self.focus_gate)
            .field("transport", &self.transport)
            .field("workspace_mode", &self.workspace_mode)
            .finish_non_exhaustive()
    }
}

impl HostState {
    /// Opens the workspace, reconciles any interrupted scans, and constructs [`HostState`].
    ///
    /// Reads `ADS_PASSPHRASE` from the environment (treating empty string `""` as absent).
    /// When `config.key_provider` is `Passphrase` and no passphrase is provided, the
    /// workspace is opened in locked state via [`Workspace::open_locked`].
    pub fn open(
        mode: WorkspaceMode,
        transport: TransportModeDto,
        tray_available: bool,
        focus_token: String,
    ) -> Result<Self, HostError> {
        let env_passphrase = std::env::var("ADS_PASSPHRASE")
            .ok()
            .filter(|s| !s.is_empty())
            .map(Zeroizing::new);
        Self::open_with_passphrase(mode, transport, tray_available, focus_token, env_passphrase)
    }

    /// Opens a workspace using caller-supplied [`WorkspaceOpenOptions`] (without reading
    /// process environment variables for the passphrase).
    pub fn open_with_options(
        mut open_opts: WorkspaceOpenOptions,
        transport: TransportModeDto,
        tray_available: bool,
        focus_token: String,
    ) -> Result<Self, HostError> {
        let mode = open_opts.mode.clone();
        let workspace_mode = WorkspaceModeDto::from(&mode);
        let store = WorkspaceStore::from_mode(mode);
        store.init_dirs()?;
        let _reconciled = reconcile_workspace_scans(&store)?;

        let config = store.load_or_default_config()?;
        open_opts.passphrase = open_opts.passphrase.filter(|s| !s.is_empty());

        let workspace = if open_opts.passphrase.is_some() {
            Workspace::open(open_opts)?
        } else if matches!(config.key_provider, KeyProviderSetting::Passphrase { .. }) {
            Workspace::open_locked(open_opts)?
        } else {
            Workspace::open(open_opts)?
        };

        let prefs = DesktopPrefsStore::new(workspace.paths().config_dir());
        let events = EventHub::new();
        let scans = ScanManager::new(events.clone());

        Ok(Self {
            workspace: Arc::new(workspace),
            prefs,
            packs_lock: Arc::new(Mutex::new(())),
            scans,
            events,
            unlock_limiter: UnlockRateLimiter::new(),
            tray_available: Arc::new(AtomicBool::new(tray_available)),
            focus_gate: Arc::new(FocusGate::new(
                Zeroizing::new(focus_token),
                FOCUS_DEBOUNCE_DURATION,
            )),
            transport,
            workspace_mode,
        })
    }

    pub(crate) fn open_with_passphrase(
        mode: WorkspaceMode,
        transport: TransportModeDto,
        tray_available: bool,
        focus_token: String,
        env_passphrase: Option<Zeroizing<String>>,
    ) -> Result<Self, HostError> {
        let mut open_opts = WorkspaceOpenOptions::with_mode(mode);
        open_opts.passphrase = env_passphrase;
        Self::open_with_options(open_opts, transport, tray_available, focus_token)
    }

    /// Returns the current [`KeyStatusDto`] snapshot.
    #[must_use]
    pub fn key_status(&self) -> KeyStatusDto {
        key_status_for_workspace(&self.workspace)
    }

    /// Returns a reference to the scan manager.
    #[must_use]
    pub fn scans(&self) -> &ScanManager {
        &self.scans
    }

    /// Returns a reference to the multiplexed SSE event hub.
    #[must_use]
    pub fn events(&self) -> &EventHub {
        &self.events
    }

    /// Returns whether a native system tray icon is currently available.
    #[must_use]
    pub fn tray_available(&self) -> bool {
        self.tray_available.load(Ordering::SeqCst)
    }

    /// Updates the system tray availability flag.
    pub fn set_tray_available(&self, available: bool) {
        self.tray_available.store(available, Ordering::SeqCst);
    }

    /// Returns a clone of the shared tray availability flag (e.g. to bind directly to a `TrayController`).
    #[must_use]
    pub fn tray_available_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.tray_available)
    }

    /// Returns the current [`SystemStatusDto`] snapshot (`GET /api/v1/system/status`).
    #[must_use]
    pub fn system_status(&self) -> SystemStatusDto {
        let packs_count = u32::try_from(self.workspace.packs().len()).unwrap_or(u32::MAX);
        SystemStatusDto {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            transport: self.transport,
            workspace_mode: self.workspace_mode,
            data_dir: self.workspace.paths().data_dir().display().to_string(),
            key_status: self.key_status(),
            tray_available: self.tray_available.load(Ordering::Relaxed),
            packs_count,
            active_scan_ulids: self.scans.active_scan_ulids(),
        }
    }

    /// Unlocks the workspace reveal key using `passphrase`, guarded by [`UnlockRateLimiter`].
    ///
    /// The semaphore permit, backoff accounting, and `KeyStatusChanged` publication all run
    /// inside `spawn_blocking` before `_permit` is dropped, so cancelling the HTTP request
    /// mid-KDF cannot bypass exponential backoff or start a concurrent Argon2id derivation.
    pub async fn unlock(&self, passphrase: Zeroizing<String>) -> Result<KeyStatusDto, HostError> {
        let permit = self.unlock_limiter.try_acquire()?;
        let workspace = Arc::clone(&self.workspace);
        let unlock_limiter = self.unlock_limiter.clone();
        let events = self.events.clone();

        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            match workspace.unlock_keys(Some(&passphrase), None) {
                Ok(_source) => {
                    unlock_limiter.record_success();
                    let status = key_status_for_workspace(&workspace);
                    events.publish(SseEventDto::KeyStatusChanged {
                        key_status: status.clone(),
                    });
                    Ok(status)
                }
                Err(err) => {
                    if err.to_safe_error().code == AppErrorCode::WrongPassphrase {
                        unlock_limiter.record_wrong_passphrase();
                    }
                    Err(HostError::App(err))
                }
            }
        })
        .await
        .map_err(|_| HostError::Io(std::io::Error::other("unlock task failed")))?
    }

    /// Locks the workspace reveal key.
    ///
    /// For `Passphrase` provider, locking is idempotent and emits `KeyStatusChanged`.
    /// For `Auto` / `KeyFile` providers, returns [`HostError::Conflict`] (`409`).
    pub fn lock(&self) -> Result<KeyStatusDto, HostError> {
        let provider = key_provider_dto_from_setting(&self.workspace.config().key_provider);
        if provider != KeyProviderDto::Passphrase {
            return Err(HostError::Conflict(
                "workspace key locking is only supported for passphrase key provider".to_owned(),
            ));
        }

        match self.workspace.lock_keys() {
            Ok(()) => {
                let status = self.key_status();
                self.events.publish(SseEventDto::KeyStatusChanged {
                    key_status: status.clone(),
                });
                Ok(status)
            }
            Err(err) => {
                if err.to_safe_error().code == AppErrorCode::InvalidInput {
                    Err(HostError::Conflict(
                        "workspace key cannot be locked in current provider mode".to_owned(),
                    ))
                } else {
                    Err(HostError::App(err))
                }
            }
        }
    }
}

fn key_status_for_workspace(workspace: &Workspace) -> KeyStatusDto {
    let config = workspace.config();
    let provider = key_provider_dto_from_setting(&config.key_provider);
    let unlocked = workspace.is_unlocked();
    let key_source = workspace.key_source_opt().map(KeySourceDto::from);
    let key_warning = workspace.key_warning().map(KeyWarningDto::from);
    let key_id_hex = workspace.active_key_id_opt().map(hex::encode);

    KeyStatusDto {
        provider,
        unlocked,
        key_source,
        key_warning,
        key_id_hex,
    }
}

fn key_provider_dto_from_setting(setting: &KeyProviderSetting) -> KeyProviderDto {
    match setting {
        KeyProviderSetting::Auto { .. } => KeyProviderDto::Auto,
        KeyProviderSetting::Passphrase { .. } => KeyProviderDto::Passphrase,
        KeyProviderSetting::KeyFile { .. } => KeyProviderDto::KeyFile,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ads_config::{KeyProviderSetting, WorkspaceConfig, WorkspaceMode, WorkspaceStore};
    use http::StatusCode;
    use tempfile::tempdir;
    use zeroize::Zeroizing;

    use super::{DISPLAY_LABEL_MAX_CHARS, HostState, OpenedScanCache, sanitize_display_label};
    use crate::HostError;
    use crate::dto::{
        KeyProviderDto, ScanStatusDto, SseEventDto, StartScanRequestDto, TransportModeDto,
        WorkspaceModeDto,
    };
    use crate::instance::generate_hex_token_256;

    #[test]
    fn sanitize_display_label_strips_paths_userinfo_query_and_caps_length() {
        assert_eq!(
            sanitize_display_label("/home/alice/secrets/report.xlsx"),
            "report.xlsx"
        );
        assert_eq!(
            sanitize_display_label(r"C:\Users\Alice\Documents\payroll.csv"),
            "payroll.csv"
        );

        let url_label = sanitize_display_label(
            "https://admin:hunter2@db.internal:5432/prod/export.json?token=abc#top",
        );
        assert_eq!(url_label, "export.json");
        assert!(!url_label.contains("admin"));
        assert!(!url_label.contains("hunter2"));
        assert!(!url_label.contains("token=abc"));
        assert!(!url_label.contains("top"));

        let host_only =
            sanitize_display_label("postgres://user:pass@pg.example.com:5432?sslmode=require");
        assert_eq!(host_only, "pg.example.com:5432");
        assert!(!host_only.contains("pass"));

        let long_name = format!("/var/data/{}.txt", "a".repeat(200));
        let capped = sanitize_display_label(&long_name);
        assert!(capped.chars().count() <= DISPLAY_LABEL_MAX_CHARS);
        assert!(!capped.contains("/var/data/"));
    }

    #[test]
    fn host_state_auto_provider_opens_unlocked_and_rejects_lock_with_conflict() {
        let dir = tempdir().expect("temp workspace");
        let token = generate_hex_token_256().expect("focus token");
        let state = HostState::open(
            WorkspaceMode::Portable {
                root: dir.path().to_path_buf(),
            },
            TransportModeDto::Web,
            false,
            token,
        )
        .expect("open auto workspace");

        let status = state.system_status();
        assert_eq!(status.transport, TransportModeDto::Web);
        assert_eq!(status.workspace_mode, WorkspaceModeDto::Portable);
        assert!(!status.tray_available);
        assert_eq!(status.key_status.provider, KeyProviderDto::Auto);
        assert!(status.key_status.unlocked);
        assert!(status.key_status.key_id_hex.is_some());

        let err = state.lock().expect_err("lock must conflict on Auto");
        assert!(matches!(err, HostError::Conflict(_)));
        assert_eq!(err.status_code(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn host_state_passphrase_provider_opens_locked_unlocks_locks_and_rate_limits() {
        let dir = tempdir().expect("temp workspace");
        let mode = WorkspaceMode::Portable {
            root: dir.path().to_path_buf(),
        };
        let store = WorkspaceStore::from_mode(mode.clone());
        store.init_dirs().expect("init dirs");

        let cfg = WorkspaceConfig {
            key_provider: KeyProviderSetting::Passphrase { meta_path: None },
            ..WorkspaceConfig::default()
        };
        store.save_config(&cfg).expect("save passphrase config");

        let token = generate_hex_token_256().expect("focus token");
        let state = HostState::open(mode, TransportModeDto::Tauri, true, token)
            .expect("open locked passphrase workspace");

        let ks = state.key_status();
        assert_eq!(ks.provider, KeyProviderDto::Passphrase);
        assert!(!ks.unlocked);
        assert!(ks.key_id_hex.is_none());

        let mut rx = state.events.subscribe();

        // First unlock initializes passphrase KDF metadata and unlocks the key.
        let unlocked = state
            .unlock(Zeroizing::new("correct-horse-battery-staple".to_owned()))
            .await
            .expect("unlock passphrase");
        assert!(unlocked.unlocked);
        assert!(unlocked.key_id_hex.is_some());

        let ev = rx.try_recv().expect("KeyStatusChanged event after unlock");
        assert!(matches!(
            ev,
            SseEventDto::KeyStatusChanged { key_status } if key_status.unlocked
        ));

        // Lock is idempotent for Passphrase provider.
        let locked1 = state.lock().expect("first lock");
        assert!(!locked1.unlocked);
        let locked2 = state.lock().expect("second idempotent lock");
        assert!(!locked2.unlocked);

        // 5 consecutive wrong passphrases return 422 wrong_passphrase, then 6th triggers 429 RateLimited.
        for attempt in 0..5 {
            let wrong_err = state
                .unlock(Zeroizing::new(format!("wrong-passphrase-{attempt}")))
                .await
                .expect_err("wrong passphrase must fail");
            assert_eq!(wrong_err.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(wrong_err.to_api_error().code, "wrong_passphrase");
        }

        let throttled = state
            .unlock(Zeroizing::new("still-wrong".to_owned()))
            .await
            .expect_err("6th attempt must be rate limited");
        assert!(matches!(
            throttled,
            HostError::RateLimited {
                retry_after_secs: 1
            }
        ));
        assert_eq!(throttled.status_code(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[test]
    fn host_state_open_with_passphrase_unlocks_when_present_and_stays_locked_when_empty_or_none() {
        let dir = tempdir().expect("temp workspace");
        let mode = WorkspaceMode::Portable {
            root: dir.path().to_path_buf(),
        };
        let store = WorkspaceStore::from_mode(mode.clone());
        store.init_dirs().expect("init dirs");

        let cfg = WorkspaceConfig {
            key_provider: KeyProviderSetting::Passphrase { meta_path: None },
            ..WorkspaceConfig::default()
        };
        store.save_config(&cfg).expect("save passphrase config");

        let state_none = HostState::open_with_passphrase(
            mode.clone(),
            TransportModeDto::Web,
            false,
            generate_hex_token_256().expect("focus token"),
            None,
        )
        .expect("open locked with None");
        assert!(!state_none.workspace.is_unlocked());

        let state_empty = HostState::open_with_passphrase(
            mode.clone(),
            TransportModeDto::Web,
            false,
            generate_hex_token_256().expect("focus token"),
            Some(Zeroizing::new(String::new())),
        )
        .expect("open locked with empty passphrase");
        assert!(!state_empty.workspace.is_unlocked());

        let state_unlocked = HostState::open_with_passphrase(
            mode,
            TransportModeDto::Web,
            false,
            generate_hex_token_256().expect("focus token"),
            Some(Zeroizing::new("env-passphrase-123".to_owned())),
        )
        .expect("open unlocked with passphrase");
        assert!(state_unlocked.workspace.is_unlocked());
        assert!(state_unlocked.key_status().unlocked);
        assert!(state_unlocked.key_status().key_id_hex.is_some());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn scan_cache_lru_sse_ordering_and_delete_scan_under_per_ulid_rwlock() {
        let dir = tempdir().expect("temp workspace");
        let target_dir = tempdir().expect("temp scan target");
        fs::write(target_dir.path().join("sample.txt"), b"hello world").expect("write sample");

        let token = generate_hex_token_256().expect("focus token");
        let state = HostState::open(
            WorkspaceMode::Portable {
                root: dir.path().to_path_buf(),
            },
            TransportModeDto::Web,
            false,
            token,
        )
        .expect("open workspace");

        // Reject empty targets.
        let empty_err = state
            .scans
            .start_local_scan(
                Arc::clone(&state.workspace),
                StartScanRequestDto {
                    targets: Vec::new(),
                    display_name: None,
                    profile_selector: None,
                    fast_scan: false,
                },
            )
            .await
            .expect_err("empty targets rejected");
        assert!(matches!(empty_err, HostError::InvalidInput(_)));

        let mut sse_rx = state.events.subscribe();

        // Start 3 quick scans to test SSE ordering, LRU cache (cap = 2), and deletion.
        let mut ulids = Vec::new();
        for idx in 0..3 {
            let started = state
                .scans
                .start_local_scan(
                    Arc::clone(&state.workspace),
                    StartScanRequestDto {
                        targets: vec![target_dir.path().to_string_lossy().into_owned()],
                        display_name: Some(format!("scan-{idx}")),
                        profile_selector: None,
                        fast_scan: true,
                    },
                )
                .await
                .expect("start local scan");
            ulids.push(started.scan_ulid);
        }

        // Wait for all 3 scans to complete and verify pause_all_active_with_timeout doesn't hang.
        state
            .scans
            .pause_all_active_with_timeout(Duration::from_secs(10))
            .await;
        let deadline = Instant::now() + Duration::from_secs(15);
        while !state.scans.active_scan_ulids().is_empty() {
            assert!(Instant::now() < deadline, "scans did not finish in time");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Verify Running always precedes terminal state for the first scan.
        let mut first_states = Vec::new();
        while let Ok(ev) = sse_rx.try_recv() {
            if let SseEventDto::ScanStateChanged {
                scan_ulid, status, ..
            } = ev
            {
                if scan_ulid == ulids[0] {
                    first_states.push(status);
                }
            }
        }
        assert!(
            first_states.len() >= 2,
            "expected Running + terminal state, got {first_states:?}"
        );
        assert_eq!(first_states[0], ScanStatusDto::Running);
        assert_ne!(
            *first_states.last().expect("last state"),
            ScanStatusDto::Running
        );

        // Verify bounded LRU eviction on OpenedScanCache (cap = 2).
        let small_cache = OpenedScanCache::new(2);
        let _s0 = small_cache
            .get_or_open(state.workspace.store(), &ulids[0])
            .expect("open s0");
        let _s1 = small_cache
            .get_or_open(state.workspace.store(), &ulids[1])
            .expect("open s1");
        assert_eq!(small_cache.len(), 2);
        // Touch s0 to promote it to MRU, then open s2 -> s1 gets evicted, len stays 2.
        let _s0_hit = small_cache
            .get_or_open(state.workspace.store(), &ulids[0])
            .expect("hit s0");
        let _s2 = small_cache
            .get_or_open(state.workspace.store(), &ulids[2])
            .expect("open s2");
        assert_eq!(small_cache.len(), 2);

        // Missing ULID overview does not leak an entry in `ulid_locks`.
        let missing_err = state
            .scans
            .get_scan_overview(
                Arc::clone(&state.workspace),
                "01NONEXISTENT0000000000000".to_owned(),
            )
            .await
            .expect_err("missing scan overview");
        assert_eq!(missing_err.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(state.scans.opened_cache().lock_count(), 0);

        // Overview via ScanManager caches the opened scan.
        let overview = state
            .scans
            .get_scan_overview(Arc::clone(&state.workspace), ulids[0].clone())
            .await
            .expect("get overview");
        assert_eq!(overview.scan_ulid, ulids[0]);
        assert!(!overview.active);

        // Holding per-ULID read lock causes delete_scan to fail with RetryableConflict (409).
        let ulid_lock = state.scans.opened_cache().ulid_lock(&ulids[0]);
        let read_guard = ulid_lock.read_owned().await;
        let conflict = state
            .scans
            .delete_scan(Arc::clone(&state.workspace), ulids[0].clone())
            .await
            .expect_err("delete must conflict while read lock held");
        assert!(matches!(conflict, HostError::RetryableConflict(_)));
        assert!(conflict.to_api_error().retryable);
        drop(read_guard);

        // Once read lock is released, delete_scan succeeds and evicts the scan.
        state
            .scans
            .delete_scan(Arc::clone(&state.workspace), ulids[0].clone())
            .await
            .expect("delete scan succeeds");

        let remaining = state
            .scans
            .list_scans(Arc::clone(&state.workspace))
            .await
            .expect("list remaining scans");
        assert!(!remaining.iter().any(|item| item.scan_ulid == ulids[0]));
    }
}
