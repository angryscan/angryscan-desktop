#![forbid(unsafe_code)]

//! Pure-Rust domain host for Angry Data Scanner Desktop.
//!
//! When the `embed-spa` feature is enabled, this crate will embed the built SPA
//! assets from `../../app/dist` (wired in task 3.4).

pub mod dto;
pub mod fs_browser;
pub mod http_server;
pub mod instance;
pub mod packs;
pub mod prefs;
pub mod state;
pub mod workspace_resolve;

use http::StatusCode;
use thiserror::Error;

use crate::dto::ApiErrorDto;

/// Configuration for running the headless localhost web host (`--app` / `angryscan-web`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    /// Whether to automatically open the system browser after binding the localhost server.
    pub open_browser: bool,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self { open_browser: true }
    }
}

/// Errors returned by the desktop host.
#[derive(Debug, Error)]
pub enum HostError {
    /// Placeholder error variant for unimplemented host operations.
    #[error("host operation is not yet implemented")]
    NotImplemented,

    /// Client supplied invalid input or failed validation (`422`).
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Requested resource was not found (`404`).
    #[error("not found: {0}")]
    NotFound(String),

    /// Caller lacks permission to access the requested resource (`403`).
    #[error("permission denied: {0}")]
    PermissionDenied(String),

    /// Operation conflicts with current host or workspace state (`409`).
    #[error("conflict: {0}")]
    Conflict(String),

    /// Transient conflict that the client may retry (`409`, `retryable = true`).
    #[error("retryable conflict: {0}")]
    RetryableConflict(String),

    /// Request payload exceeded the configured byte limit (`413`).
    #[error("payload exceeds maximum allowed size of {limit} bytes")]
    PayloadTooLarge {
        /// Maximum permitted payload size in bytes.
        limit: usize,
    },

    /// Imported `.adspack` was signed by an untrusted Ed25519 key (`422`).
    #[error("pack signing key is not trusted")]
    PackUntrustedKey {
        /// Hex-encoded Ed25519 key identifier (`key_id_hex`).
        key_id_hex: String,
    },

    /// Operation was throttled by rate limiting (`429`).
    #[error("rate limited; retry after {retry_after_secs}s")]
    RateLimited {
        /// Suggested retry delay in seconds (`>= 1`).
        retry_after_secs: u64,
    },

    /// Requested scan is currently active and cannot be modified or deleted (`409`).
    #[error("scan is currently active")]
    ScanAlreadyActive,

    /// Workspace reveal key is currently locked (`423`).
    #[error("workspace key is locked: {0}")]
    Locked(String),

    /// Operation exceeded its wall-clock deadline (`504`).
    #[error("operation timed out: {0}")]
    Timeout(String),

