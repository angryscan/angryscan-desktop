//! Explicit M4a Wire DTOs and TypeScript (`ts-rs`) declaration renderer.
//!
//! Raw domain/storage types from `ads-store` or `ads-sink` are never serialized
//! directly across the HTTP/SSE boundary. Every timestamp is represented as
//! `*_at_ms: i64` (`number` in TS), every `u64`/`i64` field is explicitly mapped
//! to TS `number` (zero `bigint`), and `raw_value` is structurally absent.

use std::collections::BTreeMap;
use std::fmt;

use ads_app::{
    KeyProviderConfig, KeyProviderWarning, KeySource, PackDiscoveryOrigin, SafeAppError,
    ScanLifecycleState,
};
use ads_config::WorkspaceMode;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use zeroize::Zeroizing;

// ---------------------------------------------------------------------------
// 1. Errors
// ---------------------------------------------------------------------------

/// Wire error envelope returned by all HTTP API error responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ApiErrorDto {
    /// Stable machine-readable error code.
    pub code: String,
    /// Human-readable safe message (no raw PII, secrets, or unredacted paths).
    pub message: String,
    /// Whether the client may retry the same operation.
    pub retryable: bool,
    /// Optional structured error details (e.g., `key_id_hex`).
    pub details: BTreeMap<String, String>,
}

impl ApiErrorDto {
    /// Converts a safe application-layer error into a Wire [`ApiErrorDto`].
    #[must_use]
    pub fn from_safe_error(err: SafeAppError) -> Self {
        let code = serde_json::to_value(err.code)
            .ok()
            .and_then(|val| val.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| format!("{:?}", err.code));
        Self {
            code,
            message: err.message,
            retryable: err.retryable,
            details: err.details,
        }
    }

    /// Creates a structured `pack_untrusted_key` error carrying `key_id_hex` in `details`.
    #[must_use]
    pub fn pack_untrusted_key(key_id_hex: impl Into<String>, message: impl Into<String>) -> Self {
        let mut details = BTreeMap::new();
        details.insert("key_id_hex".to_owned(), key_id_hex.into());
        Self {
            code: "pack_untrusted_key".to_owned(),
            message: message.into(),
            retryable: false,
            details,
        }
    }

    /// Creates a `401 Unauthorized` error DTO.
    #[must_use]
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::simple("unauthorized", message, false)
    }

    /// Creates a `403 Forbidden` error DTO.
    #[must_use]
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::simple("forbidden", message, false)
    }

    /// Creates a `429 Too Many Requests` error DTO.
    #[must_use]
    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::simple("rate_limited", message, true)
    }

    /// Creates a `409 Conflict` error DTO.
    #[must_use]
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::simple("conflict", message, false)
    }

    /// Creates a `423 Locked` error DTO.
    #[must_use]
    pub fn locked(message: impl Into<String>) -> Self {
        Self::simple("locked", message, false)
    }

    /// Creates a `422 Unprocessable Entity` validation error DTO.
    #[must_use]
    pub fn validation(message: impl Into<String>) -> Self {
        Self::simple("validation_error", message, false)
    }

    /// Creates a `404 Not Found` error DTO.
    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::simple("not_found", message, false)
    }

    /// Creates a `500 Internal Server Error` DTO.
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::simple("internal_error", message, false)
    }

    fn simple(code: &str, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            retryable,
            details: BTreeMap::new(),
        }
    }
}

impl From<SafeAppError> for ApiErrorDto {
    fn from(value: SafeAppError) -> Self {
        Self::from_safe_error(value)
    }
}

// ---------------------------------------------------------------------------
// 2. Transport & Authentication
// ---------------------------------------------------------------------------

/// Active desktop transport mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TransportModeDto {
    /// Embedded Tauri v2 `WebView` shell.
    Tauri,
    /// Standalone headless localhost web server (`angryscan-web` / `--app`).
    Web,
}

