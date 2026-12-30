//! Pure-Rust system tray integration (`ksni` on Linux, `tray-icon` on Windows/macOS).
//!
//! Never depends on `libappindicator`, GTK, or `libdbus-sys`.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ads_app::{ScanLifecycleState, ScanTraySummary};

use crate::dto::LocaleDto;
use crate::notifications::{format_notification, send_os_notification};
use crate::state::HostState;

/// Maximum time to wait for `org.kde.StatusNotifierWatcher` registration on Linux.
pub const TRAY_WATCHER_TIMEOUT: Duration = Duration::from_secs(2);

/// Application identifier advertised to the desktop status notifier watcher.
#[cfg(target_os = "linux")]
const TRAY_APP_ID: &str = "org.angryscan.desktop";

/// Application title shown in the system tray.
#[cfg(target_os = "linux")]
const TRAY_APP_TITLE: &str = "Angry Data Scanner";

#[cfg(any(target_os = "windows", target_os = "macos"))]
static NEXT_TRAY_SLOT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[cfg(any(target_os = "windows", target_os = "macos"))]
thread_local! {
    /// Native `tray-icon` handles are `!Send` (`Rc<RefCell<...>>`) and MUST stay pinned
    /// to the native UI main thread while `TrayController` remains `Send + Sync`.
    static MAIN_THREAD_TRAYS: std::cell::RefCell<std::collections::HashMap<u64, tray_icon::TrayIcon>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn remove_main_thread_tray(slot_id: u64) {
    MAIN_THREAD_TRAYS.with(|cell| {
        let mut trays = cell.borrow_mut();
        trays.remove(&slot_id);
        if trays.is_empty() {
            tray_icon::menu::MenuEvent::set_event_handler(None::<fn(tray_icon::menu::MenuEvent)>);
        }
    });
}

/// Dispatcher callback used on Windows/macOS to marshal `tray-icon` mutations and drops
/// onto the native UI main thread driven by a Win32 / `CFRunLoop` event loop.
pub type MainThreadDispatcher = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// Formats a privacy-safe system tray tooltip strictly from aggregated [`ScanTraySummary`] counters.
///
/// Never includes filesystem paths, filenames, URIs, `value_hmac`, or raw PII.
#[must_use]
pub fn format_tray_tooltip(summary: Option<&ScanTraySummary>, locale: LocaleDto) -> String {
    let Some(summary) = summary else {
        return match locale {
            LocaleDto::Ru => "Angry Data Scanner — Ожидание".to_owned(),
            LocaleDto::En => "Angry Data Scanner — Idle".to_owned(),
        };
    };

    let scanned = summary.scanned_objects;
    let affected = summary.affected_objects;
    let findings = summary.total_findings;
    let errors = summary.errored_objects;
    let pct = if summary.weighted_progress_pct.is_finite() {
        summary.weighted_progress_pct.clamp(0.0, 100.0)
    } else {
        0.0
    };

    match (&summary.state, locale) {
        (ScanLifecycleState::Running | ScanLifecycleState::Resumed { .. }, LocaleDto::Ru) => {
            format!(
                "Angry Data Scanner — Сканирование {pct:.0}% (объектов: {scanned}, находок: {findings})"
            )
        }
        (ScanLifecycleState::Running | ScanLifecycleState::Resumed { .. }, LocaleDto::En) => {
            format!(
                "Angry Data Scanner — Scanning {pct:.0}% (objects: {scanned}, findings: {findings})"
            )
        }
        (ScanLifecycleState::Completed, LocaleDto::Ru) => {
            format!(
                "Angry Data Scanner — Завершено (объектов: {scanned}, с находками: {affected}, находок: {findings})"
            )
        }
        (ScanLifecycleState::Completed, LocaleDto::En) => {
            format!(
                "Angry Data Scanner — Completed (objects: {scanned}, affected: {affected}, findings: {findings})"
            )
        }
        (ScanLifecycleState::Paused { .. }, LocaleDto::Ru) => {
            format!("Angry Data Scanner — Пауза (объектов: {scanned}, находок: {findings})")
        }
        (ScanLifecycleState::Paused { .. }, LocaleDto::En) => {
            format!("Angry Data Scanner — Paused (objects: {scanned}, findings: {findings})")
        }
        (ScanLifecycleState::Cancelled, LocaleDto::Ru) => {
            format!("Angry Data Scanner — Отменено (объектов: {scanned}, находок: {findings})")
        }
        (ScanLifecycleState::Cancelled, LocaleDto::En) => {
            format!("Angry Data Scanner — Cancelled (objects: {scanned}, findings: {findings})")
        }
        (ScanLifecycleState::Failed, LocaleDto::Ru) => {
            format!("Angry Data Scanner — Ошибка (объектов: {scanned}, ошибок: {errors})")
        }
        (ScanLifecycleState::Failed, LocaleDto::En) => {
            format!("Angry Data Scanner — Failed (objects: {scanned}, errors: {errors})")
        }
        (ScanLifecycleState::Interrupted { .. }, LocaleDto::Ru) => {
            format!("Angry Data Scanner — Прервано (объектов: {scanned}, находок: {findings})")
        }
        (ScanLifecycleState::Interrupted { .. }, LocaleDto::En) => {
            format!("Angry Data Scanner — Interrupted (objects: {scanned}, findings: {findings})")
        }
    }
}

/// Returns `true` only when both the user preference `close_to_tray` is enabled AND
/// a native system tray icon is currently available.
#[must_use]
pub const fn should_close_to_tray(prefs_close_to_tray: bool, tray_available: bool) -> bool {
    prefs_close_to_tray && tray_available
}

/// Wires [`HostState::scans`] terminal summary callbacks to update the tray tooltip
/// and emit privacy-safe OS notifications when enabled in preferences.
///
/// Captures a cloned [`crate::prefs::DesktopPrefsStore`] and a `Weak<TrayController>`
/// (never a strong `Arc<HostState>` or `Arc<TrayController>`) so no reference cycle is formed.
pub fn wire_terminal_summary_notifications(state: &Arc<HostState>, tray: &Arc<TrayController>) {
    let tray_weak = Arc::downgrade(tray);
    let prefs_store = state.prefs.clone();
    state
        .scans()
        .set_terminal_summary_hook(Arc::new(move |summary| {
            let prefs = prefs_store.load_or_default().unwrap_or_default();
            if let Some(tray) = tray_weak.upgrade() {
                tray.update_summary(Some(&summary), prefs.locale);
            }
            if prefs.notifications_enabled {
                if let Some(payload) = format_notification(&summary, prefs.locale) {
                    send_os_notification(&payload);
                }
            }
        }));
}

/// Callbacks triggered by system tray menu actions.
pub struct TrayCallbacks {
    /// Invoked when the user selects "Open UI" / "Открыть UI".
    pub on_open_ui: Arc<dyn Fn() + Send + Sync>,
    /// Invoked when the user selects "Quit" / "Выход".
    pub on_quit: Arc<dyn Fn() + Send + Sync>,
}

impl fmt::Debug for TrayCallbacks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrayCallbacks").finish_non_exhaustive()
    }
}