    /// Workspace or configuration resolution failed.
    #[error("configuration error: {0}")]
    Config(#[from] ads_config::ConfigError),

    /// Application-layer operation failed.
    #[error("application error: {0}")]
    App(#[from] ads_app::AppError),

    /// Filesystem or network I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization or deserialization failed.
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    /// Portable workspace mode was requested, but the executable directory could not be determined.
    #[error("unable to determine executable directory for portable workspace mode")]
    PortableExeDirUnavailable,

    /// Refused to operate on a symbolic link for single-instance lock or focus files.
    #[error("refusing to follow symlink for single-instance state file")]
    FocusFileSymlink,

    /// Focus record exceeded the maximum permitted byte size.
    #[error("focus file exceeds maximum allowed size of {limit} bytes")]
    FocusFileTooLarge {
        /// Maximum permitted size in bytes.
        limit: u64,
    },

    /// Focus record contents were malformed or failed validation.
    #[error("invalid focus record: {0}")]
    InvalidFocusRecord(String),

    /// Failed to read a valid focus record after exhausting retries.
    #[error("failed to read focus record after retries")]
    FocusFileUnreadable,

    /// Failed to deliver an HTTP focus request to the primary instance.
    #[error("focus request failed: {0}")]
    FocusRequestFailed(String),

    /// Cryptographic random token generation failed.
    #[error("failed to generate cryptographic token: {0}")]
    TokenGeneration(String),

    /// Failed to apply restricted Windows file ACLs.
    #[cfg(windows)]
    #[error("failed to restrict file permissions: {0}")]
    SecurityDescriptor(String),
}

impl HostError {
    /// Returns the `Retry-After` header value in seconds, if applicable.
    #[must_use]
    pub const fn retry_after_secs(&self) -> Option<u64> {
        match self {
            Self::RateLimited { retry_after_secs } => Some(*retry_after_secs),
            _ => None,
        }
    }

    /// Maps this error to its HTTP status code and wire-safe [`ApiErrorDto`].
    #[must_use]
    pub fn to_http_response_parts(&self) -> (StatusCode, ApiErrorDto) {
        match self {
            Self::InvalidInput(msg) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                ApiErrorDto::validation(ads_app::sanitize_error_or_detail_text(msg)),
            ),
            Self::NotFound(msg) => (
                StatusCode::NOT_FOUND,
                ApiErrorDto::not_found(ads_app::sanitize_error_or_detail_text(msg)),
            ),
            Self::PermissionDenied(msg) => (
                StatusCode::FORBIDDEN,
                ApiErrorDto::forbidden(ads_app::sanitize_error_or_detail_text(msg)),
            ),
            Self::Conflict(msg) => (
                StatusCode::CONFLICT,
                ApiErrorDto::conflict(ads_app::sanitize_error_or_detail_text(msg)),
            ),
            Self::RetryableConflict(msg) => custom_error(
                StatusCode::CONFLICT,
                "conflict",
                ads_app::sanitize_error_or_detail_text(msg),
                true,
            ),
            Self::PayloadTooLarge { limit } => custom_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                format!("Payload exceeds maximum allowed size of {limit} bytes"),
                false,
            ),
            Self::PackUntrustedKey { key_id_hex } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                ApiErrorDto::pack_untrusted_key(
                    key_id_hex.clone(),
                    "Pack signing key is not trusted",
                ),
            ),
            Self::RateLimited { retry_after_secs } => (
                StatusCode::TOO_MANY_REQUESTS,
                ApiErrorDto::rate_limited(format!(
                    "Too many requests; retry after {retry_after_secs}s"
                )),
            ),
            Self::ScanAlreadyActive => custom_error(
                StatusCode::CONFLICT,
                "scan_already_active",
                "Scan is currently active",
                false,
            ),
            Self::Locked(msg) => (
                StatusCode::LOCKED,
                ApiErrorDto::locked(ads_app::sanitize_error_or_detail_text(msg)),
            ),
            Self::Timeout(msg) => custom_error(
                StatusCode::GATEWAY_TIMEOUT,
                "timeout",
                ads_app::sanitize_error_or_detail_text(msg),
                true,
            ),
            Self::App(app_err) => app_error_to_http_parts(app_err),
            Self::Config(cfg_err) => config_error_to_http_parts(cfg_err),
            Self::Io(io_err) => io_error_to_http_parts(io_err),
            Self::NotImplemented => (
                StatusCode::NOT_IMPLEMENTED,
                ApiErrorDto::internal("Operation is not implemented"),
            ),
            Self::Serialization(_)
            | Self::PortableExeDirUnavailable
            | Self::FocusFileSymlink
            | Self::FocusFileTooLarge { .. }
            | Self::InvalidFocusRecord(_)
            | Self::FocusFileUnreadable
            | Self::FocusRequestFailed(_)
            | Self::TokenGeneration(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                ApiErrorDto::internal(ads_app::sanitize_error_or_detail_text(&self.to_string())),
            ),
            #[cfg(windows)]
            Self::SecurityDescriptor(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                ApiErrorDto::internal("Failed to apply restricted file permissions"),
            ),
        }
    }

    /// Converts this error into a wire-safe [`ApiErrorDto`].
    #[must_use]
    pub fn to_api_error(&self) -> ApiErrorDto {
        self.to_http_response_parts().1
    }

    /// Returns the HTTP status code associated with this error.
    #[must_use]
    pub fn status_code(&self) -> StatusCode {
        self.to_http_response_parts().0
    }
}

fn custom_error(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
    retryable: bool,
) -> (StatusCode, ApiErrorDto) {
    (
        status,
        ApiErrorDto {
            code: code.to_owned(),
            message: message.into(),
            retryable,
            details: std::collections::BTreeMap::new(),
        },
    )
}