/// Bootstrap payload returned by the Tauri IPC `get_bootstrap` command (`camelCase` JSON).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TauriBootstrapDto {
    /// Loopback HTTP base URL (`http://127.0.0.1:<port>`).
    pub base_url: String,
    /// Per-process 256-bit session bearer token.
    pub token: String,
    /// Active transport mode.
    pub transport: TransportModeDto,
    /// Host operating system identifier (e.g. `"linux"`, `"macos"`, `"windows"`).
    pub platform: String,
}

impl fmt::Debug for TauriBootstrapDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TauriBootstrapDto")
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .field("transport", &self.transport)
            .field("platform", &self.platform)
            .finish()
    }
}

/// Request payload for `POST /api/v1/auth/session` (exchanges bootstrap token for `HttpOnly` cookie).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SessionBootstrapRequest {
    /// 256-bit session bootstrap token.
    pub token: String,
}

impl fmt::Debug for SessionBootstrapRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionBootstrapRequest")
            .field("token", &"[REDACTED]")
            .finish()
    }
}

/// Response payload for `POST /api/v1/auth/session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SessionBootstrapResponse {
    /// Whether the session cookie was issued and authenticated.
    pub authenticated: bool,
    /// Active transport mode.
    pub transport: TransportModeDto,
}

/// Request payload for `POST /internal/focus`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FocusRequest {
    /// 256-bit single-instance focus token (distinct from `session_token`).
    pub focus_token: String,
}

impl fmt::Debug for FocusRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FocusRequest")
            .field("focus_token", &"[REDACTED]")
            .finish()
    }
}

/// Configured reveal key provider mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum KeyProviderDto {
    /// Automatic provider (OS keystore / local file / fallback).
    Auto,
    /// Explicit passphrase-derived key.
    Passphrase,
    /// Explicit external key file.
    KeyFile,
}

impl From<&KeyProviderConfig> for KeyProviderDto {
    fn from(value: &KeyProviderConfig) -> Self {
        match value {
            KeyProviderConfig::Auto { .. } => Self::Auto,
            KeyProviderConfig::ExplicitPassphrase { .. } => Self::Passphrase,
            KeyProviderConfig::ExplicitKeyFile { .. } => Self::KeyFile,
        }
    }
}

/// Active source of the loaded reveal key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum KeySourceDto {
    /// OS credential manager / keystore.
    OsKeystore,
    /// Local key file in the workspace.
    LocalFile,
    /// Explicit user-supplied passphrase.
    ExplicitPassphrase,
    /// Explicit user-supplied key file.
    ExplicitKeyFile,
    /// Ephemeral in-memory fallback key.
    Ephemeral,
}

impl From<KeySource> for KeySourceDto {
    fn from(value: KeySource) -> Self {
        match value {
            KeySource::OsKeystore => Self::OsKeystore,
            KeySource::LocalKeyFile => Self::LocalFile,
            KeySource::ExplicitPassphrase => Self::ExplicitPassphrase,
            KeySource::ExplicitKeyFile => Self::ExplicitKeyFile,
            KeySource::Ephemeral => Self::Ephemeral,
        }
    }
}

/// Non-fatal key provider warning exposed to the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum KeyWarningDto {
    /// No persistent keystore was available; fell back to an ephemeral session key.
    EphemeralSessionKey,
}

impl KeyWarningDto {
    /// Returns the wire `snake_case` identifier for this warning.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EphemeralSessionKey => "ephemeral_session_key",
        }
    }
}

impl From<KeyProviderWarning> for KeyWarningDto {
    fn from(value: KeyProviderWarning) -> Self {
        match value {
            KeyProviderWarning::EphemeralSessionKey => Self::EphemeralSessionKey,
        }
    }
}

/// Current reveal key status reported by `/api/v1/system/status` and auth endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct KeyStatusDto {
    /// Configured key provider mode.
    pub provider: KeyProviderDto,
    /// Whether the reveal key is currently unlocked in memory.
    pub unlocked: bool,
    /// Active source of the loaded key, if unlocked.
    pub key_source: Option<KeySourceDto>,
    /// Optional non-fatal key provider warning.
    pub key_warning: Option<KeyWarningDto>,
    /// Hex-encoded key identifier, if unlocked.
    pub key_id_hex: Option<String>,
}

