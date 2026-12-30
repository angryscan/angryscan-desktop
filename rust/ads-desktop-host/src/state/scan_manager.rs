//! Active scan lifecycle management, SSE progress forwarding, cached read-only views,
//! and safe per-ULID deletion.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ads_app::{
    AppErrorCode, FsDiscoveryConfig, ResumeScanOptions, ScanEvent, ScanIndexEntry, ScanOverview,
    ScanSession, ScanSource, ScanTraySummary, ScanView, StartScanOptions, Workspace,
};
use ads_types::ReadPlan;
use tokio::sync::watch;

use crate::HostError;
use crate::dto::{
    ActiveObjectProgressDto, ScanActionResponseDto, ScanListItemDto, ScanOverviewDto,
    ScanStatusDto, SseEventDto, StartScanRequestDto, StartScanResponseDto,
};
use crate::state::event_hub::EventHub;
use crate::state::opened_cache::OpenedScanCache;

/// Maximum character length of a sanitized object display label.
pub const DISPLAY_LABEL_MAX_CHARS: usize = 120;

/// Maximum number of active objects included in a single `ScanProgress` SSE event.
pub const MAX_SSE_ACTIVE_OBJECTS: usize = 8;

/// Timeout when acquiring the per-ULID write lock before deleting or resuming a scan.
pub const DELETE_SCAN_LOCK_TIMEOUT: Duration = Duration::from_secs(2);

/// Deterministic `FastScan` parameters when `fast_scan = true`.
const FAST_SCAN_SEED: u64 = 0x517c_c1b7_2722_0a95;
const FAST_SCAN_NUM_WINDOWS: usize = 8;
const FAST_SCAN_WINDOW_SIZE: u64 = 64 * 1024;

/// Optional callback invoked when an active scan reaches a terminal state.
pub type TerminalSummaryCallback = Arc<dyn Fn(ScanTraySummary) + Send + Sync>;

/// Extracts a safe short display label (basename only, without full filesystem path,
/// URL userinfo, `?query`, or `#fragment`), runs it through `sanitize_error_or_detail_text`,
/// and truncates to at most [`DISPLAY_LABEL_MAX_CHARS`] (`120`) characters.
#[must_use]
pub fn sanitize_display_label(uri: &str) -> String {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let without_fragment = trimmed.split('#').next().unwrap_or(trimmed);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);

    let candidate = if let Some((_, after_scheme)) = without_query.split_once("://") {
        let (authority, path_part) = match after_scheme.find('/') {
            Some(idx) => (&after_scheme[..idx], &after_scheme[idx + 1..]),
            None => (after_scheme, ""),
        };
        let host_only = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        path_part
            .split(['/', '\\'])
            .rev()
            .find(|seg| !seg.is_empty())
            .unwrap_or(host_only)
    } else {
        without_query
            .split(['/', '\\'])
            .rev()
            .find(|seg| !seg.is_empty())
            .unwrap_or(without_query)
    };

    let sanitized = ads_app::sanitize_error_or_detail_text(candidate);
    sanitized.chars().take(DISPLAY_LABEL_MAX_CHARS).collect()
}

struct UlidLockCleanup {
    cache: Arc<OpenedScanCache>,
    ulid: String,
}

impl UlidLockCleanup {
    fn new(cache: Arc<OpenedScanCache>, ulid: String) -> Self {
        Self { cache, ulid }
    }
}

impl Drop for UlidLockCleanup {
    fn drop(&mut self) {
        self.cache.remove_ulid_lock(&self.ulid);
    }
}

struct GuardedUlidLock<G> {
    guard: Option<G>,
    cache: Arc<OpenedScanCache>,
    ulid: String,
}

impl<G> GuardedUlidLock<G> {
    fn new(guard: G, cache: Arc<OpenedScanCache>, ulid: String) -> Self {
        Self {
            guard: Some(guard),
            cache,
            ulid,
        }
    }
}

impl<G> Drop for GuardedUlidLock<G> {
    fn drop(&mut self) {
        // Release the owned lock guard first so Arc strong_count reaches 1 before map cleanup.
        drop(self.guard.take());
        self.cache.remove_ulid_lock(&self.ulid);
    }
}

struct ActiveScanEntry {
    session: Arc<Mutex<Option<ScanSession>>>,
    latest_tray_summary: Arc<Mutex<ScanTraySummary>>,
    done_rx: watch::Receiver<bool>,
}

/// Manages active scan sessions, SSE progress forwarding, cached read-only views,
/// and safe per-ULID deletion.
#[derive(Clone)]
pub struct ScanManager {
    active_scans: Arc<Mutex<HashMap<String, ActiveScanEntry>>>,
    opened_cache: Arc<OpenedScanCache>,
    events: EventHub,
    on_terminal_summary: Arc<Mutex<Option<TerminalSummaryCallback>>>,
}

impl fmt::Debug for ScanManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active_count = self
            .active_scans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        f.debug_struct("ScanManager")
            .field("active_count", &active_count)
            .field("opened_cache", &self.opened_cache)
            .field("events", &self.events)
            .finish_non_exhaustive()
    }
}

