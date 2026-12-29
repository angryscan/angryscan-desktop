#![forbid(unsafe_code)]

//! Pure-Rust domain host for Angry Data Scanner Desktop.
//!
//! When the `embed-spa` feature is enabled, this crate will embed the built SPA
//! assets from `../../app/dist` (wired in task 3.4).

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
