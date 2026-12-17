//! Replay of locally queued mailbox modifications against upstream IMAP.

use async_trait::async_trait;
use serde_json::Value;

use crate::database::MailboxOperation;
use crate::error::{Error, Result};
use crate::mailbox::{AccountId, FlagUpdateMode, Flags};
use crate::service::MailboxService;
use crate::upstream::{ImapUpstream, RemoteFlagUpdate};

/// Upstream operations needed to replay local modifications.
#[async_trait]
pub trait OperationApplier: Send {
    async fn select(&mut self, mailbox: &str) -> Result<()>;
    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<RemoteFlagUpdate>>;
    async fn store_flags(
        &mut self,
        uids: &[u32],
        mode: FlagUpdateMode,
        flags: &Flags,
    ) -> Result<()>;
    async fn copy(&mut self, uids: &[u32], destination: &str) -> Result<()>;
    async fn expunge(&mut self, uids: &[u32]) -> Result<()>;
    async fn append(
        &mut self,
        mailbox: &str,
        flags: &Flags,
        content: &[u8],
        message_id: Option<&str>,
    ) -> Result<Option<u32>>;
    async fn delete_mailbox(&mut self, name: &str) -> Result<()>;
    async fn rename_mailbox(&mut self, from: &str, to: &str) -> Result<()>;
}

/// Adapter from the concrete upstream client to the replay interface.
pub struct ImapOperationApplier<'a>(pub &'a mut ImapUpstream);

#[async_trait]
impl OperationApplier for ImapOperationApplier<'_> {
    async fn select(&mut self, mailbox: &str) -> Result<()> {
        self.0
            .select_mailbox_read_write(mailbox)
            .await
            .map(|_| ())
            .map_err(operation_error)
    }

    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<RemoteFlagUpdate>> {
        self.0.fetch_flags(uids).await.map_err(operation_error)
    }

    async fn store_flags(
        &mut self,
        uids: &[u32],
        mode: FlagUpdateMode,
        flags: &Flags,
    ) -> Result<()> {
        self.0
            .store_flags(uids, mode, flags)
            .await
            .map_err(operation_error)
    }

    async fn copy(&mut self, uids: &[u32], destination: &str) -> Result<()> {
        self.0
            .copy_messages(uids, destination)
            .await
            .map_err(operation_error)
    }

    async fn expunge(&mut self, uids: &[u32]) -> Result<()> {
        self.0
            .expunge_messages(Some(uids))
            .await
            .map_err(operation_error)
    }

    async fn append(
        &mut self,
        mailbox: &str,
        flags: &Flags,
        content: &[u8],
        message_id: Option<&str>,
    ) -> Result<Option<u32>> {
        self.0
            .append_message(mailbox, flags, content, message_id)
            .await
            .map_err(operation_error)
    }

    async fn delete_mailbox(&mut self, name: &str) -> Result<()> {
        self.0.delete_mailbox(name).await.map_err(operation_error)
    }

    async fn rename_mailbox(&mut self, from: &str, to: &str) -> Result<()> {
        self.0
            .rename_mailbox(from, to)
            .await
            .map_err(operation_error)
    }
}

/// An upstream command rejection cannot succeed by retrying the same operation.
fn operation_error(error: Error) -> Error {
    match error {
        Error::Protocol(message)
            if message.starts_with("upstream rejected the command")
                || message.starts_with("upstream rejected an append operation") =>
        {
            Error::Conflict(message)
        }
        other => other,
    }
}

/// Result counters for one replay pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OperationReplayReport {
    pub completed: usize,
    pub retried: usize,
    pub conflicts: usize,
    pub failed: usize,
}