/// Runtime request body for `POST /api/v1/auth/unlock`.
///
/// Intentionally does NOT implement `Debug` so the passphrase cannot be formatted into logs.
#[allow(missing_debug_implementations)]
#[derive(Deserialize)]
pub struct UnlockRequest {
    /// User-supplied passphrase stored in zeroizing memory.
    #[serde(deserialize_with = "deserialize_zeroizing_string")]
    pub passphrase: Zeroizing<String>,
}

fn deserialize_zeroizing_string<'de, D>(deserializer: D) -> Result<Zeroizing<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(Zeroizing::new)
}

/// TypeScript wire schema mirror for [`UnlockRequest`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(rename = "UnlockRequest")]
pub struct UnlockRequestDto {
    /// User-supplied passphrase.
    pub passphrase: String,
}

impl fmt::Debug for UnlockRequestDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnlockRequestDto")
            .field("passphrase", &"[REDACTED]")
            .finish()
    }
}

/// Response payload for `POST /api/v1/auth/unlock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UnlockResponseDto {
    /// Updated key status after unlock.
    pub key_status: KeyStatusDto,
}

/// Response payload for `POST /api/v1/auth/lock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LockResponseDto {
    /// Updated key status after lock.
    pub key_status: KeyStatusDto,
}

// ---------------------------------------------------------------------------
// 3. System Status & Desktop UI Preferences (`desktop.toml`)
// ---------------------------------------------------------------------------

/// Workspace storage mode reported by `/api/v1/system/status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceModeDto {
    /// Standard OS-managed installed directories.
    Installed,
    /// Self-contained portable workspace directory.
    Portable,
}

impl From<&WorkspaceMode> for WorkspaceModeDto {
    fn from(value: &WorkspaceMode) -> Self {
        match value {
            WorkspaceMode::Installed { .. } => Self::Installed,
            WorkspaceMode::Portable { .. } => Self::Portable,
        }
    }
}

/// System status snapshot returned by `GET /api/v1/system/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SystemStatusDto {
    /// Application semantic version.
    pub version: String,
    /// Active transport mode (`tauri` or `web`).
    pub transport: TransportModeDto,
    /// Active workspace mode (`installed` or `portable`).
    pub workspace_mode: WorkspaceModeDto,
    /// Workspace data directory label/path.
    pub data_dir: String,
    /// Current reveal key status.
    pub key_status: KeyStatusDto,
    /// Whether a native system tray icon is available in the current session.
    pub tray_available: bool,
    /// Number of currently loaded detector packs.
    pub packs_count: u32,
    /// ULIDs of currently active (running or paused) scans.
    pub active_scan_ulids: Vec<String>,
}

/// UI color theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ThemeDto {
    /// Dark theme (default).
    Dark,
    /// Light theme.
    Light,
}

/// UI locale preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LocaleDto {
    /// Russian locale (default).
    Ru,
    /// English locale.
    En,
}

/// UI navigation shell layout preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ShellLayoutDto {
    /// Collapsible vertical sidebar (default).
    Sidebar,
    /// Horizontal top navigation bar.
    Topbar,
}

/// Persisted desktop UI preferences (`desktop.toml`).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DesktopPrefsDto {
    /// Schema version (currently `1`).
    pub schema_version: u32,
    /// Active color theme.
    pub theme: ThemeDto,
    /// Active UI language.
    pub locale: LocaleDto,
    /// Active shell layout.
    pub shell: ShellLayoutDto,
    /// Whether the sidebar is collapsed.
    pub sidebar_collapsed: bool,
    /// Whether closing the desktop window minimizes to the system tray.
    pub close_to_tray: bool,
    /// Whether OS notifications are enabled.
    pub notifications_enabled: bool,
    /// Whether sensitive revealed values are hidden when the window loses focus.
    pub hide_values_on_blur: bool,
}