fn open_ui_label(locale: LocaleDto) -> &'static str {
    match locale {
        LocaleDto::Ru => "Открыть UI",
        LocaleDto::En => "Open UI",
    }
}

fn quit_label(locale: LocaleDto) -> &'static str {
    match locale {
        LocaleDto::Ru => "Выход",
        LocaleDto::En => "Quit",
    }
}

/// Minimal embedded 16x16 RGBA icon (solid crimson badge with white inner dot).
fn embedded_icon_rgba_16x16() -> Vec<u8> {
    let mut data = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u8 {
        for x in 0..16u8 {
            let border = x == 0 || y == 0 || x == 15 || y == 15;
            let center = (5..=10).contains(&x) && (5..=10).contains(&y);
            if border {
                data.extend_from_slice(&[0x18, 0x18, 0x1b, 0xff]);
            } else if center {
                data.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]);
            } else {
                data.extend_from_slice(&[0xdc, 0x26, 0x26, 0xff]);
            }
        }
    }
    data
}

#[cfg(target_os = "linux")]
fn embedded_icon_argb_16x16() -> Vec<u8> {
    let rgba = embedded_icon_rgba_16x16();
    let mut argb = Vec::with_capacity(rgba.len());
    for pixel in rgba.chunks_exact(4) {
        argb.extend_from_slice(&[pixel[3], pixel[0], pixel[1], pixel[2]]);
    }
    argb
}