/// Replay queued modifications in creation order.
pub async fn replay_pending_operations(
    service: &MailboxService,
    account: AccountId,
    applier: &mut dyn OperationApplier,
) -> Result<OperationReplayReport> {
    let operations = service.pending_mailbox_operations(account).await?;
    let mut report = OperationReplayReport::default();
    for operation in operations {
        let mailbox = match service.find_mailbox(operation.mailbox).await {
            Ok(mailbox) => mailbox,
            Err(Error::NotFound(_)) => {
                service
                    .fail_mailbox_operation(operation.id, "mailbox no longer exists")
                    .await?;
                report.failed += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        if mailbox.attributes.no_select && operation.operation_type != "delete_mailbox" {
            service
                .fail_mailbox_operation(operation.id, "mailbox is not selectable")
                .await?;
            report.failed += 1;
            continue;
        }
        if operation.operation_type != "delete_mailbox"
            && operation.operation_type != "rename_mailbox"
        {
            if let Err(error) = applier.select(&mailbox.remote_name).await {
                handle_replay_error(service, &mailbox, &operation, error, &mut report).await?;
                continue;
            }
        }
        let outcome = apply_operation(service, applier, &mailbox, &operation).await;
        match outcome {
            Ok(()) => {
                service.complete_mailbox_operation(operation.id).await?;
                if operation.operation_type == "delete_mailbox" {
                    service.finalize_mailbox_delete(mailbox.id).await?;
                }
                report.completed += 1;
            }
            Err(error) => {
                handle_replay_error(service, &mailbox, &operation, error, &mut report).await?;
            }
        }
    }
    Ok(report)
}

async fn apply_operation(
    service: &MailboxService,
    applier: &mut dyn OperationApplier,
    mailbox: &crate::mailbox::Mailbox,
    operation: &MailboxOperation,
) -> Result<()> {
    match operation.operation_type.as_str() {
        "set_flags" => {
            let uid = operation
                .data
                .get("uid")
                .and_then(Value::as_u64)
                .and_then(|uid| u32::try_from(uid).ok())
                .ok_or_else(|| Error::InvalidData("queued flag update has no UID".to_string()))?;
            let mode = parse_mode(&operation.data)?;
            let flags = parse_flags(operation.data.get("flags"))?;
            if let Some(base) = operation
                .data
                .get("base_flags")
                .and_then(|value| serde_json::from_value::<Flags>(value.clone()).ok())
            {
                let current = applier.fetch_flags(&[uid]).await?;
                let current = current
                    .into_iter()
                    .find(|update| update.uid == uid)
                    .ok_or_else(|| {
                        Error::NotFound(format!("upstream message UID {uid} is gone"))
                    })?;
                if !equivalent_flags(&base, &current.flags) {
                    return Err(Error::Unavailable(
                        "upstream flags changed since the local edit".to_string(),
                    ));
                }
            }
            applier.store_flags(&[uid], mode, &flags).await
        }
        "append" => {
            let message_id = operation.message.ok_or_else(|| {
                Error::InvalidData("queued append has no message reference".to_string())
            })?;
            let message = service.find_message_by_id(message_id).await?;
            let content = service.load_content(&message)?.ok_or_else(|| {
                Error::Unavailable("queued append content is no longer cached".to_string())
            })?;
            let flags = parse_flags(operation.data.get("flags"))?;
            let remote_uid = applier
                .append(
                    &mailbox.remote_name,
                    &flags,
                    &content,
                    message.message_id.as_deref(),
                )
                .await?;
            if let Some(uid) = remote_uid {
                service.reassign_message_uid(message_id, uid).await?;
            }
            Ok(())
        }
        "delete_mailbox" => applier.delete_mailbox(&mailbox.remote_name).await,
        "rename_mailbox" => {
            let old_name = operation
                .data
                .get("old_name")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::InvalidData("queued rename has no old name".to_string()))?;
            let new_name = operation
                .data
                .get("new_name")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::InvalidData("queued rename has no new name".to_string()))?;
            applier.rename_mailbox(old_name, new_name).await
        }
        "delete" => {
            let uids = parse_uids(&operation.data)?;
            let deleted = Flags {
                deleted: true,
                ..Flags::default()
            };
            applier
                .store_flags(&uids, FlagUpdateMode::Add, &deleted)
                .await?;
            applier.expunge(&uids).await
        }
        "expunge" => applier.expunge(&parse_uids(&operation.data)?).await,
        "copy" => {
            let destination = parse_destination(&operation.data)?;
            applier
                .copy(&parse_uids(&operation.data)?, destination)
                .await
        }
        "move" => {
            let uids = parse_uids(&operation.data)?;
            let destination = parse_destination(&operation.data)?;
            applier.copy(&uids, destination).await?;
            let deleted = Flags {
                deleted: true,
                ..Flags::default()
            };
            applier
                .store_flags(&uids, FlagUpdateMode::Add, &deleted)
                .await?;
            applier.expunge(&uids).await
        }
        other => Err(Error::Unsupported(format!("queued operation type {other}"))),
    }
}