impl Default for DesktopPrefsDto {
    fn default() -> Self {
        Self {
            schema_version: 1,
            theme: ThemeDto::Dark,
            locale: LocaleDto::Ru,
            shell: ShellLayoutDto::Sidebar,
            sidebar_collapsed: false,
            close_to_tray: true,
            notifications_enabled: true,
            hide_values_on_blur: true,
        }
    }
}

/// Request payload for `PUT /api/v1/prefs` (omits `schema_version` so clients cannot overwrite it).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UpdateDesktopPrefsRequest {
    /// Desired color theme.
    pub theme: ThemeDto,
    /// Desired UI language.
    pub locale: LocaleDto,
    /// Desired shell layout.
    pub shell: ShellLayoutDto,
    /// Whether the sidebar is collapsed.
    pub sidebar_collapsed: bool,
    /// Whether closing the desktop window minimizes to the system tray.
    pub close_to_tray: bool,
    /// Whether OS notifications are enabled.
    pub notifications_enabled: bool,
    /// Whether sensitive revealed values are hidden when the window loses focus.
    pub hide_values_on_blur: bool,
}

// ---------------------------------------------------------------------------
// 4. Detector Packs (`.adspack`)
// ---------------------------------------------------------------------------

/// Discovery origin of a loaded `.adspack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PackOriginDto {
    /// Discovered inside the workspace `packs/` directory.
    Workspace,
    /// Discovered next to the executable binary.
    BinaryAdjacent,
    /// Discovered via environment variable.
    EnvVar,
    /// Passed explicitly by path.
    Explicit,
}

impl PackOriginDto {
    /// Converts a [`PackDiscoveryOrigin`] into [`PackOriginDto`], returning `None` when
    /// no origin was recorded (`PackDiscoveryOrigin::None`).
    #[must_use]
    pub fn from_discovery_origin(value: PackDiscoveryOrigin) -> Option<Self> {
        match value {
            PackDiscoveryOrigin::Workspace => Some(Self::Workspace),
            PackDiscoveryOrigin::BinaryAdjacent => Some(Self::BinaryAdjacent),
            PackDiscoveryOrigin::EnvVar => Some(Self::EnvVar),
            PackDiscoveryOrigin::Explicit => Some(Self::Explicit),
            PackDiscoveryOrigin::None => None,
        }
    }
}

/// Wire metadata for a single `.adspack` bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PackInfoDto {
    /// Pack identifier.
    pub pack_id: String,
    /// Pack semantic version.
    pub version: String,
    /// Hex-encoded Ed25519 signing key identifier.
    pub key_id_hex: String,
    /// Optional human-readable display name.
    pub display_name: Option<String>,
    /// Optional pack description.
    pub description: Option<String>,
    /// Optional pack publisher name.
    pub publisher: Option<String>,
    /// Base file name of the `.adspack` file.
    pub file_name: String,
    /// File size in bytes.
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// Whether the signing key is trusted.
    pub trusted: bool,
    /// Number of detectors contained in the pack.
    pub detector_count: u32,
    /// Discovery origin.
    pub origin: PackOriginDto,
    /// Whether the pack may be deleted from the workspace.
    pub deletable: bool,
}

/// Response payload for `GET /api/v1/packs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PacksListResponseDto {
    /// Discovered packs.
    pub items: Vec<PackInfoDto>,
}

/// Response payload for `POST /api/v1/packs/import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PackImportResponseDto {
    /// Imported pack metadata.
    pub imported: PackInfoDto,
    /// Whether a new signing key was added to the workspace trust store.
    pub trust_added: bool,
}

/// Response payload for `DELETE /api/v1/packs/{file_name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PackDeleteResponseDto {
    /// Base file name of the deleted pack.
    pub deleted_file_name: String,
}

// ---------------------------------------------------------------------------
// 5. Local Filesystem Browser (`GET /api/v1/fs/list`)
// ---------------------------------------------------------------------------

