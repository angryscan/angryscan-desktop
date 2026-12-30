//! Session bearer token and single-use bootstrap token management for the localhost HTTP/SSE server.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use subtle::ConstantTimeEq as _;
use zeroize::Zeroizing;

use crate::HostError;
use crate::instance::generate_hex_token_256;

/// Maximum number of active single-use bootstrap tokens retained in memory.
pub const MAX_BOOTSTRAP_TOKENS: usize = 16;

/// Time-to-live for a single-use bootstrap token before it expires.
pub const BOOTSTRAP_TOKEN_TTL: Duration = Duration::from_secs(30);

/// Expected byte length of a 256-bit hex-encoded token.
const HEX_TOKEN_256_LEN: usize = 64;

struct BootstrapEntry {
    token: Zeroizing<String>,
    created_at: Instant,
}

/// Per-process authentication state for the unified localhost HTTP/SSE server.
///
/// Holds a 256-bit `session_token` (strictly distinct from `focus_token`) and a bounded
/// pool of single-use, short-lived bootstrap tokens exchanged via `POST /api/v1/auth/session`.
pub struct SessionAuth {
    session_token: Zeroizing<String>,
    bootstrap_tokens: Mutex<VecDeque<BootstrapEntry>>,
}

impl fmt::Debug for SessionAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active_bootstrap_tokens = self
            .bootstrap_tokens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        f.debug_struct("SessionAuth")
            .field("session_token", &"[REDACTED]")
            .field("active_bootstrap_tokens", &active_bootstrap_tokens)
            .finish()
    }
}

impl SessionAuth {
    /// Generates a new [`SessionAuth`] with a fresh 256-bit CSPRNG `session_token`.
    pub fn generate() -> Result<Self, HostError> {
        let token = generate_hex_token_256()?;
        Ok(Self {
            session_token: Zeroizing::new(token),
            bootstrap_tokens: Mutex::new(VecDeque::with_capacity(MAX_BOOTSTRAP_TOKENS)),
        })
    }

    /// Returns the per-process 256-bit session bearer token.
    #[must_use]
    pub fn session_token(&self) -> &str {
        &self.session_token
    }

    /// Issues a single-use 256-bit bootstrap token valid for [`BOOTSTRAP_TOKEN_TTL`].
    #[must_use]
    pub fn issue_bootstrap_token(&self) -> String {
        self.issue_bootstrap_token_at(Instant::now())
    }

    /// Issues a single-use 256-bit bootstrap token stamped with `now` (for deterministic testing).
    #[must_use]
    pub fn issue_bootstrap_token_at(&self, now: Instant) -> String {
        let token = generate_hex_token_256().expect("OS CSPRNG unavailable for bootstrap token");
        let mut pool = self
            .bootstrap_tokens
            .lock()
            .unwrap_or_else(PoisonError::into_inner);

        prune_expired(&mut pool, now);
        while pool.len() >= MAX_BOOTSTRAP_TOKENS {
            pool.pop_front();
        }

        pool.push_back(BootstrapEntry {
            token: Zeroizing::new(token.clone()),
            created_at: now,
        });
        token
    }

    /// Validates and consumes a single-use bootstrap token in constant time.
    ///
    /// Returns `true` if the token matched an unexpired entry (which is immediately removed),
    /// or `false` otherwise.
    #[must_use]
    pub fn exchange_bootstrap_token(&self, provided: &str) -> bool {
        self.exchange_bootstrap_token_at(provided, Instant::now())
    }

    /// Validates and consumes a single-use bootstrap token at `now` (for deterministic testing).
    #[must_use]
    pub fn exchange_bootstrap_token_at(&self, provided: &str, now: Instant) -> bool {
        let mut pool = self
            .bootstrap_tokens
            .lock()
            .unwrap_or_else(PoisonError::into_inner);

        prune_expired(&mut pool, now);

        let provided_bytes = provided.as_bytes();
        if provided_bytes.len() != HEX_TOKEN_256_LEN {
            return false;
        }

        let mut matched_idx = None;
        for (idx, entry) in pool.iter().enumerate() {
            let expected_bytes = entry.token.as_bytes();
            if expected_bytes.len() == HEX_TOKEN_256_LEN
                && bool::from(expected_bytes.ct_eq(provided_bytes))
            {
                matched_idx = Some(idx);
            }
        }

        if let Some(idx) = matched_idx {
            pool.remove(idx);
            true
        } else {
            false
        }
    }

    /// Returns the port-scoped session cookie name (`ads_session_<port>`).
    #[must_use]
    pub fn session_cookie_name(port: u16) -> String {
        format!("ads_session_{port}")
    }

    /// Builds the `Set-Cookie` header value for the localhost HTTP session cookie.
    ///
    /// Intentionally omits the `Secure` attribute because the server binds plain HTTP on `127.0.0.1`.
    #[must_use]
    pub fn build_set_cookie_header(port: u16, session_token: &str) -> String {
        format!("ads_session_{port}={session_token}; HttpOnly; SameSite=Strict; Path=/")
    }