async fn handle_replay_error(
    service: &MailboxService,
    mailbox: &crate::mailbox::Mailbox,
    operation: &MailboxOperation,
    error: Error,
    report: &mut OperationReplayReport,
) -> Result<()> {
    let message = error.to_string();
    match error {
        Error::Conflict(_) | Error::Unavailable(_) | Error::NotFound(_) => {
            service
                .conflict_mailbox_operation(operation.id, &message)
                .await?;
            restore_mailbox_after_failure(service, mailbox, operation).await?;
            report.conflicts += 1;
        }
        Error::Config(_) | Error::InvalidData(_) | Error::Unsupported(_) => {
            service
                .fail_mailbox_operation(operation.id, &message)
                .await?;
            restore_mailbox_after_failure(service, mailbox, operation).await?;
            report.failed += 1;
        }
        _ => {
            service
                .retry_mailbox_operation(operation.id, &message)
                .await?;
            report.retried += 1;
        }
    }
    Ok(())
}

async fn restore_mailbox_after_failure(
    service: &MailboxService,
    mailbox: &crate::mailbox::Mailbox,
    operation: &MailboxOperation,
) -> Result<()> {
    match operation.operation_type.as_str() {
        "delete_mailbox" => service.set_mailbox_sync_status(mailbox.id, "idle").await,
        "rename_mailbox" => {
            let old_name = operation
                .data
                .get("old_name")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::InvalidData("queued rename has no old name".to_string()))?;
            service.rename_mailbox_by_id(mailbox.id, old_name).await
        }
        _ => Ok(()),
    }
}

fn parse_mode(data: &Value) -> Result<FlagUpdateMode> {
    match data.get("mode").and_then(Value::as_str) {
        Some("add") => Ok(FlagUpdateMode::Add),
        Some("remove") => Ok(FlagUpdateMode::Remove),
        Some("replace") => Ok(FlagUpdateMode::Replace),
        other => Err(Error::InvalidData(format!(
            "invalid queued flag mode {other:?}"
        ))),
    }
}

fn parse_flags(value: Option<&Value>) -> Result<Flags> {
    value
        .cloned()
        .ok_or_else(|| Error::InvalidData("queued operation has no flags".to_string()))
        .and_then(|value| {
            serde_json::from_value(value)
                .map_err(|error| Error::InvalidData(format!("invalid queued flags: {error}")))
        })
}

fn parse_uids(data: &Value) -> Result<Vec<u32>> {
    let values = data
        .get("uids")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::InvalidData("queued operation has no UIDs".to_string()))?;
    values
        .iter()
        .map(|value| {
            value
                .as_u64()
                .and_then(|uid| u32::try_from(uid).ok())
                .ok_or_else(|| Error::InvalidData("invalid queued UID".to_string()))
        })
        .collect()
}

fn parse_destination(data: &Value) -> Result<&str> {
    data.get("destination")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::InvalidData("queued operation has no destination".to_string()))
}