/// Single entry returned by the local filesystem browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FsEntryDto {
    /// Entry file or directory name.
    pub name: String,
    /// Canonical or normalized entry path.
    pub path: String,
    /// Whether this entry is a directory.
    pub is_dir: bool,
    /// Whether this entry is a symbolic link.
    pub is_symlink: bool,
    /// Whether this entry is hidden.
    pub is_hidden: bool,
    /// File size in bytes (`null` for directories or inaccessible entries).
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
}

/// Response payload for `GET /api/v1/fs/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FsListResponseDto {
    /// Listed directory path.
    pub path: String,
    /// Parent directory path, if any.
    pub parent: Option<String>,
    /// Directory entries (bounded by server limit).
    pub entries: Vec<FsEntryDto>,
    /// Whether the entry list was truncated due to the per-response cap.
    pub truncated: bool,
    /// Available filesystem roots (e.g. `["/"]` on Unix, drive letters on Windows).
    pub roots: Vec<String>,
}

// ---------------------------------------------------------------------------
// 6. Scans
// ---------------------------------------------------------------------------

/// Lifecycle state of a scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ScanStatusDto {
    /// Scan is currently running.
    Running,
    /// Scan is paused.
    Paused,
    /// Scan completed normally.
    Completed,
    /// Scan was cancelled by the user.
    Cancelled,
    /// Scan terminated with an error.
    Failed,
    /// Scan was interrupted by an unclean process exit and reconciled on startup.
    Interrupted,
}

impl From<ScanLifecycleState> for ScanStatusDto {
    fn from(value: ScanLifecycleState) -> Self {
        match value {
            ScanLifecycleState::Running | ScanLifecycleState::Resumed { .. } => Self::Running,
            ScanLifecycleState::Paused { .. } => Self::Paused,
            ScanLifecycleState::Completed => Self::Completed,
            ScanLifecycleState::Cancelled => Self::Cancelled,
            ScanLifecycleState::Failed => Self::Failed,
            ScanLifecycleState::Interrupted { .. } => Self::Interrupted,
        }
    }
}

/// Summary item returned by `GET /api/v1/scans`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ScanListItemDto {
    /// Scan ULID identifier.
    pub scan_ulid: String,
    /// Optional user-provided display name.
    pub display_name: Option<String>,
    /// Current lifecycle state.
    pub status: ScanStatusDto,
    /// Creation timestamp in Unix epoch milliseconds.
    #[ts(type = "number")]
    pub created_at_ms: i64,
    /// Last update timestamp in Unix epoch milliseconds.
    #[ts(type = "number")]
    pub updated_at_ms: i64,
    /// Configured scan targets.
    pub targets: Vec<String>,
    /// Number of scanned objects.
    #[ts(type = "number")]
    pub objects_scanned: u64,
    /// Number of objects with at least one finding.
    #[ts(type = "number")]
    pub objects_affected: u64,
    /// Number of objects that errored during scanning.
    #[ts(type = "number")]
    pub objects_errored: u64,
    /// Total number of findings recorded.
    #[ts(type = "number")]
    pub total_findings: u64,
    /// Whether this scan is currently active in memory.
    pub active: bool,
}

/// Response payload for `GET /api/v1/scans`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ScansListResponseDto {
    /// List of known scans.
    pub items: Vec<ScanListItemDto>,
}

/// Request payload for `POST /api/v1/scans`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct StartScanRequestDto {
    /// Target paths to scan.
    pub targets: Vec<String>,
    /// Optional display name for the scan.
    pub display_name: Option<String>,
    /// Optional profile identifier (single safe ID, e.g. `"default"` or a workspace profile name; no path separators).
    pub profile_selector: Option<String>,
    /// Whether to run in fast-scan mode.
    pub fast_scan: bool,
}

/// Response payload for `POST /api/v1/scans`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct StartScanResponseDto {
    /// Newly created scan ULID.
    pub scan_ulid: String,
    /// Initial scan status.
    pub status: ScanStatusDto,
}