impl ScanManager {
    /// Creates a new [`ScanManager`] wired to `events`.
    #[must_use]
    pub fn new(events: EventHub) -> Self {
        Self {
            active_scans: Arc::new(Mutex::new(HashMap::new())),
            opened_cache: Arc::new(OpenedScanCache::default()),
            events,
            on_terminal_summary: Arc::new(Mutex::new(None)),
        }
    }

    /// Attaches a callback invoked with the final [`ScanTraySummary`] whenever an active scan finishes.
    #[must_use]
    pub fn with_terminal_summary_hook(self, hook: TerminalSummaryCallback) -> Self {
        self.set_terminal_summary_hook(hook);
        self
    }

    /// Sets or replaces the callback invoked with the final [`ScanTraySummary`] whenever an active scan finishes.
    pub fn set_terminal_summary_hook(&self, hook: TerminalSummaryCallback) {
        *self
            .on_terminal_summary
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    /// Clears any previously registered terminal summary callback.
    pub fn clear_terminal_summary_hook(&self) {
        *self
            .on_terminal_summary
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Returns a reference to the bounded [`OpenedScanCache`].
    #[must_use]
    pub fn opened_cache(&self) -> &Arc<OpenedScanCache> {
        &self.opened_cache
    }

    /// Returns sorted ULIDs of currently active scans.
    #[must_use]
    pub fn active_scan_ulids(&self) -> Vec<String> {
        let mut ulids: Vec<String> = self
            .active_scans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        ulids.sort();
        ulids
    }

    /// Returns the latest [`ScanTraySummary`] for an active scan, if present.
    #[must_use]
    pub fn latest_tray_summary(&self, ulid: &str) -> Option<ScanTraySummary> {
        let active = self
            .active_scans
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        active.get(ulid).map(|entry| {
            entry
                .latest_tray_summary
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        })
    }

    /// Starts a new local filesystem scan.
    pub async fn start_local_scan(
        &self,
        workspace: Arc<Workspace>,
        req: StartScanRequestDto,
    ) -> Result<StartScanResponseDto, HostError> {
        if req.targets.is_empty() {
            return Err(HostError::InvalidInput(
                "at least one scan target is required".to_owned(),
            ));
        }

        let resolved_profile_selector = match req.profile_selector.as_deref() {
            Some(selector) => resolve_profile_selector(&workspace, selector)?,
            None => None,
        };

        let mut target_paths = Vec::with_capacity(req.targets.len());
        for target in &req.targets {
            target_paths.push(crate::fs_browser::validate_requested_path(target)?);
        }
        let read_plan = if req.fast_scan {
            ReadPlan::FastScan {
                seed: FAST_SCAN_SEED,
                num_windows: FAST_SCAN_NUM_WINDOWS,
                window_size: FAST_SCAN_WINDOW_SIZE,
            }
        } else {
            ReadPlan::Full
        };

        let options = StartScanOptions {
            display_name: req.display_name,
            profile_selector: resolved_profile_selector,
            read_plan: Some(read_plan),
            ..StartScanOptions::default()
        };

        let session = tokio::task::spawn_blocking(move || {
            ads_app::start_scan(
                &workspace,
                ScanSource::Fs(FsDiscoveryConfig::new(target_paths)),
                options,
            )
        })
        .await
        .map_err(|_| HostError::Io(std::io::Error::other("start scan task failed")))??;

        let scan_ulid = session
            .scan_ulid()
            .ok_or_else(|| HostError::Io(std::io::Error::other("started scan has no ULID")))?
            .to_owned();
        self.register_active_session(scan_ulid.clone(), session)?;

        Ok(StartScanResponseDto {
            scan_ulid,
            status: ScanStatusDto::Running,
        })
    }

    /// Requests pause on an active scan.
    pub fn pause_scan(&self, ulid: &str) -> Result<ScanActionResponseDto, HostError> {
        let session_slot = {
            let active = self
                .active_scans
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            active
                .get(ulid)
                .map(|entry| Arc::clone(&entry.session))
                .ok_or_else(|| HostError::NotFound("active scan not found".to_owned()))?
        };

        let guard = session_slot.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(session) = guard.as_ref() else {
            return Err(HostError::NotFound(
                "active scan already finished".to_owned(),
            ));
        };
        session.pause();

        Ok(ScanActionResponseDto {
            scan_ulid: ulid.to_owned(),
            status: ScanStatusDto::Paused,
        })
    }

    /// Requests cancellation on an active scan.
    pub fn cancel_scan(&self, ulid: &str) -> Result<ScanActionResponseDto, HostError> {
        let session_slot = {
            let active = self
                .active_scans
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            active
                .get(ulid)
                .map(|entry| Arc::clone(&entry.session))
                .ok_or_else(|| HostError::NotFound("active scan not found".to_owned()))?
        };

        let guard = session_slot.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(session) = guard.as_ref() else {
            return Err(HostError::NotFound(
                "active scan already finished".to_owned(),
            ));
        };
        session.cancel();

        Ok(ScanActionResponseDto {
            scan_ulid: ulid.to_owned(),
            status: ScanStatusDto::Cancelled,
        })
    }

    /// Resumes a paused or interrupted scan under the per-ULID write lock to serialize
    /// against concurrent `resume_scan`, `delete_scan`, and `get_scan_overview`.
    pub async fn resume_scan(
        &self,
        workspace: Arc<Workspace>,
        ulid: String,
    ) -> Result<ScanActionResponseDto, HostError> {
        if self.is_active(&ulid) {
            return Err(HostError::ScanAlreadyActive);
        }

        let _await_cleanup = UlidLockCleanup::new(Arc::clone(&self.opened_cache), ulid.clone());
        let ulid_lock = self.opened_cache.ulid_lock(&ulid);
        let write_guard = tokio::time::timeout(DELETE_SCAN_LOCK_TIMEOUT, ulid_lock.write_owned())
            .await
            .map_err(|_| {
                HostError::RetryableConflict(
                    "scan is currently busy; retry resume shortly".to_owned(),
                )
            })?;
        let guarded_write =
            GuardedUlidLock::new(write_guard, Arc::clone(&self.opened_cache), ulid.clone());

        if self.is_active(&ulid) {
            return Err(HostError::ScanAlreadyActive);
        }

        self.opened_cache.evict(&ulid);

        let ulid_for_resume = ulid.clone();
        let (session, guarded_write) = tokio::task::spawn_blocking(move || {
            let session =
                ads_app::resume_scan(&workspace, &ulid_for_resume, ResumeScanOptions::default())?;
            Ok::<_, HostError>((session, guarded_write))
        })
        .await
        .map_err(|_| HostError::Io(std::io::Error::other("resume scan task failed")))??;

        self.register_active_session(ulid.clone(), session)?;
        drop(guarded_write);

        Ok(ScanActionResponseDto {
            scan_ulid: ulid,
            status: ScanStatusDto::Running,
        })
    }

    /// Lists all scans known to the workspace, using `live_scan()` for active scans
    /// and per-ULID read locks for inactive scans so concurrently deleted scans are omitted.
    pub async fn list_scans(
        &self,
        workspace: Arc<Workspace>,
    ) -> Result<Vec<ScanListItemDto>, HostError> {
        let ws_for_index = Arc::clone(&workspace);
        let entries = tokio::task::spawn_blocking(move || {
            ScanView::from_workspace_store(ws_for_index.store()).list_scans()
        })
        .await
        .map_err(|_| HostError::Io(std::io::Error::other("list scans task failed")))??;

        let mut items = Vec::with_capacity(entries.len());
        for entry in entries {
            let ulid = entry.scan_ulid.clone();
            if let Some(live) = self.live_scan_handle(&ulid) {
                let overview = tokio::task::spawn_blocking(move || live.overview())
                    .await
                    .map_err(|_| HostError::Io(std::io::Error::other("overview task failed")))?;
                items.push(map_scan_list_item(entry, Some(&overview), true));
                continue;
            }

            let _await_cleanup = UlidLockCleanup::new(Arc::clone(&self.opened_cache), ulid.clone());
            let ulid_lock = self.opened_cache.ulid_lock(&ulid);
            let read_guard = ulid_lock.read_owned().await;
            let guarded_read =
                GuardedUlidLock::new(read_guard, Arc::clone(&self.opened_cache), ulid.clone());
            let ws_for_open = Arc::clone(&workspace);
            let ulid_for_open = ulid.clone();
            let opened_res = tokio::task::spawn_blocking(move || {
                let _guard = guarded_read;
                ScanView::from_workspace_store(ws_for_open.store())
                    .open_scan(&ulid_for_open)
                    .map(|opened| opened.overview())
            })
            .await
            .map_err(|_| HostError::Io(std::io::Error::other("overview task failed")))?;

            match opened_res {
                Ok(overview) => {
                    items.push(map_scan_list_item(
                        entry,
                        Some(&overview),
                        self.is_active(&ulid),
                    ));
                }
                Err(err) if err.to_safe_error().code == AppErrorCode::ScanNotFound => {
                    // Concurrently deleted between index read and open; omit phantom row.
                }
                Err(_) => {
                    items.push(map_scan_list_item(entry, None, self.is_active(&ulid)));
                }
            }
        }

        Ok(items)
    }

    /// Returns a detailed overview for a single scan (from its live handle if active,
    /// otherwise through the bounded [`OpenedScanCache`] under a per-ULID read lock).
    pub async fn get_scan_overview(
        &self,
        workspace: Arc<Workspace>,
        ulid: String,
    ) -> Result<ScanOverviewDto, HostError> {
        if let Some(live) = self.live_scan_handle(&ulid) {
            let overview = tokio::task::spawn_blocking(move || live.overview())
                .await
                .map_err(|_| HostError::Io(std::io::Error::other("overview task failed")))?;
            return Ok(map_scan_overview(overview, true));
        }

        let _await_cleanup = UlidLockCleanup::new(Arc::clone(&self.opened_cache), ulid.clone());
        let ulid_lock = self.opened_cache.ulid_lock(&ulid);
        let read_guard = ulid_lock.read_owned().await;
        let guarded_read =
            GuardedUlidLock::new(read_guard, Arc::clone(&self.opened_cache), ulid.clone());

        // Re-check live handle under read lock so a scan resumed concurrently is never
        // cached as a stale read-only OpenedScan.
        if let Some(live) = self.live_scan_handle(&ulid) {
            drop(guarded_read);
            let overview = tokio::task::spawn_blocking(move || live.overview())
                .await
                .map_err(|_| HostError::Io(std::io::Error::other("overview task failed")))?;
            return Ok(map_scan_overview(overview, true));
        }

        let cache = Arc::clone(&self.opened_cache);
        let ulid_for_open = ulid.clone();

        let overview = tokio::task::spawn_blocking(move || -> Result<ScanOverview, HostError> {
            let _guard = guarded_read;
            let opened = cache.get_or_open(workspace.store(), &ulid_for_open)?;
            Ok(opened.overview())
        })
        .await
        .map_err(|_| HostError::Io(std::io::Error::other("overview task failed")))??;

        Ok(map_scan_overview(overview, self.is_active(&ulid)))
    }

    /// Safely deletes a non-active scan under its per-ULID write lock, evicting any cached handle first.
    pub async fn delete_scan(
        &self,
        workspace: Arc<Workspace>,
        ulid: String,
    ) -> Result<(), HostError> {
        if self.is_active(&ulid) {
            return Err(HostError::ScanAlreadyActive);
        }

        let _await_cleanup = UlidLockCleanup::new(Arc::clone(&self.opened_cache), ulid.clone());
        let ulid_lock = self.opened_cache.ulid_lock(&ulid);
        let write_guard = tokio::time::timeout(DELETE_SCAN_LOCK_TIMEOUT, ulid_lock.write_owned())
            .await
            .map_err(|_| {
                HostError::RetryableConflict(
                    "scan is currently being read; retry deletion shortly".to_owned(),
                )
            })?;
        let guarded_write =
            GuardedUlidLock::new(write_guard, Arc::clone(&self.opened_cache), ulid.clone());

        // Re-check active state after acquiring the write lock.
        if self.is_active(&ulid) {
            return Err(HostError::ScanAlreadyActive);
        }

        self.opened_cache.evict(&ulid);

        let ulid_for_delete = ulid.clone();
        let deleted = tokio::task::spawn_blocking(move || {
            let _guard = guarded_write;
            ScanView::from_workspace_store(workspace.store()).delete_scan(&ulid_for_delete)
        })
        .await
        .map_err(|_| HostError::Io(std::io::Error::other("delete scan task failed")))??;

        if !deleted {
            return Err(HostError::NotFound("scan not found".to_owned()));
        }

        Ok(())
    }

    /// Requests pause on all currently active scans and waits up to `timeout` for them to settle.
    ///
    /// Uses per-scan `tokio::sync::watch` channels so completion signals can never be lost
    /// between releasing `active_scans` and awaiting completion.
    pub async fn pause_all_active_with_timeout(&self, timeout: Duration) {
        let mut waiters: Vec<watch::Receiver<bool>> = {
            let active = self
                .active_scans
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            active
                .values()
                .map(|entry| {
                    if let Some(session) = entry
                        .session
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .as_ref()
                    {
                        session.pause();
                    }
                    entry.done_rx.clone()
                })
                .collect()
        };

        if waiters.is_empty() {
            return;
        }

        let deadline = tokio::time::Instant::now() + timeout;
        for rx in &mut waiters {
            if *rx.borrow() {
                continue;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(remaining, rx.wait_for(|done| *done)).await;
        }
    }

    fn is_active(&self, ulid: &str) -> bool {
        self.active_scans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(ulid)
    }

    fn live_scan_handle(&self, ulid: &str) -> Option<ads_app::OpenedScan> {
        let active = self
            .active_scans
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        active.get(ulid).and_then(|entry| {
            entry
                .session
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .and_then(ScanSession::live_scan)
        })
    }

    fn register_active_session(&self, ulid: String, session: ScanSession) -> Result<(), HostError> {
        let events_rx = session.subscribe_events();
        let initial_summary = session.tray_summary();
        let session_slot = Arc::new(Mutex::new(Some(session)));
        let latest_tray_summary = Arc::new(Mutex::new(initial_summary));
        let (done_tx, done_rx) = watch::channel(false);

        {
            let mut active = self
                .active_scans
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            active.insert(
                ulid.clone(),
                ActiveScanEntry {
                    session: Arc::clone(&session_slot),
                    latest_tray_summary: Arc::clone(&latest_tray_summary),
                    done_rx,
                },
            );
        }

        // Publish `Running` strictly BEFORE spawning the watcher thread so fast scans
        // can never emit `Completed` ahead of `Running`.
        self.events.publish(SseEventDto::ScanStateChanged {
            scan_ulid: ulid.clone(),
            status: ScanStatusDto::Running,
            error: None,
        });

        let active_scans = Arc::clone(&self.active_scans);
        let opened_cache = Arc::clone(&self.opened_cache);
        let events = self.events.clone();
        let on_terminal = self
            .on_terminal_summary
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let thread_prefix: String = ulid.chars().take(8).collect();
        let ulid_for_thread = ulid.clone();
        let session_slot_for_thread = Arc::clone(&session_slot);

        let spawn_res = std::thread::Builder::new()
            .name(format!("scan-watcher-{thread_prefix}"))
            .spawn(move || {
                run_scan_watcher(
                    ulid_for_thread,
                    || events_rx.recv().ok(),
                    &session_slot_for_thread,
                    &latest_tray_summary,
                    active_scans,
                    opened_cache,
                    done_tx,
                    &events,
                    on_terminal,
                );
            });

        if let Err(err) = spawn_res {
            self.active_scans
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&ulid);
            if let Some(session) = session_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                session.cancel();
                let _ = session.wait();
            }
            self.events.publish(SseEventDto::ScanStateChanged {
                scan_ulid: ulid,
                status: ScanStatusDto::Failed,
                error: Some("Failed to spawn scan watcher thread".to_owned()),
            });
            return Err(HostError::Io(err));
        }

        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn run_scan_watcher(
    ulid: String,
    mut next_event: impl FnMut() -> Option<ScanEvent>,
    session_slot: &Mutex<Option<ScanSession>>,
    latest_tray_summary: &Mutex<ScanTraySummary>,
    active_scans: Arc<Mutex<HashMap<String, ActiveScanEntry>>>,
    opened_cache: Arc<OpenedScanCache>,
    done_tx: watch::Sender<bool>,
    events: &EventHub,
    on_terminal: Option<TerminalSummaryCallback>,
) {
    struct ActiveScanCleanupGuard {
        ulid: String,
        active_scans: Arc<Mutex<HashMap<String, ActiveScanEntry>>>,
        opened_cache: Arc<OpenedScanCache>,
        done_tx: watch::Sender<bool>,
    }

    impl Drop for ActiveScanCleanupGuard {
        fn drop(&mut self) {
            self.opened_cache.evict(&self.ulid);
            self.active_scans
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&self.ulid);
            let _ = self.done_tx.send(true);
        }
    }

    let cleanup = ActiveScanCleanupGuard {
        ulid: ulid.clone(),
        active_scans,
        opened_cache,
        done_tx,
    };

    let started_at = Instant::now();
    let mut terminal_sse: Option<SseEventDto> = None;

    while let Some(event) = next_event() {
        let current_summary = if let Some(session_ref) = session_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            let summary = session_ref.tray_summary();
            *latest_tray_summary
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = summary.clone();
            summary
        } else {
            latest_tray_summary
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        };

        if is_terminal_scan_event(&event) {
            terminal_sse = map_scan_event_to_sse(&ulid, event, started_at, &current_summary);
            break;
        }

        if let Some(sse) = map_scan_event_to_sse(&ulid, event, started_at, &current_summary) {
            events.publish(sse);
        }
    }

    let taken_session = session_slot
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();

    let mut wait_err_msg: Option<String> = None;
    let final_summary = if let Some(session) = taken_session {
        let summary = session.tray_summary();
        *latest_tray_summary
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = summary.clone();
        if let Err(err) = session.wait() {
            wait_err_msg = Some(err.to_safe_error().message);
        }
        Some(summary)
    } else {
        None
    };

    // Remove from `active_scans` and notify `done_tx` BEFORE emitting terminal SSE
    // and invoking `on_terminal`, so clients/hooks see consistent inactive state.
    drop(cleanup);

    let final_sse = terminal_sse.unwrap_or_else(|| SseEventDto::ScanStateChanged {
        scan_ulid: ulid,
        status: ScanStatusDto::Failed,
        error: Some(wait_err_msg.unwrap_or_else(|| "Scan terminated unexpectedly".to_owned())),
    });
    events.publish(final_sse);

    if let (Some(hook), Some(summary)) = (on_terminal, final_summary) {
        hook(summary);
    }
}

fn resolve_profile_selector(
    workspace: &Workspace,
    selector: &str,
) -> Result<Option<String>, HostError> {
    if selector.contains('/') || selector.contains('\\') {
        return Err(HostError::InvalidInput(
            "profile selector must not contain path separators".to_owned(),
        ));
    }
    ads_config::validate_safe_id(selector)
        .map_err(|_| HostError::InvalidInput("invalid profile selector".to_owned()))?;

    let profile_path = workspace
        .paths()
        .profiles_dir()
        .join(format!("{selector}.toml"));
    match std::fs::symlink_metadata(&profile_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(HostError::InvalidInput(
                    "scan profile must be a regular file".to_owned(),
                ));
            }
            let resolved = profile_path
                .to_str()
                .ok_or_else(|| {
                    HostError::InvalidInput("scan profile path is not valid UTF-8".to_owned())
                })?
                .to_owned();
            Ok(Some(resolved))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if selector == "default" && workspace.plan_state().profile.id == "default" {
                Ok(None)
            } else {
                Err(HostError::NotFound("scan profile not found".to_owned()))
            }
        }
        Err(err) => Err(HostError::Io(err)),
    }
}