#[cfg(target_os = "linux")]
struct AdsKsniTray {
    tooltip: String,
    locale: LocaleDto,
    callbacks: TrayCallbacks,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for AdsKsniTray {
    fn id(&self) -> String {
        TRAY_APP_ID.to_owned()
    }

    fn title(&self) -> String {
        TRAY_APP_TITLE.to_owned()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
            title: TRAY_APP_TITLE.to_owned(),
            description: self.tooltip.clone(),
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon {
            width: 16,
            height: 16,
            data: embedded_icon_argb_16x16(),
        }]
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;

        vec![
            StandardItem {
                label: open_ui_label(self.locale).to_owned(),
                activate: Box::new(|this: &mut Self| {
                    (this.callbacks.on_open_ui)();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: quit_label(self.locale).to_owned(),
                activate: Box::new(|this: &mut Self| {
                    (this.callbacks.on_quit)();
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(target_os = "linux")]
enum KsniCommand {
    Update { tooltip: String, locale: LocaleDto },
    Shutdown(Option<tokio::sync::oneshot::Sender<()>>),
}

/// Manages the lifecycle and tooltip of the optional native system tray icon.
pub struct TrayController {
    tray_available: Arc<AtomicBool>,
    tooltip: Arc<Mutex<String>>,
    #[cfg(target_os = "linux")]
    cmd_tx: Arc<Mutex<Option<tokio::sync::mpsc::UnboundedSender<KsniCommand>>>>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    tray_slot_id: std::sync::atomic::AtomicU64,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    main_thread_dispatcher: Option<MainThreadDispatcher>,
}

impl fmt::Debug for TrayController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrayController")
            .field(
                "tray_available",
                &self.tray_available.load(Ordering::SeqCst),
            )
            .finish_non_exhaustive()
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl TrayController {
    /// Creates an inactive controller (`tray_available = false`).
    #[must_use]
    pub fn disabled(locale: LocaleDto) -> Self {
        Self::disabled_with_flag(locale, Arc::new(AtomicBool::new(false)))
    }

    /// Creates an inactive controller bound to a caller-supplied availability flag (`false`).
    #[must_use]
    pub fn disabled_with_flag(locale: LocaleDto, tray_available: Arc<AtomicBool>) -> Self {
        tray_available.store(false, Ordering::SeqCst);
        Self {
            tray_available,
            tooltip: Arc::new(Mutex::new(format_tray_tooltip(None, locale))),
            #[cfg(target_os = "linux")]
            cmd_tx: Arc::new(Mutex::new(None)),
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            tray_slot_id: std::sync::atomic::AtomicU64::new(0),
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            main_thread_dispatcher: None,
        }
    }

    /// Initializes the system tray asynchronously on Linux (bounded by [`TRAY_WATCHER_TIMEOUT`]).
    ///
    /// Never fails the host: if no watcher or tray service is available, `tray_available` is `false`.
    #[cfg(target_os = "linux")]
    pub async fn start(locale: LocaleDto, callbacks: TrayCallbacks) -> Self {
        Self::start_with_availability_flag(locale, callbacks, Arc::new(AtomicBool::new(false)))
            .await
    }

    /// Initializes the system tray asynchronously on Linux using a caller-supplied availability flag
    /// (for direct synchronization with [`crate::state::HostState`]).
    #[cfg(target_os = "linux")]
    pub async fn start_with_availability_flag(
        locale: LocaleDto,
        callbacks: TrayCallbacks,
        tray_available: Arc<AtomicBool>,
    ) -> Self {
        use ksni::TrayMethods as _;

        let initial_tooltip = format_tray_tooltip(None, locale);
        let tray = AdsKsniTray {
            tooltip: initial_tooltip.clone(),
            locale,
            callbacks,
        };

        let spawned = tokio::time::timeout(TRAY_WATCHER_TIMEOUT, tray.spawn()).await;
        if let Ok(Ok(handle)) = spawned {
            tray_available.store(true, Ordering::SeqCst);
            let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<KsniCommand>();
            let flag = Arc::clone(&tray_available);

            tokio::spawn(async move {
                while let Some(cmd) = cmd_rx.recv().await {
                    match cmd {
                        KsniCommand::Update { tooltip, locale } => {
                            let updated = handle
                                .update(move |tray| {
                                    tray.tooltip = tooltip;
                                    tray.locale = locale;
                                })
                                .await;
                            if updated.is_none() {
                                flag.store(false, Ordering::SeqCst);
                            }
                        }
                        KsniCommand::Shutdown(ack) => {
                            handle.shutdown().await;
                            flag.store(false, Ordering::SeqCst);
                            if let Some(tx) = ack {
                                let _ = tx.send(());
                            }
                            break;
                        }
                    }
                }
            });

            Self {
                tray_available,
                tooltip: Arc::new(Mutex::new(initial_tooltip)),
                cmd_tx: Arc::new(Mutex::new(Some(cmd_tx))),
            }
        } else {
            Self::disabled_with_flag(locale, tray_available)
        }
    }

    /// Initializes the native system tray on Windows/macOS.
    ///
    /// MUST be called on the native UI main thread while a Win32 / `CFRunLoop` event loop is
    /// running. All subsequent tooltip updates and handle drops are marshalled onto the main
    /// thread via `main_thread_dispatcher`.
    ///
    /// Never fails the host: if initialization fails, `tray_available` is `false`.
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub fn start_sync_with_dispatcher(
        locale: LocaleDto,
        callbacks: TrayCallbacks,
        tray_available: Arc<AtomicBool>,
        main_thread_dispatcher: MainThreadDispatcher,
    ) -> Self {
        use tray_icon::menu::{Menu, MenuEvent, MenuItem};
        use tray_icon::{Icon, TrayIconBuilder};

        let initial_tooltip = format_tray_tooltip(None, locale);
        let Ok(icon) = Icon::from_rgba(embedded_icon_rgba_16x16(), 16, 16) else {
            return Self::disabled_with_flag(locale, tray_available);
        };

        let menu = Menu::new();
        let open_item = MenuItem::new(open_ui_label(locale), true, None);
        let quit_item = MenuItem::new(quit_label(locale), true, None);
        if menu.append(&open_item).is_err() || menu.append(&quit_item).is_err() {
            return Self::disabled_with_flag(locale, tray_available);
        }

        let open_id = open_item.id().clone();
        let quit_id = quit_item.id().clone();

        let built = TrayIconBuilder::new()
            .with_tooltip(&initial_tooltip)
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .build();

        if let Ok(tray_icon) = built {
            let slot_id = NEXT_TRAY_SLOT_ID.fetch_add(1, Ordering::Relaxed);
            MAIN_THREAD_TRAYS.with(|cell| {
                cell.borrow_mut().insert(slot_id, tray_icon);
            });
            let on_open = callbacks.on_open_ui;
            let on_quit = callbacks.on_quit;
            MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
                if event.id == open_id {
                    on_open();
                } else if event.id == quit_id {
                    on_quit();
                }
            }));
            tray_available.store(true, Ordering::SeqCst);
            Self {
                tray_available,
                tooltip: Arc::new(Mutex::new(initial_tooltip)),
                tray_slot_id: std::sync::atomic::AtomicU64::new(slot_id),
                main_thread_dispatcher: Some(main_thread_dispatcher),
            }
        } else {
            Self::disabled_with_flag(locale, tray_available)
        }
    }

    /// On Windows/macOS, registering `tray-icon` requires a native Win32 / `CFRunLoop`
    /// main-thread event loop and [`Self::start_sync_with_dispatcher`]. Without one (e.g.,
    /// standalone headless `angryscan-web`), returns a disabled controller (`tray_available = false`).
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub fn start(
        locale: LocaleDto,
        _callbacks: TrayCallbacks,
    ) -> impl std::future::Future<Output = Self> {
        std::future::ready(Self::disabled(locale))
    }

    /// See [`Self::start`]: returns a disabled controller (`tray_available = false`) when no
    /// native main-thread event loop dispatcher is provided.
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub fn start_with_availability_flag(
        locale: LocaleDto,
        _callbacks: TrayCallbacks,
        tray_available: Arc<AtomicBool>,
    ) -> impl std::future::Future<Output = Self> {
        std::future::ready(Self::disabled_with_flag(locale, tray_available))
    }

    /// Fallback for unsupported targets.
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    pub fn start(
        locale: LocaleDto,
        _callbacks: TrayCallbacks,
    ) -> impl std::future::Future<Output = Self> {
        std::future::ready(Self::disabled(locale))
    }

    /// Fallback for unsupported targets with a shared availability flag.
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    pub fn start_with_availability_flag(
        locale: LocaleDto,
        _callbacks: TrayCallbacks,
        tray_available: Arc<AtomicBool>,
    ) -> impl std::future::Future<Output = Self> {
        std::future::ready(Self::disabled_with_flag(locale, tray_available))
    }

    /// Returns whether the native system tray icon is currently active.
    #[must_use]
    pub fn tray_available(&self) -> bool {
        self.tray_available.load(Ordering::SeqCst)
    }

    /// Returns the shared atomic flag tracking tray availability.
    #[must_use]
    pub fn tray_available_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.tray_available)
    }

    /// Returns the latest formatted tooltip text.
    #[must_use]
    pub fn current_tooltip(&self) -> String {
        self.tooltip
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Updates the system tray tooltip strictly from aggregated [`ScanTraySummary`] counters.
    pub fn update_summary(&self, summary: Option<&ScanTraySummary>, locale: LocaleDto) {
        let next_tooltip = format_tray_tooltip(summary, locale);
        // Hold `self.tooltip` lock across enqueue/dispatch so tooltip state and delivery order match.
        let mut tooltip_guard = self.tooltip.lock().unwrap_or_else(PoisonError::into_inner);
        tooltip_guard.clone_from(&next_tooltip);

        #[cfg(target_os = "linux")]
        {
            let guard = self.cmd_tx.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(tx) = guard.as_ref() {
                if tx
                    .send(KsniCommand::Update {
                        tooltip: next_tooltip,
                        locale,
                    })
                    .is_err()
                {
                    self.tray_available.store(false, Ordering::SeqCst);
                }
            }
        }

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let slot_id = self.tray_slot_id.load(Ordering::SeqCst);
            if let (Some(slot_id), Some(dispatcher)) = (
                std::num::NonZeroU64::new(slot_id),
                self.main_thread_dispatcher.as_ref(),
            ) {
                let slot_id = slot_id.get();
                let flag = Arc::clone(&self.tray_available);
                dispatcher(Box::new(move || {
                    MAIN_THREAD_TRAYS.with(|cell| {
                        let failed = cell
                            .borrow()
                            .get(&slot_id)
                            .is_some_and(|icon| icon.set_tooltip(Some(&next_tooltip)).is_err());
                        if failed {
                            flag.store(false, Ordering::SeqCst);
                        }
                    });
                }));
            }
        }

        drop(tooltip_guard);
    }

    /// Closes the system tray handle asynchronously and waits for completion.
    pub async fn shutdown_async(&self) {
        self.tray_available.store(false, Ordering::SeqCst);

        #[cfg(target_os = "linux")]
        {
            let taken = self
                .cmd_tx
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(tx) = taken {
                let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
                if tx.send(KsniCommand::Shutdown(Some(ack_tx))).is_ok() {
                    let _ = tokio::time::timeout(TRAY_WATCHER_TIMEOUT, ack_rx).await;
                }
            }
        }

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let slot_id = self.tray_slot_id.swap(0, Ordering::SeqCst);
            if let (Some(slot_id), Some(dispatcher)) = (
                std::num::NonZeroU64::new(slot_id),
                self.main_thread_dispatcher.as_ref(),
            ) {
                let slot_id = slot_id.get();
                let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
                dispatcher(Box::new(move || {
                    remove_main_thread_tray(slot_id);
                    let _ = ack_tx.send(());
                }));
                let _ = tokio::time::timeout(TRAY_WATCHER_TIMEOUT, ack_rx).await;
            }
        }
    }

    /// Closes the system tray handle and marks the tray as unavailable.
    pub fn shutdown(&self) {
        self.tray_available.store(false, Ordering::SeqCst);

        #[cfg(target_os = "linux")]
        {
            let taken = self
                .cmd_tx
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(tx) = taken {
                let _ = tx.send(KsniCommand::Shutdown(None));
            }
        }

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let slot_id = self.tray_slot_id.swap(0, Ordering::SeqCst);
            if let (Some(slot_id), Some(dispatcher)) = (
                std::num::NonZeroU64::new(slot_id),
                self.main_thread_dispatcher.as_ref(),
            ) {
                let slot_id = slot_id.get();
                dispatcher(Box::new(move || {
                    remove_main_thread_tray(slot_id);
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ads_app::{ScanLifecycleState, ScanProgressSnapshot, ScanTraySummary};

    use super::{TRAY_WATCHER_TIMEOUT, TrayController, format_tray_tooltip, should_close_to_tray};
    use crate::dto::LocaleDto;

    #[test]
    fn tray_controller_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TrayController>();
    }

    #[test]
    fn should_close_to_tray_suppresses_when_tray_unavailable() {
        assert!(!should_close_to_tray(true, false));
        assert!(!should_close_to_tray(false, true));
        assert!(!should_close_to_tray(false, false));
        assert!(should_close_to_tray(true, true));
    }

    #[test]
    fn tray_watcher_timeout_is_bounded_at_two_seconds() {
        assert_eq!(TRAY_WATCHER_TIMEOUT.as_secs(), 2);
    }

    #[test]
    fn format_tray_tooltip_is_localized_and_never_leaks_paths_or_pii() {
        assert_eq!(
            format_tray_tooltip(None, LocaleDto::Ru),
            "Angry Data Scanner — Ожидание"
        );
        assert_eq!(
            format_tray_tooltip(None, LocaleDto::En),
            "Angry Data Scanner — Idle"
        );

        let mut snapshot = ScanProgressSnapshot::default();
        snapshot.stats.completed_scanned.count = 15;
        snapshot.byte_progress_ratio = 0.65;
        snapshot.active_objects = serde_json::from_value(serde_json::json!([
            {
                "object_id": 1u64,
                "uri": "/Users/bob/private/salary_2026_secret.csv",
                "scanned_bytes": 65u64,
                "total_bytes": 100u64,
                "preliminary_hits": 2u64
            }
        ]))
        .expect("active objects");

        let running = ScanTraySummary::from_snapshot(
            Some("01RUNNING00000000000000000".to_owned()),
            ScanLifecycleState::Running,
            &snapshot,
            3,
            7,
            0,
        );
        let ru_running = format_tray_tooltip(Some(&running), LocaleDto::Ru);
        let en_running = format_tray_tooltip(Some(&running), LocaleDto::En);
        assert!(ru_running.contains("65%"));
        assert!(ru_running.contains("15"));
        assert!(ru_running.contains('7'));
        assert!(en_running.contains("65%"));
        assert!(!ru_running.contains("salary_2026_secret"));
        assert!(!en_running.contains("/Users/bob"));

        let completed = ScanTraySummary::from_snapshot(
            Some("01DONE00000000000000000000".to_owned()),
            ScanLifecycleState::Completed,
            &snapshot,
            3,
            7,
            1,
        );
        let ru_done = format_tray_tooltip(Some(&completed), LocaleDto::Ru);
        let en_done = format_tray_tooltip(Some(&completed), LocaleDto::En);
        assert!(ru_done.contains("Завершено"));
        assert!(en_done.contains("Completed"));
        assert!(!ru_done.contains("/Users/bob"));
        assert!(!en_done.contains("salary_2026_secret"));
    }

    #[test]
    fn disabled_tray_controller_updates_tooltip_without_panicking() {
        let controller = TrayController::disabled(LocaleDto::Ru);
        assert!(!controller.tray_available());
        assert_eq!(
            controller.current_tooltip(),
            "Angry Data Scanner — Ожидание"
        );
        controller.update_summary(None, LocaleDto::En);
        assert_eq!(controller.current_tooltip(), "Angry Data Scanner — Idle");
        controller.shutdown();
        assert!(!controller.tray_available());
    }

    #[tokio::test]
    async fn disabled_tray_controller_shutdown_async_completes_cleanly() {
        let controller = TrayController::disabled(LocaleDto::En);
        controller.shutdown_async().await;
        assert!(!controller.tray_available());
    }

    #[test]
    fn wire_terminal_summary_notifications_breaks_strong_arc_cycle() {
        use std::sync::Arc;

        use ads_config::WorkspaceMode;
        use tempfile::tempdir;

        use super::wire_terminal_summary_notifications;
        use crate::dto::TransportModeDto;
        use crate::instance::generate_hex_token_256;
        use crate::state::HostState;

        let dir = tempdir().expect("temp workspace");
        let state = Arc::new(
            HostState::open(
                WorkspaceMode::Portable {
                    root: dir.path().to_path_buf(),
                },
                TransportModeDto::Web,
                false,
                generate_hex_token_256().expect("focus token"),
            )
            .expect("open workspace"),
        );
        let tray = Arc::new(TrayController::disabled(LocaleDto::En));

        wire_terminal_summary_notifications(&state, &tray);

        let state_weak = Arc::downgrade(&state);
        let tray_weak = Arc::downgrade(&tray);

        drop(tray);
        assert!(
            tray_weak.upgrade().is_none(),
            "hook must not hold a strong Arc<TrayController>"
        );

        drop(state);
        assert!(
            state_weak.upgrade().is_none(),
            "hook must not create a strong Arc<HostState> cycle"
        );
    }
}