/// Response payload for `POST /api/v1/scans/{ulid}/{pause|resume|cancel}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ScanActionResponseDto {
    /// Target scan ULID.
    pub scan_ulid: String,
    /// Resulting scan status.
    pub status: ScanStatusDto,
}

/// Detailed scan overview returned by `GET /api/v1/scans/{ulid}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ScanOverviewDto {
    /// Scan ULID identifier.
    pub scan_ulid: String,
    /// Optional user-provided display name.
    pub display_name: Option<String>,
    /// Current lifecycle state.
    pub status: ScanStatusDto,
    /// Creation timestamp in Unix epoch milliseconds.
    #[ts(type = "number")]
    pub created_at_ms: i64,
    /// Completion timestamp in Unix epoch milliseconds, if finished.
    #[ts(type = "number | null")]
    pub finished_at_ms: Option<i64>,
    /// Configured scan targets.
    pub targets: Vec<String>,
    /// Total number of discovered objects.
    #[ts(type = "number")]
    pub objects_discovered: u64,
    /// Total number of scanned objects.
    #[ts(type = "number")]
    pub objects_scanned: u64,
    /// Total number of objects with findings.
    #[ts(type = "number")]
    pub objects_affected: u64,
    /// Total number of skipped objects.
    #[ts(type = "number")]
    pub objects_skipped: u64,
    /// Total number of errored objects.
    #[ts(type = "number")]
    pub objects_errored: u64,
    /// Total number of findings.
    #[ts(type = "number")]
    pub total_findings: u64,
    /// Total bytes scanned.
    #[ts(type = "number")]
    pub bytes_scanned: u64,
    /// Whether this scan is currently active in memory.
    pub active: bool,
}

// ---------------------------------------------------------------------------
// 7. Multiplexed SSE (`GET /api/v1/events`)
// ---------------------------------------------------------------------------

/// Per-object in-flight progress item included in [`SseEventDto::ScanProgress`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ActiveObjectProgressDto {
    /// Safe display label for the currently processed object.
    pub display_label: String,
    /// Bytes read so far.
    #[ts(type = "number")]
    pub bytes_read: u64,
    /// Known total byte size, if available.
    #[ts(type = "number | null")]
    pub total_bytes: Option<u64>,
}

/// Discriminated union of all multiplexed SSE events delivered on `GET /api/v1/events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SseEventDto {
    /// Periodic throttled progress snapshot for an active scan.
    ScanProgress {
        /// Scan ULID identifier.
        scan_ulid: String,
        /// Current scan lifecycle status.
        status: ScanStatusDto,
        /// Weighted completion percentage in `0.0..=100.0`.
        weighted_progress_pct: f64,
        /// Whether target discovery has finished.
        discovery_finished: bool,
        /// Total discovered objects.
        #[ts(type = "number")]
        discovered_objects: u64,
        /// Total selected objects.
        #[ts(type = "number")]
        selected_objects: u64,
        /// Total scanned objects.
        #[ts(type = "number")]
        scanned_objects: u64,
        /// Total objects with findings.
        #[ts(type = "number")]
        affected_objects: u64,
        /// Total skipped objects.
        #[ts(type = "number")]
        skipped_objects: u64,
        /// Total errored objects.
        #[ts(type = "number")]
        errored_objects: u64,
        /// Total findings count.
        #[ts(type = "number")]
        total_findings: u64,
        /// Total bytes scanned.
        #[ts(type = "number")]
        bytes_scanned: u64,
        /// Total estimated bytes, if known.
        #[ts(type = "number | null")]
        total_bytes: Option<u64>,
        /// Elapsed wall-clock duration in milliseconds.
        #[ts(type = "number")]
        elapsed_ms: u64,
        /// Current throughput in bytes per second.
        bytes_per_sec: f64,
        /// Current throughput in files per second.
        files_per_sec: f64,
        /// Estimated remaining time in seconds, if known.
        eta_secs: Option<f64>,
        /// Currently active objects being scanned.
        active_objects: Vec<ActiveObjectProgressDto>,
    },
    /// Lifecycle transition notification for a scan.
    ScanStateChanged {
        /// Scan ULID identifier.
        scan_ulid: String,
        /// New scan lifecycle state.
        status: ScanStatusDto,
        /// Optional safe error summary if the scan failed.
        error: Option<String>,
    },
    /// Reveal key lock/unlock status transition.
    KeyStatusChanged {
        /// Updated key status.
        key_status: KeyStatusDto,
    },
    /// Pack catalog change notification (import/delete/reload).
    PacksChanged {
        /// Updated total number of loaded packs.
        packs_count: u32,
    },
    /// Periodic keep-alive heartbeat.
    Heartbeat {
        /// Server wall-clock time in Unix epoch milliseconds.
        #[ts(type = "number")]
        server_time_ms: i64,
    },
}