    /// Verifies an `Authorization: Bearer <token>` header in constant time.
    #[must_use]
    pub fn verify_bearer(&self, auth_header: &str) -> bool {
        let Some((scheme, token)) = auth_header.split_once(' ') else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("bearer") {
            return false;
        }
        constant_time_str_eq(&self.session_token, token)
    }

    /// Verifies a `Cookie` header for `ads_session_<port>` in constant time.
    #[must_use]
    pub fn verify_session_cookie(&self, cookie_header: &str, port: u16) -> bool {
        let expected_name = Self::session_cookie_name(port);
        let mut matched = false;
        for part in cookie_header.split(';') {
            let trimmed = part.trim();
            let Some((name, value)) = trimmed.split_once('=') else {
                continue;
            };
            if name.trim() == expected_name
                && constant_time_str_eq(&self.session_token, value.trim())
            {
                matched = true;
            }
        }
        matched
    }
}

fn prune_expired(pool: &mut VecDeque<BootstrapEntry>, now: Instant) {
    pool.retain(|entry| now.saturating_duration_since(entry.created_at) <= BOOTSTRAP_TOKEN_TTL);
}

fn constant_time_str_eq(expected: &str, provided: &str) -> bool {
    let expected_bytes = expected.as_bytes();
    let provided_bytes = provided.as_bytes();
    expected_bytes.len() == provided_bytes.len() && bool::from(expected_bytes.ct_eq(provided_bytes))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{BOOTSTRAP_TOKEN_TTL, MAX_BOOTSTRAP_TOKENS, SessionAuth};
    use crate::instance::is_valid_hex_token_256;

    #[test]
    fn session_auth_masks_tokens_in_debug_and_validates_bearer_and_cookie() {
        let auth = SessionAuth::generate().expect("generate session auth");
        assert!(is_valid_hex_token_256(auth.session_token()));

        let boot = auth.issue_bootstrap_token();
        let dbg = format!("{auth:?}");
        assert!(!dbg.contains(auth.session_token()));
        assert!(!dbg.contains(&boot));
        assert!(dbg.contains("[REDACTED]"));

        assert!(auth.verify_bearer(&format!("Bearer {}", auth.session_token())));
        assert!(auth.verify_bearer(&format!("bearer {}", auth.session_token())));
        assert!(!auth.verify_bearer(&format!("Basic {}", auth.session_token())));
        assert!(!auth.verify_bearer("Bearer wrong"));
        assert!(!auth.verify_bearer(""));

        let port = 43210;
        let cookie_name = SessionAuth::session_cookie_name(port);
        assert_eq!(cookie_name, "ads_session_43210");

        let set_cookie = SessionAuth::build_set_cookie_header(port, auth.session_token());
        assert_eq!(
            set_cookie,
            format!(
                "ads_session_43210={}; HttpOnly; SameSite=Strict; Path=/",
                auth.session_token()
            )
        );
        assert!(!set_cookie.contains("Secure"));

        let cookie_hdr = format!("other=1; {cookie_name}={}; foo=bar", auth.session_token());
        assert!(auth.verify_session_cookie(&cookie_hdr, port));
        assert!(!auth.verify_session_cookie(&cookie_hdr, port + 1));
        assert!(!auth.verify_session_cookie("ads_session_43210=wrong", port));
    }

    #[test]
    fn bootstrap_tokens_are_single_use_ttl_bounded_and_evict_oldest() {
        let auth = SessionAuth::generate().expect("generate session auth");
        let t0 = Instant::now();

        let tok = auth.issue_bootstrap_token_at(t0);
        assert!(is_valid_hex_token_256(&tok));

        // Valid within TTL, then consumed (single-use).
        assert!(auth.exchange_bootstrap_token_at(&tok, t0 + BOOTSTRAP_TOKEN_TTL));
        assert!(!auth.exchange_bootstrap_token_at(&tok, t0 + BOOTSTRAP_TOKEN_TTL));

        // Expired after TTL.
        let expired_tok = auth.issue_bootstrap_token_at(t0);
        assert!(!auth.exchange_bootstrap_token_at(
            &expired_tok,
            t0 + BOOTSTRAP_TOKEN_TTL + Duration::from_secs(1)
        ));

        // Bounded pool: issuing MAX + 1 evicts the oldest token.
        let mut issued = Vec::new();
        for i in 0..=MAX_BOOTSTRAP_TOKENS {
            issued.push(auth.issue_bootstrap_token_at(t0 + Duration::from_millis(i as u64)));
        }
        assert!(!auth.exchange_bootstrap_token_at(&issued[0], t0 + Duration::from_secs(1)));
        assert!(auth.exchange_bootstrap_token_at(&issued[1], t0 + Duration::from_secs(1)));
        assert!(auth.exchange_bootstrap_token_at(
            issued.last().expect("last token"),
            t0 + Duration::from_secs(1)
        ));
    }
}
