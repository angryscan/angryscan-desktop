#![forbid(unsafe_code)]

//! Pure-Rust domain host for Angry Data Scanner Desktop.
//!
//! When the `embed-spa` feature is enabled, this crate will embed the built SPA
//! assets from `../../app/dist` (wired in task 3.4).

pub mod dto;
pub mod instance;
pub mod workspace_resolve;

use thiserror::Error;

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

/// Entrypoint for headless browser mode (`angryscan-web` / `angryscan-desktop --app`).
///
/// Full HTTP/SSE server implementation is delivered in Group 3.
pub fn run_web_mode(_config: HostConfig) -> Result<(), HostError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{HostConfig, run_web_mode};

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
}