fn app_error_to_http_parts(app_err: &ads_app::AppError) -> (StatusCode, ApiErrorDto) {
    let mut safe = app_err.to_safe_error();
    let status = match safe.code {
        ads_app::AppErrorCode::PassphraseRequired => StatusCode::LOCKED,
        ads_app::AppErrorCode::ScanAlreadyActive | ads_app::AppErrorCode::MaskOutputCollision => {
            StatusCode::CONFLICT
        }
        ads_app::AppErrorCode::ScanNotFound
        | ads_app::AppErrorCode::ObjectNotFound
        | ads_app::AppErrorCode::ConnectionNotFound
        | ads_app::AppErrorCode::PluginNotFound
        | ads_app::AppErrorCode::SecretNotFound => StatusCode::NOT_FOUND,
        ads_app::AppErrorCode::WrongPassphrase
        | ads_app::AppErrorCode::InvalidInput
        | ads_app::AppErrorCode::InvalidFileUri
        | ads_app::AppErrorCode::PlaintextSecretRejected
        | ads_app::AppErrorCode::MaskPathTraversal => StatusCode::UNPROCESSABLE_ENTITY,
        ads_app::AppErrorCode::Io => {
            if let ads_app::AppError::Io(io_err) = app_err {
                let (status, io_dto) = io_error_to_http_parts(io_err);
                safe.message = io_dto.message;
                status
            } else {
                "Filesystem or I/O operation failed".clone_into(&mut safe.message);
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
        ads_app::AppErrorCode::Config => {
            if let ads_app::AppError::Config(cfg_err) = app_err {
                let (status, cfg_dto) = config_error_to_http_parts(cfg_err);
                safe.message = cfg_dto.message;
                status
            } else {
                "Invalid configuration".clone_into(&mut safe.message);
                StatusCode::UNPROCESSABLE_ENTITY
            }
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, ApiErrorDto::from_safe_error(safe))
}

fn config_error_status(cfg_err: &ads_config::ConfigError) -> StatusCode {
    match cfg_err {
        ads_config::ConfigError::Io { source, .. } => io_error_status(source),
        ads_config::ConfigError::MissingPassphrase => StatusCode::LOCKED,
        ads_config::ConfigError::RuleGroupInUse { .. } => StatusCode::CONFLICT,
        ads_config::ConfigError::TomlSerialize { .. }
        | ads_config::ConfigError::JsonSerialize { .. }
        | ads_config::ConfigError::MissingHomeDir { .. } => StatusCode::INTERNAL_SERVER_ERROR,
        ads_config::ConfigError::TomlParse { .. }
        | ads_config::ConfigError::JsonParse { .. }
        | ads_config::ConfigError::UnsupportedSchemaVersion { .. }
        | ads_config::ConfigError::InvalidId { .. }
        | ads_config::ConfigError::InvalidConfig { .. }
        | ads_config::ConfigError::PlaintextSecretRejected { .. }
        | ads_config::ConfigError::InvalidSecretRef { .. }
        | ads_config::ConfigError::Pack { .. }
        | ads_config::ConfigError::InvalidPattern { .. } => StatusCode::UNPROCESSABLE_ENTITY,
    }
}

fn config_error_to_http_parts(cfg_err: &ads_config::ConfigError) -> (StatusCode, ApiErrorDto) {
    if let ads_config::ConfigError::Io { source, .. } = cfg_err {
        return io_error_to_http_parts(source);
    }

    let status = config_error_status(cfg_err);
    let message = match cfg_err {
        ads_config::ConfigError::Io { .. } => unreachable!("handled above"),
        ads_config::ConfigError::MissingPassphrase => "Workspace passphrase is required",
        ads_config::ConfigError::RuleGroupInUse { .. } => "Rule group is currently in use",
        ads_config::ConfigError::TomlSerialize { .. }
        | ads_config::ConfigError::JsonSerialize { .. } => "Failed to serialize configuration",
        ads_config::ConfigError::MissingHomeDir { .. } => "Unable to determine user home directory",
        ads_config::ConfigError::TomlParse { .. } | ads_config::ConfigError::JsonParse { .. } => {
            "Failed to parse configuration file"
        }
        ads_config::ConfigError::UnsupportedSchemaVersion { .. } => {
            "Unsupported configuration schema version"
        }
        ads_config::ConfigError::InvalidId { .. } => "Invalid identifier",
        ads_config::ConfigError::InvalidConfig { .. } => "Invalid configuration",
        ads_config::ConfigError::PlaintextSecretRejected { .. } => {
            "Plaintext secrets are not permitted in configuration"
        }
        ads_config::ConfigError::InvalidSecretRef { .. } => "Invalid secret reference",
        ads_config::ConfigError::Pack { .. } => "Invalid pack configuration",
        ads_config::ConfigError::InvalidPattern { .. } => "Invalid pattern in configuration",
    };

    let dto = match status {
        StatusCode::LOCKED => ApiErrorDto::locked(message),
        StatusCode::CONFLICT => ApiErrorDto::conflict(message),
        StatusCode::UNPROCESSABLE_ENTITY => ApiErrorDto::validation(message),
        _ => ApiErrorDto::internal(message),
    };
    (status, dto)
}

fn io_error_status(io_err: &std::io::Error) -> StatusCode {
    match io_err.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        std::io::ErrorKind::PermissionDenied => StatusCode::FORBIDDEN,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn io_error_to_http_parts(io_err: &std::io::Error) -> (StatusCode, ApiErrorDto) {
    match io_err.kind() {
        std::io::ErrorKind::NotFound => (
            StatusCode::NOT_FOUND,
            ApiErrorDto::not_found("Requested resource was not found"),
        ),
        std::io::ErrorKind::PermissionDenied => (
            StatusCode::FORBIDDEN,
            ApiErrorDto::forbidden("Permission denied"),
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            ApiErrorDto::internal("Filesystem or I/O operation failed"),
        ),
    }
}

/// Entrypoint for headless browser mode (`angryscan-web` / `angryscan-desktop --app`).
///
/// Full HTTP/SSE server implementation is delivered in Group 3.
pub fn run_web_mode(_config: HostConfig) -> Result<(), HostError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use http::StatusCode;

    use super::{HostConfig, HostError, run_web_mode};

    #[test]
    fn default_host_config_opens_browser() {
        let config = HostConfig::default();
        assert!(config.open_browser);
    }

    #[test]
    fn run_web_mode_stub_succeeds() {
        let result = run_web_mode(HostConfig {
            open_browser: false,
        });
        assert!(result.is_ok());
    }

    #[test]
    fn host_error_maps_status_codes_and_retryable_flags() {
        let (status, dto) = HostError::ScanAlreadyActive.to_http_response_parts();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(dto.code, "scan_already_active");
        assert!(!dto.retryable);

        let (status, dto) =
            HostError::RetryableConflict("busy".to_owned()).to_http_response_parts();
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(dto.retryable);

        let (status, dto) = HostError::PackUntrustedKey {
            key_id_hex: "abcd".to_owned(),
        }
        .to_http_response_parts();
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(dto.code, "pack_untrusted_key");
        assert_eq!(
            dto.details.get("key_id_hex").map(String::as_str),
            Some("abcd")
        );

        let err = HostError::RateLimited {
            retry_after_secs: 4,
        };
        assert_eq!(err.retry_after_secs(), Some(4));
        let (status, dto) = err.to_http_response_parts();
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(dto.retryable);

        let io_perm = HostError::Config(ads_config::ConfigError::Io {
            path: None,
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
        });
        assert_eq!(io_perm.status_code(), StatusCode::FORBIDDEN);

        let io_other = HostError::Config(ads_config::ConfigError::Io {
            path: None,
            source: std::io::Error::other("disk error"),
        });
        assert_eq!(io_other.status_code(), StatusCode::INTERNAL_SERVER_ERROR);

        let invalid_id = HostError::Config(ads_config::ConfigError::InvalidId {
            id: "../bad".to_owned(),
            reason: "traversal".to_owned(),
        });
        assert_eq!(invalid_id.status_code(), StatusCode::UNPROCESSABLE_ENTITY);

        let locked_cfg = HostError::Config(ads_config::ConfigError::MissingPassphrase);
        assert_eq!(locked_cfg.status_code(), StatusCode::LOCKED);

        // Raw filesystem paths must never leak in Config / App(Config | Io) error messages.
        let secret_path = std::path::PathBuf::from("/home/alice/private/workspace/config.toml");
        let cfg_with_path = HostError::Config(ads_config::ConfigError::InvalidConfig {
            reason: format!("failed reading {}", secret_path.display()),
        });
        let (status, dto) = cfg_with_path.to_http_response_parts();
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!dto.message.contains("/home/alice"));

        let app_cfg_with_path =
            HostError::App(ads_app::AppError::Config(ads_config::ConfigError::Io {
                path: Some(secret_path.clone()),
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("missing {}", secret_path.display()),
                ),
            }));
        let (status, dto) = app_cfg_with_path.to_http_response_parts();
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(dto.code, "config");
        assert!(!dto.message.contains("/home/alice"));

        let app_io_with_path = HostError::App(ads_app::AppError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("cannot open {}", secret_path.display()),
        )));
        let (status, dto) = app_io_with_path.to_http_response_parts();
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(dto.code, "io");
        assert!(!dto.message.contains("/home/alice"));
    }
}
