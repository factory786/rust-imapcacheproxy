//! Synchronization engine boundary.
//!
//! The engine owns upstream synchronization and must not depend on client
//! sessions. The concrete engine is implemented in Milestone 5.

use crate::error::Result;
use crate::mailbox::{AccountId, MailboxId, SyncStatus};

/// Result counters for one synchronization run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub mailboxes_synced: u32,
    pub messages_discovered: u32,
    pub messages_updated: u32,
    pub messages_deleted: u32,
    pub content_downloads_scheduled: u32,
}

impl SyncReport {
    pub const fn is_empty(self) -> bool {
        self.mailboxes_synced == 0
            && self.messages_discovered == 0
            && self.messages_updated == 0
            && self.messages_deleted == 0
            && self.content_downloads_scheduled == 0
    }
}

/// Account-level synchronization status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynchronizationStatus {
    pub account: AccountId,
    pub state: SyncStatus,
    pub last_successful: Option<i64>,
    pub last_attempted: Option<i64>,
    pub last_error: Option<String>,
}

/// Synchronization entry points used by the application scheduler.
pub trait SynchronizationEngine: Send + Sync {
    /// Synchronize every mailbox belonging to an account.
    fn synchronize_account(&self, account: AccountId) -> Result<SyncReport>;

    /// Synchronize one mailbox.
    fn synchronize_mailbox(&self, mailbox: MailboxId) -> Result<SyncReport>;

    /// Report the current account-level synchronization status.
    fn status(&self, account: AccountId) -> Result<SynchronizationStatus>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubEngine;

    impl SynchronizationEngine for StubEngine {
        fn synchronize_account(&self, _account: AccountId) -> Result<SyncReport> {
            Ok(SyncReport::default())
        }

        fn synchronize_mailbox(&self, _mailbox: MailboxId) -> Result<SyncReport> {
            Ok(SyncReport::default())
        }

        fn status(&self, account: AccountId) -> Result<SynchronizationStatus> {
            Ok(SynchronizationStatus {
                account,
                state: SyncStatus::NeverSynced,
                last_successful: None,
                last_attempted: None,
                last_error: None,
            })
        }
    }

    #[test]
    fn sync_report_defaults_to_empty() {
        assert!(SyncReport::default().is_empty());
        assert!(!SyncReport {
            messages_discovered: 1,
            ..SyncReport::default()
        }
        .is_empty());
    }

    #[test]
    fn synchronization_engine_is_object_safe() {
        let engine: Box<dyn SynchronizationEngine> = Box::new(StubEngine);
        assert!(engine
            .synchronize_account(AccountId::new(1))
            .unwrap()
            .is_empty());
        assert_eq!(
            engine.status(AccountId::new(1)).unwrap().state,
            SyncStatus::NeverSynced
        );
    }
}
