//! Reconnect and retry policy for upstream synchronization.

use std::future::Future;
use std::time::Duration;

use crate::error::{Error, Result};

/// Default initial retry delay.
pub const DEFAULT_INITIAL_RETRY: Duration = Duration::from_secs(30);
/// Default maximum retry delay.
pub const DEFAULT_MAX_RETRY: Duration = Duration::from_secs(15 * 60);
/// Default upstream connection timeout.
pub const DEFAULT_CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);

/// Exponential backoff policy for transient upstream failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub initial_delay: Duration,
    pub max_delay: Duration,
    pub connection_timeout: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            initial_delay: DEFAULT_INITIAL_RETRY,
            max_delay: DEFAULT_MAX_RETRY,
            connection_timeout: DEFAULT_CONNECTION_TIMEOUT,
        }
    }
}

impl RetryPolicy {
    pub fn new(initial_delay: Duration, max_delay: Duration) -> Self {
        Self {
            initial_delay,
            max_delay,
            connection_timeout: DEFAULT_CONNECTION_TIMEOUT,
        }
    }

    /// Delay before the given zero-based retry attempt.
    pub fn delay(&self, attempt: u32) -> Duration {
        let factor = 1u32.checked_shl(attempt.min(20)).unwrap_or(u32::MAX);
        self.initial_delay
            .saturating_mul(factor)
            .min(self.max_delay)
    }

    /// Return a retry delay for transient errors, or `None` for terminal errors.
    pub fn delay_for(&self, error: &Error, attempt: u32) -> Option<Duration> {
        is_transient(error).then(|| self.delay(attempt))
    }
}

/// Network failures are retryable. Authentication and protocol failures are not.
pub fn is_transient(error: &Error) -> bool {
    matches!(error, Error::Network(_))
}

/// Run an operation with exponential backoff.
///
/// Authentication and other terminal failures are returned immediately.
pub async fn retry_operation<T, F, Fut>(
    policy: &RetryPolicy,
    max_attempts: u32,
    mut operation: F,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let max_attempts = max_attempts.max(1);
    let mut attempt = 0;
    loop {
        match operation().await {
            Ok(value) => return Ok(value),
            Err(error) => {
                let Some(delay) = policy.delay_for(&error, attempt) else {
                    return Err(error);
                };
                if attempt + 1 >= max_attempts {
                    return Err(error);
                }
                tokio::time::sleep(delay).await;
                attempt += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn defaults_match_documented_retry_policy() {
        let policy = RetryPolicy::default();
        assert_eq!(policy.initial_delay, Duration::from_secs(30));
        assert_eq!(policy.max_delay, Duration::from_secs(900));
        assert_eq!(policy.connection_timeout, Duration::from_secs(30));
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let policy = RetryPolicy::default();
        assert_eq!(policy.delay(0), Duration::from_secs(30));
        assert_eq!(policy.delay(1), Duration::from_secs(60));
        assert_eq!(policy.delay(2), Duration::from_secs(120));
        assert_eq!(policy.delay(10), Duration::from_secs(900));
    }

    #[test]
    fn authentication_failures_are_terminal() {
        let policy = RetryPolicy::default();
        assert_eq!(
            policy.delay_for(&Error::Authentication("bad password".to_string()), 0),
            None
        );
        assert_eq!(
            policy.delay_for(&Error::Network("offline".to_string()), 0),
            Some(Duration::from_secs(30))
        );
    }

    #[tokio::test]
    async fn transient_failures_are_retried_until_success() {
        let policy = RetryPolicy::new(Duration::from_millis(1), Duration::from_millis(2));
        let attempts = AtomicU32::new(0);
        let result = retry_operation(&policy, 5, || async {
            let attempt = attempts.fetch_add(1, Ordering::Relaxed);
            if attempt < 2 {
                Err(Error::Network("temporary".to_string()))
            } else {
                Ok(attempt)
            }
        })
        .await
        .unwrap();
        assert_eq!(result, 2);
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn authentication_failure_is_not_retried() {
        let policy = RetryPolicy::new(Duration::from_millis(1), Duration::from_millis(2));
        let attempts = AtomicU32::new(0);
        let error = retry_operation::<(), _, _>(&policy, 5, || async {
            attempts.fetch_add(1, Ordering::Relaxed);
            Err(Error::Authentication("bad password".to_string()))
        })
        .await
        .unwrap_err();
        assert!(matches!(error, Error::Authentication(_)));
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn retries_stop_at_max_attempts() {
        let policy = RetryPolicy::new(Duration::from_millis(1), Duration::from_millis(2));
        let attempts = AtomicU32::new(0);
        let error = retry_operation::<(), _, _>(&policy, 2, || async {
            attempts.fetch_add(1, Ordering::Relaxed);
            Err(Error::Network("offline".to_string()))
        })
        .await
        .unwrap_err();
        assert!(matches!(error, Error::Network(_)));
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
    }
}