// ---------------------------------------------------------------------------
// 8. Deterministic TypeScript Declaration Renderer
// ---------------------------------------------------------------------------

/// Renders all M4a Wire DTO declarations into a single deterministic TypeScript module
/// suitable for `app/src/api/generated.ts`.
#[must_use]
pub fn render_typescript_declarations() -> String {
    let decls: [String; 30] = [
        ApiErrorDto::decl(),
        TransportModeDto::decl(),
        TauriBootstrapDto::decl(),
        SessionBootstrapRequest::decl(),
        SessionBootstrapResponse::decl(),
        FocusRequest::decl(),
        KeyProviderDto::decl(),
        KeySourceDto::decl(),
        KeyWarningDto::decl(),
        KeyStatusDto::decl(),
        UnlockRequestDto::decl(),
        UnlockResponseDto::decl(),
        LockResponseDto::decl(),
        WorkspaceModeDto::decl(),
        SystemStatusDto::decl(),
        ThemeDto::decl(),
        LocaleDto::decl(),
        ShellLayoutDto::decl(),
        DesktopPrefsDto::decl(),
        UpdateDesktopPrefsRequest::decl(),
        PackOriginDto::decl(),
        PackInfoDto::decl(),
        PacksListResponseDto::decl(),
        PackImportResponseDto::decl(),
        PackDeleteResponseDto::decl(),
        FsEntryDto::decl(),
        FsListResponseDto::decl(),
        ScanStatusDto::decl(),
        ScanListItemDto::decl(),
        ScansListResponseDto::decl(),
    ];

    let tail_decls: [String; 6] = [
        StartScanRequestDto::decl(),
        StartScanResponseDto::decl(),
        ScanActionResponseDto::decl(),
        ScanOverviewDto::decl(),
        ActiveObjectProgressDto::decl(),
        SseEventDto::decl(),
    ];

    let mut out = String::from(
        "// This file is auto-generated by ads-desktop-host (ts-rs). Do not edit manually.\n\n",
    );

    for raw_decl in decls.into_iter().chain(tail_decls) {
        let trimmed = raw_decl.trim();
        if trimmed.starts_with("export ") {
            out.push_str(trimmed);
        } else {
            out.push_str("export ");
            out.push_str(trimmed);
        }
        out.push_str("\n\n");
    }

    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        ApiErrorDto, DesktopPrefsDto, FocusRequest, LocaleDto, SessionBootstrapRequest,
        ShellLayoutDto, TauriBootstrapDto, ThemeDto, TransportModeDto, UnlockRequest,
        UnlockRequestDto, render_typescript_declarations,
    };

    #[test]
    fn default_desktop_prefs_match_m4a_contract() {
        let prefs = DesktopPrefsDto::default();
        assert_eq!(prefs.schema_version, 1);
        assert_eq!(prefs.theme, ThemeDto::Dark);
        assert_eq!(prefs.locale, LocaleDto::Ru);
        assert_eq!(prefs.shell, ShellLayoutDto::Sidebar);
        assert!(!prefs.sidebar_collapsed);
        assert!(prefs.close_to_tray);
        assert!(prefs.notifications_enabled);
        assert!(prefs.hide_values_on_blur);
    }

    #[test]
    fn secret_bearing_dtos_mask_secrets_in_debug() {
        let bootstrap = TauriBootstrapDto {
            base_url: "http://127.0.0.1:4242".to_owned(),
            token: "super-secret-session-token".to_owned(),
            transport: TransportModeDto::Tauri,
            platform: "linux".to_owned(),
        };
        let bootstrap_dbg = format!("{bootstrap:?}");
        assert!(!bootstrap_dbg.contains("super-secret-session-token"));
        assert!(bootstrap_dbg.contains("[REDACTED]"));

        let session_req = SessionBootstrapRequest {
            token: "super-secret-session-token".to_owned(),
        };
        let session_dbg = format!("{session_req:?}");
        assert!(!session_dbg.contains("super-secret-session-token"));

        let focus_req = FocusRequest {
            focus_token: "super-secret-focus-token".to_owned(),
        };
        let focus_dbg = format!("{focus_req:?}");
        assert!(!focus_dbg.contains("super-secret-focus-token"));

        let unlock_dto = UnlockRequestDto {
            passphrase: "my-secret-passphrase".to_owned(),
        };
        let unlock_dbg = format!("{unlock_dto:?}");
        assert!(!unlock_dbg.contains("my-secret-passphrase"));

        let unlock: UnlockRequest =
            serde_json::from_str(r#"{"passphrase":"my-secret-passphrase"}"#)
                .expect("deserialize UnlockRequest");
        assert_eq!(unlock.passphrase.as_str(), "my-secret-passphrase");
    }

    #[test]
    fn tauri_bootstrap_serializes_in_camel_case() {
        let bootstrap = TauriBootstrapDto {
            base_url: "http://127.0.0.1:8080".to_owned(),
            token: "tok".to_owned(),
            transport: TransportModeDto::Tauri,
            platform: "linux".to_owned(),
        };
        let json = serde_json::to_string(&bootstrap).expect("serialize");
        assert!(json.contains("\"baseUrl\""));
        assert!(!json.contains("\"base_url\""));
    }

    #[test]
    fn api_error_pack_untrusted_key_sets_key_id_hex_detail() {
        let err = ApiErrorDto::pack_untrusted_key("deadbeef", "Signing key is not trusted");
        assert_eq!(err.code, "pack_untrusted_key");
        assert!(!err.retryable);
        assert_eq!(
            err.details.get("key_id_hex").map(String::as_str),
            Some("deadbeef")
        );
    }

    #[test]
    fn ts_rs_generated_ts_matches_and_forbids_bigint_and_raw_value() {
        let rendered = render_typescript_declarations();
        assert!(
            !rendered.contains("bigint"),
            "generated.ts must not contain bigint"
        );
        assert!(
            !rendered.contains("raw_value"),
            "generated.ts must not contain raw_value"
        );
        assert!(
            !rendered.contains("export export"),
            "generated.ts must not duplicate export keyword"
        );

        let api_error_start = rendered
            .find("export type ApiErrorDto")
            .expect("ApiErrorDto declaration must be present");
        let api_error_block = &rendered[api_error_start..];
        let api_error_end = api_error_block
            .find("};")
            .expect("ApiErrorDto declaration must end with `};`");
        assert!(
            api_error_block[..api_error_end].contains("retryable: boolean"),
            "ApiErrorDto must include retryable: boolean"
        );

        let generated_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("app")
            .join("src")
            .join("api")
            .join("generated.ts");

        let existing = std::fs::read_to_string(&generated_path).unwrap_or_else(|err| {
            panic!(
                "failed to read {}: {err}; regenerate app/src/api/generated.ts",
                generated_path.display()
            )
        });

        assert_eq!(
            existing, rendered,
            "app/src/api/generated.ts is out of sync; regenerate it"
        );
    }
}
