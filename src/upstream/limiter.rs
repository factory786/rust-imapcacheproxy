//! Per-account upstream connection limits.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::{Error, Result};
use crate::mailbox::AccountId;

/// Coordinates concurrent upstream connections per account.
#[derive(Debug, Default)]
pub struct ConnectionLimiter {
    semaphores: Mutex<HashMap<AccountId, Arc<Semaphore>>>,
}

impl ConnectionLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquire one connection slot for an account.
    pub async fn acquire(&self, account: AccountId, limit: u16) -> Result<OwnedSemaphorePermit> {
        if limit == 0 {
            return Err(Error::Config(
                "account connection limit must be greater than zero".to_string(),
            ));
        }
        let semaphore = {
            let mut semaphores = self
                .semaphores
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Arc::clone(
                semaphores
                    .entry(account)
                    .or_insert_with(|| Arc::new(Semaphore::new(usize::from(limit)))),
            )
        };
        semaphore.acquire_owned().await.map_err(|_| {
            Error::Unavailable(format!(
                "connection limiter for account {} is closed",
                account.get()
            ))
        })
    }

    /// Take a connection slot only if one is free right now.
    ///
    /// The demand worker uses this to decide between running a demanded
    /// mailbox in parallel and leaving it to the running pass to preempt for.
    /// Returns `None` when the account is already at its limit (or the limit
    /// is invalid); never waits.
    pub fn try_acquire(
        &self,
        account: AccountId,
        limit: u16,
    ) -> Option<tokio::sync::OwnedSemaphorePermit> {
        if limit == 0 {
            return None;
        }
        let semaphore = {
            let mut semaphores = self
                .semaphores
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Arc::clone(
                semaphores
                    .entry(account)
                    .or_insert_with(|| Arc::new(Semaphore::new(usize::from(limit)))),
            )
        };
        semaphore.try_acquire_owned().ok()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn limit_blocks_extra_connections_for_one_account() {
        let limiter = Arc::new(ConnectionLimiter::new());
        let account = AccountId::new(1);
        let permit = limiter.acquire(account, 1).await.unwrap();
        let waiting = {
            let limiter = Arc::clone(&limiter);
            tokio::spawn(async move { limiter.acquire(account, 1).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiting.is_finished());
        drop(permit);
        assert!(waiting.await.unwrap().is_ok());
    }

    #[test]
    fn try_acquire_fails_fast_at_the_limit() {
        let limiter = ConnectionLimiter::new();
        let account = AccountId::new(1);
        let permit = limiter.try_acquire(account, 1).unwrap();
        assert!(limiter.try_acquire(account, 1).is_none());
        assert!(limiter.try_acquire(AccountId::new(2), 1).is_some());
        drop(permit);
        assert!(limiter.try_acquire(account, 1).is_some());
    }

    #[tokio::test]
    async fn different_accounts_have_independent_limits() {
        let limiter = ConnectionLimiter::new();
        let _first = limiter.acquire(AccountId::new(1), 1).await.unwrap();
        let second = tokio::time::timeout(
            Duration::from_millis(50),
            limiter.acquire(AccountId::new(2), 1),
        )
        .await
        .unwrap();
        assert!(second.is_ok());
    }
}
