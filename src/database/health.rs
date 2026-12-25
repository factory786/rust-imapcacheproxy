//! Per-account and aggregate health reporting.

use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

use crate::error::{Error, Result};
use crate::mailbox::{AccountId, AccountStatus};
use crate::storage::COMPLETE_CONTENT_STATE;

use super::entities::{message, pending_operation};
use super::{db_error, Database};

/// Health and workload counters for one mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxHealth {
    pub id: u64,
    pub name: String,
    pub status: crate::mailbox::SyncStatus,
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub known_messages: usize,
    pub cached_messages: usize,
    pub last_error: Option<String>,
}

/// Health and workload counters for one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountHealth {
    pub account: AccountId,
    pub name: String,
    pub status: AccountStatus,
    pub last_successful_sync: Option<i64>,
    pub last_attempted_sync: Option<i64>,
    pub last_error: Option<String>,
    pub mailboxes: usize,
    pub known_messages: usize,
    pub cached_messages: usize,
    pub pending_downloads: usize,
    pub pending_operations: usize,
    /// Complete-content bytes per mailbox name.
    pub mailbox_usage: Vec<(String, u64)>,
    /// Per-mailbox synchronization and message state.
    pub mailbox_details: Vec<MailboxHealth>,
}

/// Aggregate counters across all accounts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HealthTotals {
    pub accounts: usize,
    pub mailboxes: usize,
    pub known_messages: usize,
    pub cached_messages: usize,
    pub pending_downloads: usize,
    pub pending_operations: usize,
}

/// Database-backed health report. Storage byte usage is reported separately by
/// `measure_storage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    pub accounts: Vec<AccountHealth>,
    pub totals: HealthTotals,
}

impl Database {
    /// Build a health report without contacting upstream servers.
    pub async fn health_report(&self) -> Result<HealthReport> {
        let accounts = self.list_accounts().await?;
        let mut entries = Vec::with_capacity(accounts.len());
        let mut totals = HealthTotals::default();
        for account in accounts {
            let account_id = i64::try_from(account.id.get()).map_err(|_| {
                Error::InvalidData(format!("account id {} does not fit", account.id.get()))
            })?;
            let mailboxes = self.list_mailboxes(account.id).await?;
            let mut last_successful_sync = None;
            let mut last_attempted_sync = None;
            let mut last_error = None;
            let mut known_messages = 0;
            let mut cached_messages = 0;
            let mut mailbox_usage = Vec::with_capacity(mailboxes.len());
            let mut mailbox_details = Vec::with_capacity(mailboxes.len());
            for mailbox in &mailboxes {
                let checkpoint = self.load_mailbox_checkpoint(mailbox.id).await?;
                last_successful_sync =
                    max_option(last_successful_sync, checkpoint.last_successful_sync);
                last_attempted_sync =
                    max_option(last_attempted_sync, checkpoint.last_attempted_sync);
                if checkpoint.last_error.is_some() {
                    last_error = checkpoint.last_error.clone();
                }
                let mailbox_id = i64::try_from(mailbox.id.get()).map_err(|_| {
                    Error::InvalidData(format!("mailbox id {} does not fit", mailbox.id.get()))
                })?;
                let mailbox_known_messages = message::Entity::find()
                    .filter(message::Column::MailboxId.eq(mailbox_id))
                    .count(self.connection())
                    .await
                    .map_err(db_error)? as usize;
                let mailbox_cached_messages = message::Entity::find()
                    .filter(message::Column::MailboxId.eq(mailbox_id))
                    .filter(message::Column::ContentState.eq(COMPLETE_CONTENT_STATE))
                    .count(self.connection())
                    .await
                    .map_err(db_error)? as usize;
                known_messages += mailbox_known_messages;
                cached_messages += mailbox_cached_messages;
                let usage = message::Entity::find()
                    .filter(message::Column::MailboxId.eq(mailbox_id))
                    .filter(message::Column::ContentState.eq(COMPLETE_CONTENT_STATE))
                    .all(self.connection())
                    .await
                    .map_err(db_error)?
                    .into_iter()
                    .map(|message| message.size.max(0) as u64)
                    .sum();
                mailbox_usage.push((mailbox.remote_name.clone(), usage));
                mailbox_details.push(MailboxHealth {
                    id: mailbox.id.get(),
                    name: mailbox.remote_name.clone(),
                    status: mailbox.sync_state.status,
                    uidvalidity: mailbox.uidvalidity,
                    uidnext: mailbox.uidnext,
                    known_messages: mailbox_known_messages,
                    cached_messages: mailbox_cached_messages,
                    last_error: checkpoint.last_error.clone(),
                });
            }
            let pending_downloads = pending_operation::Entity::find()
                .filter(pending_operation::Column::AccountId.eq(account_id))
                .filter(pending_operation::Column::OperationType.eq("download_body"))
                .filter(pending_operation::Column::Status.eq("pending"))
                .count(self.connection())
                .await
                .map_err(db_error)? as usize;
            let pending_operations = pending_operation::Entity::find()
                .filter(pending_operation::Column::AccountId.eq(account_id))
                .filter(pending_operation::Column::OperationType.ne("download_body"))
                .filter(pending_operation::Column::Status.is_in([
                    "pending",
                    "retry",
                    "in_progress",
                ]))
                .count(self.connection())
                .await
                .map_err(db_error)? as usize;

            let entry = AccountHealth {
                account: account.id,
                name: account.name,
                status: account.status,
                last_successful_sync,
                last_attempted_sync,
                last_error,
                mailboxes: mailboxes.len(),
                known_messages,
                cached_messages,
                pending_downloads,
                pending_operations,
                mailbox_usage,
                mailbox_details,
            };
            totals.accounts += 1;
            totals.mailboxes += entry.mailboxes;
            totals.known_messages += entry.known_messages;
            totals.cached_messages += entry.cached_messages;
            totals.pending_downloads += entry.pending_downloads;
            totals.pending_operations += entry.pending_operations;
            entries.push(entry);
        }
        Ok(HealthReport {
            accounts: entries,
            totals,
        })
    }
}

