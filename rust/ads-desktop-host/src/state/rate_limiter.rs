//! Concurrency cap and soft exponential backoff limiter for `POST /api/v1/auth/unlock`.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::HostError;

#[derive(Debug, Default)]
struct BackoffState {
    consecutive_failures: u32,
    next_allowed_at: Option<Instant>,
}

/// Concurrency cap (1 in-flight Argon2id KDF) and soft exponential backoff after
/// 5 consecutive `WrongPassphrase` failures (`1s -> 2s -> 4s -> 8s -> 15s`, no hard lockout).
#[derive(Clone)]
pub struct UnlockRateLimiter {
    semaphore: Arc<Semaphore>,
    backoff: Arc<Mutex<BackoffState>>,
}

impl fmt::Debug for UnlockRateLimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.backoff.lock().unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("UnlockRateLimiter")
            .field("available_permits", &self.semaphore.available_permits())
            .field("consecutive_failures", &state.consecutive_failures)
            .finish_non_exhaustive()
    }
}

impl Default for UnlockRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl UnlockRateLimiter {
    /// Creates a new [`UnlockRateLimiter`] with 1 concurrency permit.
    #[must_use]
    pub fn new() -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(1)),
            backoff: Arc::new(Mutex::new(BackoffState::default())),
        }
    }

    /// Attempts to acquire the unlock slot immediately, enforcing any active soft backoff.
    pub fn try_acquire(&self) -> Result<OwnedSemaphorePermit, HostError> {
        self.try_acquire_at(Instant::now())
    }

    pub(crate) fn try_acquire_at(&self, now: Instant) -> Result<OwnedSemaphorePermit, HostError> {
        {
            let state = self.backoff.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(next_allowed) = state.next_allowed_at {
                if now < next_allowed {
                    let remaining = next_allowed.saturating_duration_since(now);
                    let secs = remaining
                        .as_secs()
                        .saturating_add(u64::from(remaining.subsec_nanos() > 0))
                        .max(1);
                    return Err(HostError::RateLimited {
                        retry_after_secs: secs,
                    });
                }
            }
        }

        Arc::clone(&self.semaphore)
            .try_acquire_owned()
            .map_err(|_| HostError::RateLimited {
                retry_after_secs: 1,
            })
    }

    /// Records a failed passphrase attempt and updates the soft backoff window.
    pub fn record_wrong_passphrase(&self) {
        self.record_wrong_passphrase_at(Instant::now());
    }

    pub(crate) fn record_wrong_passphrase_at(&self, now: Instant) {
        let mut state = self.backoff.lock().unwrap_or_else(PoisonError::into_inner);
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        if state.consecutive_failures >= 5 {
            let shift = (state.consecutive_failures - 5).min(4);
            let delay_secs = (1u64 << shift).min(15);
            state.next_allowed_at = Some(now + Duration::from_secs(delay_secs));
        }
    }

    /// Resets the consecutive failure counter after a successful unlock.
    pub fn record_success(&self) {
        let mut state = self.backoff.lock().unwrap_or_else(PoisonError::into_inner);
        state.consecutive_failures = 0;
        state.next_allowed_at = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::UnlockRateLimiter;
    use crate::HostError;

    #[test]
    fn unlock_rate_limiter_enforces_concurrency_ceiling_and_exponential_soft_backoff() {
        let limiter = UnlockRateLimiter::new();
        let t0 = Instant::now();

        // Concurrency cap = 1.
        let permit = limiter.try_acquire_at(t0).expect("first permit");
        let second = limiter.try_acquire_at(t0).expect_err("second blocked");
        assert!(matches!(
            second,
            HostError::RateLimited {
                retry_after_secs: 1
            }
        ));
        drop(permit);

        // First 4 failures do not trigger backoff.
        for _ in 0..4 {
            limiter.record_wrong_passphrase_at(t0);
            let p = limiter
                .try_acquire_at(t0)
                .expect("still allowed before 5th");
            drop(p);
        }

        // 5th -> 1s, 6th -> 2s, 7th -> 4s, 8th -> 8s, 9th -> 15s (capped).
        let expected_delays = [1u64, 2, 4, 8, 15, 15];
        for delay in expected_delays {
            limiter.record_wrong_passphrase_at(t0);
            let err = limiter.try_acquire_at(t0).expect_err("backoff active");
            assert!(
                matches!(err, HostError::RateLimited { retry_after_secs } if retry_after_secs == delay),
                "expected retry_after_secs={delay}, got {err:?}"
            );
            if delay >= 2 {
                // 1.9s remaining must round UP to 2s, not down to 1s.
                let partial = limiter
                    .try_acquire_at(t0 + Duration::from_millis(100))
                    .expect_err("still within backoff");
                assert!(
                    matches!(partial, HostError::RateLimited { retry_after_secs } if retry_after_secs == delay),
                    "expected ceiling retry_after_secs={delay}, got {partial:?}"
                );
            }
            let ok_after = limiter
                .try_acquire_at(t0 + Duration::from_secs(delay))
                .expect("allowed after backoff");
            drop(ok_after);
        }

        // Success resets failure counter.
        limiter.record_success();
        let p = limiter.try_acquire_at(t0).expect("allowed after reset");
        drop(p);
    }
}