fn equivalent_flags(left: &Flags, right: &Flags) -> bool {
    let mut left = left.clone();
    let mut right = right.clone();
    left.recent = false;
    right.recent = false;
    left == right
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use crate::database::{Database, DatabaseConfig};
    use crate::mailbox::Envelope;
    use crate::storage::{FilesystemMessageStore, MessageStore};

    use super::*;

    #[derive(Default)]
    struct FakeApplier {
        selected: Vec<String>,
        stored: Vec<(Vec<u32>, FlagUpdateMode, Flags)>,
        copied: Vec<(Vec<u32>, String)>,
        expunged: Vec<Vec<u32>>,
        flags: Vec<RemoteFlagUpdate>,
        appended: Vec<(String, Flags, Vec<u8>, Option<String>)>,
        append_uid: Option<u32>,
        deleted_mailboxes: Vec<String>,
        renamed_mailboxes: Vec<(String, String)>,
        failures: Mutex<VecDeque<Error>>,
    }

    #[async_trait]
    impl OperationApplier for FakeApplier {
        async fn select(&mut self, mailbox: &str) -> Result<()> {
            self.selected.push(mailbox.to_string());
            self.next_failure()
        }

        async fn fetch_flags(&mut self, _uids: &[u32]) -> Result<Vec<RemoteFlagUpdate>> {
            self.next_failure()?;
            Ok(self.flags.clone())
        }

        async fn store_flags(
            &mut self,
            uids: &[u32],
            mode: FlagUpdateMode,
            flags: &Flags,
        ) -> Result<()> {
            self.next_failure()?;
            self.stored.push((uids.to_vec(), mode, flags.clone()));
            Ok(())
        }

        async fn copy(&mut self, uids: &[u32], destination: &str) -> Result<()> {
            self.next_failure()?;
            self.copied.push((uids.to_vec(), destination.to_string()));
            Ok(())
        }

        async fn expunge(&mut self, uids: &[u32]) -> Result<()> {
            self.next_failure()?;
            self.expunged.push(uids.to_vec());
            Ok(())
        }

        async fn append(
            &mut self,
            mailbox: &str,
            flags: &Flags,
            content: &[u8],
            message_id: Option<&str>,
        ) -> Result<Option<u32>> {
            self.next_failure()?;
            self.appended.push((
                mailbox.to_string(),
                flags.clone(),
                content.to_vec(),
                message_id.map(str::to_string),
            ));
            Ok(self.append_uid)
        }

        async fn delete_mailbox(&mut self, name: &str) -> Result<()> {
            self.next_failure()?;
            self.deleted_mailboxes.push(name.to_string());
            Ok(())
        }

        async fn rename_mailbox(&mut self, from: &str, to: &str) -> Result<()> {
            self.next_failure()?;
            self.renamed_mailboxes
                .push((from.to_string(), to.to_string()));
            Ok(())
        }
    }

    impl FakeApplier {
        fn next_failure(&self) -> Result<()> {
            self.failures
                .lock()
                .unwrap()
                .pop_front()
                .map_or(Ok(()), Err)
        }
    }

    async fn database() -> (
        Arc<Database>,
        MailboxService,
        AccountId,
        crate::mailbox::MailboxId,
    ) {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-operations-{}-{}.sqlite",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let database = Database::connect(&DatabaseConfig::sqlite(&path).unwrap())
            .await
            .unwrap();
        database.run_migrations().await.unwrap();
        let account = database
            .sync_accounts(&[crate::config::AccountConfig {
                name: "work".to_string(),
                upstream: crate::config::UpstreamConfig {
                    host: "imap.example.test".to_string(),
                    port: 993,
                    security: crate::config::SecurityMode::Tls,
                    username: "alice".to_string(),
                },
                auth_reference: "WORK_PASSWORD".to_string(),
                local_users: vec!["alice".to_string()],
                ..Default::default()
            }])
            .await
            .unwrap()[0]
            .id;
        let mailbox = database
            .upsert_mailbox(
                AccountId::new(account as u64),
                &crate::upstream::RemoteMailbox {
                    remote_name: "INBOX".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: Default::default(),
                    uidvalidity: Some(1),
                    uidnext: Some(10),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap();
        let database = Arc::new(database);
        let content_dir = path.with_extension("content");
        let store: Arc<dyn MessageStore> =
            Arc::new(FilesystemMessageStore::open(content_dir).unwrap());
        let service = MailboxService::new(Arc::clone(&database), store);
        (
            database,
            service,
            AccountId::new(account as u64),
            mailbox.id,
        )
    }

    #[tokio::test]
    async fn flag_operation_is_replayed_and_completed() {
        let (database, service, account, mailbox) = database().await;
        let base = Flags::default();
        database
            .enqueue_mailbox_operation(
                account,
                mailbox,
                None,
                "set_flags",
                &json!({
                    "uid": 4,
                    "mode": "add",
                    "flags": {"seen": true, "keywords": []},
                    "base_flags": base,
                }),
            )
            .await
            .unwrap();
        let mut applier = FakeApplier {
            flags: vec![RemoteFlagUpdate {
                uid: 4,
                flags: Flags::default(),
            }],
            ..FakeApplier::default()
        };
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.completed, 1);
        assert_eq!(applier.selected, vec!["INBOX"]);
        assert_eq!(applier.stored.len(), 1);
        assert!(applier.stored[0].2.seen);
        assert!(database
            .pending_mailbox_operations(account)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn changed_upstream_flags_become_a_persistent_conflict() {
        let (database, service, account, mailbox) = database().await;
        database
            .enqueue_mailbox_operation(
                account,
                mailbox,
                None,
                "set_flags",
                &json!({
                    "uid": 4,
                    "mode": "add",
                    "flags": {"flagged": true, "keywords": []},
                    "base_flags": {"seen": false, "keywords": []},
                }),
            )
            .await
            .unwrap();
        let mut applier = FakeApplier {
            flags: vec![RemoteFlagUpdate {
                uid: 4,
                flags: Flags {
                    seen: true,
                    ..Flags::default()
                },
            }],
            ..FakeApplier::default()
        };
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.conflicts, 1);
        assert!(applier.stored.is_empty());
        assert!(database
            .pending_mailbox_operations(account)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn transient_failure_is_retried_and_remains_queued() {
        let (database, service, account, mailbox) = database().await;
        database
            .enqueue_mailbox_operation(
                account,
                mailbox,
                None,
                "copy",
                &json!({"uids": [2], "destination": "Archive"}),
            )
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        applier
            .failures
            .lock()
            .unwrap()
            .push_back(Error::Network("connection reset".to_string()));
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.retried, 1);
        let pending = database.pending_mailbox_operations(account).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].status, "retry");
        assert_eq!(pending[0].retry_count, 1);
    }

    #[tokio::test]
    async fn move_replays_copy_store_and_expunge() {
        let (database, service, account, mailbox) = database().await;
        database
            .enqueue_mailbox_operation(
                account,
                mailbox,
                None,
                "move",
                &json!({"uids": [7], "destination": "Archive"}),
            )
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.completed, 1);
        assert_eq!(applier.copied, vec![(vec![7], "Archive".to_string())]);
        assert_eq!(applier.expunged, vec![vec![7]]);
        assert_eq!(applier.stored.len(), 1);
        assert!(applier.stored[0].2.deleted);
    }
    #[tokio::test]
    async fn append_operation_replays_content_and_adopts_uid() {
        let (database, service, account, _mailbox) = database().await;
        let content = b"From: alice@example.com\r\nTo: bob@example.com\r\nMessage-ID: <append-test@example.com>\r\nSubject: hi\r\n\r\nbody\r\n";
        let message = service
            .append_local_message(
                &[account],
                "work/INBOX",
                Flags {
                    seen: true,
                    ..Flags::default()
                },
                None,
                content,
            )
            .await
            .unwrap();
        assert_eq!(
            database.pending_mailbox_operations(account).await.unwrap()[0].operation_type,
            "append"
        );
        let mut applier = FakeApplier {
            append_uid: Some(42),
            ..FakeApplier::default()
        };
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.completed, 1);
        assert_eq!(applier.appended.len(), 1);
        assert_eq!(applier.appended[0].0, "INBOX");
        assert!(applier.appended[0].1.seen);
        assert_eq!(
            applier.appended[0].3.as_deref(),
            Some("<append-test@example.com>")
        );
        let stored = service.find_message_by_id(message.id).await.unwrap();
        assert_eq!(stored.identity.uid(), 42);
        assert!(database
            .pending_mailbox_operations(account)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn append_without_uid_is_reconciled_by_sync_metadata() {
        let (_database, service, account, _mailbox) = database().await;
        let content = b"From: alice@example.com\r\nTo: bob@example.com\r\nMessage-ID: <no-uidplus@example.com>\r\nSubject: hi\r\n\r\nbody\r\n";
        let message = service
            .append_local_message(&[account], "work/INBOX", Flags::default(), None, content)
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.completed, 1);
        let mailbox = service
            .find_mailbox(message.identity.mailbox())
            .await
            .unwrap();
        let reconciled = service
            .reconcile_pending_append(
                &mailbox,
                &crate::upstream::RemoteMessageMetadata {
                    uid: 77,
                    flags: Flags::default(),
                    internal_date: Some(1),
                    size: content.len() as u64,
                    envelope: Some(Envelope {
                        message_id: Some("<no-uidplus@example.com>".to_string()),
                        ..Envelope::default()
                    }),
                    headers: None,
                    mime: None,
                },
            )
            .await
            .unwrap()
            .expect("pending append should match");
        assert_eq!(reconciled.identity.uid(), 77);
    }

    #[tokio::test]
    async fn delete_mailbox_operation_replays_and_removes_local_mailbox() {
        let (database, service, account, mailbox) = database().await;
        database
            .set_mailbox_sync_status(mailbox, "pending_delete")
            .await
            .unwrap();
        database
            .enqueue_mailbox_operation(
                account,
                mailbox,
                None,
                "delete_mailbox",
                &json!({"name": "INBOX"}),
            )
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.completed, 1);
        assert_eq!(applier.deleted_mailboxes, vec!["INBOX"]);
        assert!(service.find_mailbox(mailbox).await.is_err());
    }

    #[tokio::test]
    async fn rename_mailbox_operation_replays_upstream() {
        let (database, service, account, mailbox) = database().await;
        database.rename_mailbox(mailbox, "Archive").await.unwrap();
        database
            .enqueue_mailbox_operation(
                account,
                mailbox,
                None,
                "rename_mailbox",
                &json!({"old_name": "INBOX", "new_name": "Archive"}),
            )
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.completed, 1);
        assert_eq!(
            applier.renamed_mailboxes,
            vec![("INBOX".to_string(), "Archive".to_string())]
        );
    }

    #[tokio::test]
    async fn failed_upstream_rename_restores_the_local_name() {
        let (database, service, account, mailbox) = database().await;
        database.rename_mailbox(mailbox, "Archive").await.unwrap();
        database
            .enqueue_mailbox_operation(
                account,
                mailbox,
                None,
                "rename_mailbox",
                &json!({"old_name": "INBOX", "new_name": "Archive"}),
            )
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        applier.failures.lock().unwrap().push_back(Error::Conflict(
            "upstream rejected the command: rename failed".to_string(),
        ));
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.conflicts, 1);
        assert_eq!(
            service.find_mailbox(mailbox).await.unwrap().remote_name,
            "INBOX"
        );
    }

    #[tokio::test]
    async fn failed_upstream_delete_becomes_a_persistent_conflict() {
        let (database, service, account, mailbox) = database().await;
        database
            .enqueue_mailbox_operation(account, mailbox, None, "delete", &json!({"uids": [2]}))
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        applier.failures.lock().unwrap().push_back(Error::Conflict(
            "upstream rejected the command: delete failed".to_string(),
        ));
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.conflicts, 1);
        assert!(database
            .pending_mailbox_operations(account)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn upstream_delete_marks_and_expunges_messages() {
        let (database, service, account, mailbox) = database().await;
        database
            .enqueue_mailbox_operation(account, mailbox, None, "delete", &json!({"uids": [2, 3]}))
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.completed, 1);
        assert_eq!(applier.expunged, vec![vec![2, 3]]);
        assert!(applier
            .stored
            .iter()
            .any(|(uids, mode, flags)| uids == &vec![2, 3]
                && *mode == FlagUpdateMode::Add
                && flags.deleted));
    }

    #[tokio::test]
    async fn upstream_rejection_becomes_a_persistent_conflict() {
        let (database, service, account, mailbox) = database().await;
        database
            .enqueue_mailbox_operation(
                account,
                mailbox,
                None,
                "copy",
                &json!({"uids": [2], "destination": "Archive"}),
            )
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        applier.failures.lock().unwrap().push_back(Error::Conflict(
            "upstream rejected the command: destination does not exist".to_string(),
        ));
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.conflicts, 1);
        assert_eq!(report.retried, 0);
        assert!(database
            .pending_mailbox_operations(account)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn missing_upstream_message_becomes_a_conflict() {
        let (database, service, account, mailbox) = database().await;
        database
            .enqueue_mailbox_operation(
                account,
                mailbox,
                None,
                "set_flags",
                &json!({
                    "uid": 9,
                    "mode": "add",
                    "flags": {"seen": true, "keywords": []},
                    "base_flags": {"seen": false, "keywords": []},
                }),
            )
            .await
            .unwrap();
        let mut applier = FakeApplier::default();
        let report = replay_pending_operations(&service, account, &mut applier)
            .await
            .unwrap();
        assert_eq!(report.conflicts, 1);
        assert_eq!(report.retried, 0);
        assert!(applier.stored.is_empty());
    }

    #[test]
    fn protocol_rejections_are_mapped_to_conflicts() {
        let error = operation_error(Error::Protocol(
            "upstream rejected the command: no such mailbox".to_string(),
        ));
        assert!(matches!(error, Error::Conflict(_)));

        let error = operation_error(Error::Protocol(
            "invalid upstream response: truncated".to_string(),
        ));
        assert!(matches!(error, Error::Protocol(_)));

        let error = operation_error(Error::Network("offline".to_string()));
        assert!(matches!(error, Error::Network(_)));
    }
}