fn max_option(left: Option<i64>, right: Option<i64>) -> Option<i64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
    use crate::mailbox::{Flags, MailboxId};
    use crate::upstream::{RemoteMailbox, RemoteMessageMetadata};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    async fn database() -> Database {
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-health-{}-{}.sqlite",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let database = Database::connect(&super::super::DatabaseConfig::sqlite(path).unwrap())
            .await
            .unwrap();
        database.run_migrations().await.unwrap();
        database
    }

    async fn account(database: &Database, name: &str) -> AccountId {
        let stored = database
            .sync_accounts(&[AccountConfig {
                name: name.to_string(),
                upstream: UpstreamConfig {
                    host: "imap.example.test".to_string(),
                    port: 993,
                    security: SecurityMode::Tls,
                    username: name.to_string(),
                },
                auth_reference: format!("{name}-password"),
                ..Default::default()
            }])
            .await
            .unwrap();
        AccountId::new(stored[0].id as u64)
    }

    async fn mailbox(database: &Database, account: AccountId, name: &str) -> MailboxId {
        database
            .upsert_mailbox(
                account,
                &RemoteMailbox {
                    remote_name: name.to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: Default::default(),
                    uidvalidity: Some(1),
                    uidnext: Some(10),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn report_counts_accounts_messages_downloads_and_operations() {
        let database = database().await;
        let work = account(&database, "work").await;
        let inbox = mailbox(&database, work, "INBOX").await;
        let mailbox_model = database
            .list_mailboxes(work)
            .await
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let first = database
            .upsert_message_metadata(
                &mailbox_model,
                &RemoteMessageMetadata {
                    uid: 1,
                    flags: Flags::default(),
                    internal_date: Some(1),
                    size: 4,
                    envelope: None,
                    headers: None,
                    mime: None,
                },
            )
            .await
            .unwrap();
        let _second = database
            .upsert_message_metadata(
                &mailbox_model,
                &RemoteMessageMetadata {
                    uid: 2,
                    flags: Flags::default(),
                    internal_date: Some(2),
                    size: 4,
                    envelope: None,
                    headers: None,
                    mime: None,
                },
            )
            .await
            .unwrap();
        database
            .enqueue_body_download(work, inbox, first.id)
            .await
            .unwrap();
        database
            .enqueue_mailbox_operation(
                work,
                inbox,
                None,
                "expunge",
                &serde_json::json!({"uids": [2]}),
            )
            .await
            .unwrap();
        let _personal = account(&database, "personal").await;

        let report = database.health_report().await.unwrap();
        assert_eq!(report.totals.accounts, 2);
        assert_eq!(report.totals.mailboxes, 1);
        assert_eq!(report.totals.known_messages, 2);
        assert_eq!(report.totals.cached_messages, 0);
        assert_eq!(report.totals.pending_downloads, 1);
        assert_eq!(report.totals.pending_operations, 1);
        assert_eq!(report.accounts[0].name, "personal");
        assert_eq!(report.accounts[1].name, "work");
        let work_report = &report.accounts[1];
        assert_eq!(work_report.mailbox_details.len(), 1);
        assert_eq!(work_report.mailbox_details[0].name, "INBOX");
        assert_eq!(work_report.mailbox_details[0].known_messages, 2);
        assert_eq!(work_report.mailbox_details[0].cached_messages, 0);
        assert_eq!(work_report.mailbox_details[0].uidvalidity, Some(1));
        database.close().await.unwrap();
    }

    #[test]
    fn max_option_handles_missing_values() {
        assert_eq!(max_option(None, None), None);
        assert_eq!(max_option(Some(1), None), Some(1));
        assert_eq!(max_option(None, Some(2)), Some(2));
        assert_eq!(max_option(Some(3), Some(2)), Some(3));
    }
}