fn is_terminal_scan_event(event: &ScanEvent) -> bool {
    matches!(
        event,
        ScanEvent::Completed { .. }
            | ScanEvent::Paused { .. }
            | ScanEvent::Cancelled { .. }
            | ScanEvent::Failed { .. }
    )
}

fn map_scan_event_to_sse(
    scan_ulid: &str,
    event: ScanEvent,
    started_at: Instant,
    tray_summary: &ScanTraySummary,
) -> Option<SseEventDto> {
    match event {
        ScanEvent::ProgressTick {
            snapshot,
            bytes_per_sec,
            files_per_sec,
            eta_secs,
        } => {
            let stats = &snapshot.stats;
            let weighted_progress_pct = if snapshot.byte_progress_ratio.is_finite() {
                (snapshot.byte_progress_ratio * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            let elapsed_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
            Some(SseEventDto::ScanProgress {
                scan_ulid: scan_ulid.to_owned(),
                status: ScanStatusDto::Running,
                weighted_progress_pct,
                discovery_finished: stats.discovery_finished,
                discovered_objects: stats.discovered_total.count,
                selected_objects: stats.selected_for_scan.count,
                scanned_objects: stats.completed_scanned.count,
                affected_objects: tray_summary.affected_objects,
                skipped_objects: stats
                    .skipped_pre_scan
                    .count
                    .saturating_add(stats.skipped_during_scan.count),
                errored_objects: tray_summary.errored_objects,
                total_findings: tray_summary.total_findings,
                bytes_scanned: stats.completed_scanned.bytes,
                total_bytes: stats
                    .discovery_finished
                    .then_some(stats.selected_for_scan.bytes),
                elapsed_ms,
                bytes_per_sec,
                files_per_sec,
                eta_secs,
                active_objects: snapshot
                    .active_objects
                    .into_iter()
                    .take(MAX_SSE_ACTIVE_OBJECTS)
                    .map(|obj| ActiveObjectProgressDto {
                        display_label: sanitize_display_label(&obj.uri),
                        bytes_read: obj.scanned_bytes,
                        total_bytes: Some(obj.total_bytes),
                    })
                    .collect(),
            })
        }
        ScanEvent::Completed { .. } => Some(SseEventDto::ScanStateChanged {
            scan_ulid: scan_ulid.to_owned(),
            status: ScanStatusDto::Completed,
            error: None,
        }),
        ScanEvent::Paused { .. } => Some(SseEventDto::ScanStateChanged {
            scan_ulid: scan_ulid.to_owned(),
            status: ScanStatusDto::Paused,
            error: None,
        }),
        ScanEvent::Cancelled { .. } => Some(SseEventDto::ScanStateChanged {
            scan_ulid: scan_ulid.to_owned(),
            status: ScanStatusDto::Cancelled,
            error: None,
        }),
        ScanEvent::Failed { error, .. } => Some(SseEventDto::ScanStateChanged {
            scan_ulid: scan_ulid.to_owned(),
            status: ScanStatusDto::Failed,
            error: Some(ads_app::sanitize_error_or_detail_text(&error)),
        }),
        _ => None,
    }
}

fn ns_to_ms(ns: u64) -> i64 {
    i64::try_from(ns / 1_000_000).unwrap_or(i64::MAX)
}

fn map_scan_list_item(
    entry: ScanIndexEntry,
    overview: Option<&ScanOverview>,
    active: bool,
) -> ScanListItemDto {
    let created_at_ms = ns_to_ms(entry.started_at_ns);
    let updated_at_ms = entry.finished_at_ns.map_or(created_at_ms, ns_to_ms);
    let (objects_scanned, objects_affected, objects_errored, total_findings) =
        if let Some(ov) = overview {
            (
                ov.summary.stats.completed_scanned.count,
                ov.summary.affected_objects,
                ov.summary.errored_objects,
                ov.summary.total_occurrences,
            )
        } else {
            (0, 0, 0, 0)
        };

    ScanListItemDto {
        scan_ulid: entry.scan_ulid,
        display_name: entry.display_name,
        status: ScanStatusDto::from(entry.status),
        created_at_ms,
        updated_at_ms,
        targets: entry.targets,
        objects_scanned,
        objects_affected,
        objects_errored,
        total_findings,
        active,
    }
}

fn map_scan_overview(overview: ScanOverview, active: bool) -> ScanOverviewDto {
    let stats = overview.summary.stats;
    ScanOverviewDto {
        scan_ulid: overview.meta.scan_ulid,
        display_name: overview.meta.display_name,
        status: ScanStatusDto::from(overview.meta.status),
        created_at_ms: ns_to_ms(overview.meta.started_at_ns),
        finished_at_ms: overview.meta.finished_at_ns.map(ns_to_ms),
        targets: overview.targets,
        objects_discovered: stats.discovered_total.count,
        objects_scanned: stats.completed_scanned.count,
        objects_affected: overview.summary.affected_objects,
        objects_skipped: overview.summary.skipped_objects,
        objects_errored: overview.summary.errored_objects,
        total_findings: overview.summary.total_occurrences,
        bytes_scanned: stats.completed_scanned.bytes,
        active,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ads_app::{
        ScanEvent, ScanLifecycleState, ScanProgressSnapshot, ScanTraySummary, Workspace,
        WorkspaceOpenOptions,
    };
    use ads_config::WorkspaceMode;
    use http::StatusCode;
    use tempfile::tempdir;

    use super::{
        MAX_SSE_ACTIVE_OBJECTS, ScanManager, map_scan_event_to_sse, resolve_profile_selector,
    };
    use crate::HostError;
    use crate::dto::{ScanStatusDto, SseEventDto, StartScanRequestDto};
    use crate::state::event_hub::EventHub;

    fn open_test_workspace() -> (tempfile::TempDir, Arc<Workspace>) {
        let dir = tempdir().expect("temp workspace");
        let ws = Workspace::open(WorkspaceOpenOptions::with_mode(WorkspaceMode::Portable {
            root: dir.path().to_path_buf(),
        }))
        .expect("open workspace");
        (dir, Arc::new(ws))
    }

    async fn wait_for_terminal_status(
        rx: &mut tokio::sync::broadcast::Receiver<SseEventDto>,
        expected_ulid: &str,
    ) -> ScanStatusDto {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                match rx.recv().await {
                    Ok(SseEventDto::ScanStateChanged {
                        scan_ulid, status, ..
                    }) if scan_ulid == expected_ulid
                        && matches!(
                            status,
                            ScanStatusDto::Completed
                                | ScanStatusDto::Paused
                                | ScanStatusDto::Cancelled
                                | ScanStatusDto::Failed
                        ) =>
                    {
                        return status;
                    }
                    Ok(_) => {}
                    Err(err) => panic!("SSE channel error while waiting for scan: {err}"),
                }
            }
        })
        .await
        .expect("timed out waiting for scan to reach terminal state")
    }

    #[test]
    fn resolve_profile_selector_handles_default_custom_symlinks_and_invalid_ids() {
        let (_dir, workspace) = open_test_workspace();

        for bad in ["a/b", "../etc", "..", r"a\b", "", ".", "secret\0token"] {
            let err = resolve_profile_selector(&workspace, bad)
                .expect_err("expected invalid profile selector");
            assert!(
                matches!(err, HostError::InvalidInput(_)),
                "unexpected error for {bad:?}: {err:?}"
            );
            assert_eq!(err.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(
                !err.to_string().contains("secret"),
                "raw profile selector must not leak into error message: {err}"
            );
        }

        let static_err = resolve_profile_selector(&workspace, "..")
            .expect_err("expected invalid profile selector");
        assert_eq!(
            static_err.to_api_error().message,
            "invalid profile selector"
        );

        // Built-in "default" profile without profiles/default.toml resolves to None
        // so ads-app uses the workspace's active default plan_state without CWD fallback.
        assert_eq!(
            resolve_profile_selector(&workspace, "default").expect("default selector"),
            None
        );

        // Unknown profile ID (even if valid safe ID) is rejected as NotFound to prevent CWD fallback.
        let missing = resolve_profile_selector(&workspace, "nonexistent_profile")
            .expect_err("missing profile must fail");
        assert!(matches!(missing, HostError::NotFound(_)));

        // Existing custom profile resolves to an explicit path strictly inside profiles_dir().
        let profiles_dir = workspace.paths().profiles_dir();
        fs::create_dir_all(&profiles_dir).expect("create profiles dir");
        let strict_path = profiles_dir.join("strict.toml");
        fs::write(&strict_path, "id = \"strict\"\n").expect("write strict profile");

        let resolved = resolve_profile_selector(&workspace, "strict")
            .expect("resolve strict profile")
            .expect("expected explicit path for custom profile");
        assert_eq!(Path::new(&resolved), strict_path.as_path());
        assert_eq!(Path::new(&resolved).parent(), Some(profiles_dir.as_path()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = workspace.paths().data_dir().join("outside_profile.toml");
            fs::write(&outside, "id = \"linked\"\n").expect("write outside profile");
            let link_path = profiles_dir.join("linked.toml");
            symlink(&outside, &link_path).expect("create profile symlink");

            let sym_err = resolve_profile_selector(&workspace, "linked")
                .expect_err("symlink profile must be rejected");
            assert!(matches!(sym_err, HostError::InvalidInput(_)));
        }
    }

    #[tokio::test]
    async fn start_local_scan_succeeds_with_default_and_custom_profile_selectors() {
        let (_dir, workspace) = open_test_workspace();
        let target_dir = tempdir().expect("temp scan target");
        fs::write(target_dir.path().join("sample.txt"), b"hello world").expect("write sample");

        let events = EventHub::new();
        let mut rx = events.subscribe();
        let manager = ScanManager::new(events);

        // 1. Fresh workspace without profiles/default.toml with profile_selector = Some("default").
        let default_resp = manager
            .start_local_scan(
                Arc::clone(&workspace),
                StartScanRequestDto {
                    targets: vec![target_dir.path().to_string_lossy().into_owned()],
                    display_name: Some("default-profile-test".to_owned()),
                    profile_selector: Some("default".to_owned()),
                    fast_scan: true,
                },
            )
            .await
            .expect("start_local_scan with Some(\"default\") must succeed");
        assert_eq!(default_resp.status, ScanStatusDto::Running);
        let default_final = wait_for_terminal_status(&mut rx, &default_resp.scan_ulid).await;
        assert_eq!(default_final, ScanStatusDto::Completed);

        // 2. Existing custom profile profiles/strict.toml.
        let mut strict_profile = workspace.plan_state().profile.clone();
        strict_profile.id = "strict".to_owned();
        workspace
            .store()
            .save_profile(&strict_profile)
            .expect("save strict profile");

        let strict_resp = manager
            .start_local_scan(
                Arc::clone(&workspace),
                StartScanRequestDto {
                    targets: vec![target_dir.path().to_string_lossy().into_owned()],
                    display_name: Some("strict-profile-test".to_owned()),
                    profile_selector: Some("strict".to_owned()),
                    fast_scan: true,
                },
            )
            .await
            .expect("start_local_scan with Some(\"strict\") must succeed");
        assert_eq!(strict_resp.status, ScanStatusDto::Running);
        let strict_final = wait_for_terminal_status(&mut rx, &strict_resp.scan_ulid).await;
        assert_eq!(strict_final, ScanStatusDto::Completed);
    }

    #[tokio::test]
    async fn start_local_scan_rejects_unc_and_relative_target_paths() {
        let (_dir, workspace) = open_test_workspace();
        let manager = ScanManager::new(EventHub::new());

        for bad_target in [
            r"\\server\share",
            "relative/path",
            "./local",
            "//host/share",
        ] {
            let err = manager
                .start_local_scan(
                    Arc::clone(&workspace),
                    StartScanRequestDto {
                        targets: vec![bad_target.to_owned()],
                        display_name: None,
                        profile_selector: None,
                        fast_scan: true,
                    },
                )
                .await
                .expect_err("invalid target must be rejected");
            assert!(
                matches!(err, HostError::InvalidInput(_)),
                "expected InvalidInput for {bad_target:?}, got {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn delete_scan_returns_not_found_for_nonexistent_ulid() {
        let (_dir, workspace) = open_test_workspace();
        let manager = ScanManager::new(EventHub::new());

        let err = manager
            .delete_scan(
                Arc::clone(&workspace),
                "01NONEXISTENT0000000000000".to_owned(),
            )
            .await
            .expect_err("deleting nonexistent scan must return NotFound");
        assert!(matches!(err, HostError::NotFound(_)));
        assert_eq!(err.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(manager.opened_cache().lock_count(), 0);
    }

    #[test]
    fn map_scan_event_to_sse_caps_active_objects_to_max_limit() {
        let mut snapshot = ScanProgressSnapshot::default();
        let raw_items: Vec<serde_json::Value> = (0..(MAX_SSE_ACTIVE_OBJECTS + 5))
            .map(|idx| {
                serde_json::json!({
                    "object_id": u64::try_from(idx).expect("fits u64"),
                    "uri": format!("/var/data/file_{idx}.txt"),
                    "scanned_bytes": 100u64,
                    "total_bytes": 200u64,
                    "preliminary_hits": 0u64,
                })
            })
            .collect();
        snapshot.active_objects =
            serde_json::from_value(serde_json::Value::Array(raw_items)).expect("active objects");

        let summary = ScanTraySummary::from_snapshot(
            Some("01TEST00000000000000000000".to_owned()),
            ScanLifecycleState::Running,
            &snapshot,
            0,
            0,
            0,
        );

        let sse = map_scan_event_to_sse(
            "01TEST00000000000000000000",
            ScanEvent::ProgressTick {
                snapshot,
                bytes_per_sec: 1024.0,
                files_per_sec: 1.0,
                eta_secs: Some(2.0),
            },
            Instant::now(),
            &summary,
        )
        .expect("progress SSE event");

        match sse {
            SseEventDto::ScanProgress { active_objects, .. } => {
                assert_eq!(active_objects.len(), MAX_SSE_ACTIVE_OBJECTS);
                assert_eq!(active_objects[0].display_label, "file_0.txt");
            }
            other => panic!("expected ScanProgress, got {other:?}"),
        }
    }
}
