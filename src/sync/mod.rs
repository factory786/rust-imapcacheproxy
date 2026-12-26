//! Synchronization engine boundary.
//!
//! The engine owns upstream synchronization and must not depend on client
//! sessions. The concrete engine is implemented in Milestone 5.

pub mod operations;
pub mod runtime;

pub use operations::{replay_pending_operations, OperationReplayReport};
pub use runtime::{epoch_seconds, run_demand_worker, run_scheduler};

use std::sync::Arc;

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

/// One account scheduled for an independent synchronization run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSyncTask {
    pub account: AccountId,
    pub name: String,
}

/// Per-account outcome of a concurrent synchronization run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSyncOutcome {
    pub account: AccountId,
    pub name: String,
    pub report: Option<SyncReport>,
    pub error: Option<String>,
}

/// Run account synchronizations concurrently without letting one failure stop
/// the others.
pub async fn synchronize_accounts(
    engine: Arc<dyn SynchronizationEngine>,
    tasks: Vec<AccountSyncTask>,
) -> Vec<AccountSyncOutcome> {
    let mut set = tokio::task::JoinSet::new();
    for task in tasks {
        let engine = Arc::clone(&engine);
        set.spawn(async move {
            let result = engine.synchronize_account(task.account);
            AccountSyncOutcome {
                account: task.account,
                name: task.name,
                report: result.as_ref().ok().copied(),
                error: result.err().map(|error| error.to_string()),
            }
        });
    }

    let mut outcomes = Vec::new();
    while let Some(result) = set.join_next().await {
        match result {
            Ok(outcome) => outcomes.push(outcome),
            Err(error) => outcomes.push(AccountSyncOutcome {
                account: AccountId::new(0),
                name: "unknown".to_string(),
                report: None,
                error: Some(error.to_string()),
            }),
        }
    }
    outcomes.sort_by_key(|outcome| outcome.account.get());
    outcomes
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
    use crate::error::Error;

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

    #[tokio::test]
    async fn account_failures_are_isolated() {
        struct PartialFailureEngine;

        impl SynchronizationEngine for PartialFailureEngine {
            fn synchronize_account(&self, account: AccountId) -> Result<SyncReport> {
                if account.get() == 2 {
                    return Err(Error::Unavailable("account 2 down".to_string()));
                }
                Ok(SyncReport {
                    messages_discovered: 1,
                    ..SyncReport::default()
                })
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

        let outcomes = synchronize_accounts(
            Arc::new(PartialFailureEngine),
            vec![
                AccountSyncTask {
                    account: AccountId::new(1),
                    name: "work".to_string(),
                },
                AccountSyncTask {
                    account: AccountId::new(2),
                    name: "broken".to_string(),
                },
                AccountSyncTask {
                    account: AccountId::new(3),
                    name: "personal".to_string(),
                },
            ],
        )
        .await;

        assert_eq!(outcomes.len(), 3);
        assert_eq!(outcomes[0].name, "work");
        assert_eq!(outcomes[0].report.unwrap().messages_discovered, 1);
        assert_eq!(outcomes[1].name, "broken");
        assert!(outcomes[1]
            .error
            .as_deref()
            .unwrap()
            .contains("account 2 down"));
        assert_eq!(outcomes[2].name, "personal");
        assert!(outcomes[2].report.is_some());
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
