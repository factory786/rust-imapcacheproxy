use std::collections::HashSet;

use async_trait::async_trait;

use crate::error::Result;
use crate::mailbox::MessageId;

use super::{MessageStore, StorageReference};

pub const COMPLETE_CONTENT_STATE: &str = "complete";
pub const METADATA_ONLY_CONTENT_STATE: &str = "metadata_only";
pub const HEADERS_AVAILABLE_CONTENT_STATE: &str = "headers_available";
pub const CONTENT_EVICTED_STATE: &str = "content_evicted";

/// Message content state read from the metadata database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageContentRecord {
    pub id: MessageId,
    pub content_state: String,
    pub storage_reference: Option<StorageReference>,
}

/// Summary of a storage recovery pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    pub temporary_files_removed: usize,
    pub missing_files: usize,
    pub cleared_references: usize,
    pub inconsistent_records: usize,
    pub orphaned_files: usize,
}

/// Database operations needed by storage recovery.
#[async_trait]
pub trait ContentIndex: Send + Sync {
    async fn message_content_records(&self) -> Result<Vec<MessageContentRecord>>;

    async fn update_message_content(
        &self,
        id: MessageId,
        content_state: &str,
        storage_reference: Option<&StorageReference>,
    ) -> Result<()>;
}

/// Reconcile database content references with filesystem objects.
///
/// Missing files are marked metadata-only and their references are cleared.
/// Complete records without references are downgraded. References to existing
/// files are promoted to complete. Orphaned files are reported, not deleted.
pub async fn recover_storage(
    store: &dyn MessageStore,
    index: &dyn ContentIndex,
) -> Result<RecoveryReport> {
    let temporary_files_removed = store.cleanup_temporary_files()?;
    let records = index.message_content_records().await?;
    let files = store.list_references()?;
    let file_names: HashSet<&str> = files.iter().map(StorageReference::as_str).collect();
    let mut referenced = HashSet::new();
    let mut report = RecoveryReport {
        temporary_files_removed,
        ..RecoveryReport::default()
    };

    for record in &records {
        let file_exists = record
            .storage_reference
            .as_ref()
            .is_some_and(|reference| file_names.contains(reference.as_str()));
        if let Some(reference) = &record.storage_reference {
            referenced.insert(reference.as_str().to_string());
        }

        match (&record.storage_reference, file_exists) {
            (Some(reference), true) => {
                if record.content_state != COMPLETE_CONTENT_STATE {
                    index
                        .update_message_content(record.id, COMPLETE_CONTENT_STATE, Some(reference))
                        .await?;
                    report.inconsistent_records += 1;
                }
            }
            (Some(_), false) => {
                index
                    .update_message_content(record.id, METADATA_ONLY_CONTENT_STATE, None)
                    .await?;
                report.missing_files += 1;
                report.cleared_references += 1;
                report.inconsistent_records += 1;
            }
            (None, _) => {
                if record.content_state == COMPLETE_CONTENT_STATE {
                    index
                        .update_message_content(record.id, METADATA_ONLY_CONTENT_STATE, None)
                        .await?;
                    report.inconsistent_records += 1;
                }
            }
        }
    }

    report.orphaned_files = files
        .iter()
        .filter(|reference| !referenced.contains(reference.as_str()))
        .count();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use sea_orm::{ActiveModelTrait, EntityTrait, Set};

    use crate::database::entities::{account, mailbox, message};
    use crate::database::{Database, DatabaseConfig};
    use crate::storage::FilesystemMessageStore;

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-recovery-test-{}-{}",
                std::process::id(),
                nonce
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    async fn database(dir: &TestDir) -> Database {
        let config = DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
        let database = Database::connect(&config).await.unwrap();
        database.run_migrations().await.unwrap();
        database
    }

    async fn insert_message(
        database: &Database,
        uid: i64,
        content_state: &str,
        storage_reference: Option<&str>,
    ) -> message::Model {
        let account = account::ActiveModel {
            uuid: Set(uuid::Uuid::new_v4().simple().to_string()),
            local_name: Set(format!("work-{uid}")),
            upstream_host: Set("imap.example.com".to_string()),
            upstream_port: Set(993),
            username: Set("user@example.com".to_string()),
            auth_reference: Set("work-credentials".to_string()),
            tls_mode: Set("implicit".to_string()),
            tls_server_name: Set(None),
            allow_plaintext: Set(false),
            connection_limit: Set(1),
            backoff_seconds: Set(30),
            status: Set("unknown".to_string()),
            created_at: Set(0),
            updated_at: Set(0),
            ..Default::default()
        }
        .insert(database.connection())
        .await
        .unwrap();
        let mailbox = mailbox::ActiveModel {
            account_id: Set(account.id),
            remote_name: Set("INBOX".to_string()),
            attributes: Set("[]".to_string()),
            uidvalidity: Set(Some(1)),
            uidnext: Set(Some(1)),
            highest_modseq: Set(None),
            last_sync_at: Set(None),
            sync_status: Set("never_synced".to_string()),
            created_at: Set(0),
            updated_at: Set(0),
            ..Default::default()
        }
        .insert(database.connection())
        .await
        .unwrap();
        message::ActiveModel {
            mailbox_id: Set(mailbox.id),
            uidvalidity: Set(1),
            uid: Set(uid),
            message_id: Set(None),
            internal_date: Set(None),
            size: Set(0),
            flags: Set("[]".to_string()),
            envelope: Set(None),
            headers: Set(None),
            mime_structure: Set(None),
            content_state: Set(content_state.to_string()),
            storage_reference: Set(storage_reference.map(str::to_string)),
            last_sync_at: Set(None),
            last_access_at: Set(None),
            created_at: Set(0),
            updated_at: Set(0),
            ..Default::default()
        }
        .insert(database.connection())
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn recover_clears_missing_files_and_reports_orphans() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        let complete = insert_message(&database, 1, COMPLETE_CONTENT_STATE, Some("1.eml")).await;
        let missing = insert_message(&database, 2, COMPLETE_CONTENT_STATE, Some("2.eml")).await;
        insert_message(&database, 3, METADATA_ONLY_CONTENT_STATE, None).await;
        store.store(MessageId::new(1), b"complete").unwrap();
        store.store(MessageId::new(99), b"orphan").unwrap();
        fs::write(dir.0.join("messages/tmp/stale.tmp"), b"partial").unwrap();

        let report = recover_storage(&store, &database).await.unwrap();
        assert_eq!(report.temporary_files_removed, 1);
        assert_eq!(report.missing_files, 1);
        assert_eq!(report.cleared_references, 1);
        assert_eq!(report.inconsistent_records, 1);
        assert_eq!(report.orphaned_files, 1);

        let complete = message::Entity::find_by_id(complete.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(complete.content_state, COMPLETE_CONTENT_STATE);
        assert_eq!(complete.storage_reference.as_deref(), Some("1.eml"));

        let missing = message::Entity::find_by_id(missing.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(missing.content_state, METADATA_ONLY_CONTENT_STATE);
        assert_eq!(missing.storage_reference, None);
        assert!(store
            .load(&StorageReference::new("99.eml").unwrap())
            .unwrap()
            .is_some());

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn recover_downgrades_complete_without_reference() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        let message = insert_message(&database, 1, COMPLETE_CONTENT_STATE, None).await;

        let report = recover_storage(&store, &database).await.unwrap();
        assert_eq!(report.inconsistent_records, 1);
        let repaired = message::Entity::find_by_id(message.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(repaired.content_state, METADATA_ONLY_CONTENT_STATE);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn recover_promotes_reference_with_existing_file() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        let message =
            insert_message(&database, 1, METADATA_ONLY_CONTENT_STATE, Some("1.eml")).await;
        store.store(MessageId::new(1), b"complete").unwrap();

        let report = recover_storage(&store, &database).await.unwrap();
        assert_eq!(report.inconsistent_records, 1);
        let repaired = message::Entity::find_by_id(message.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(repaired.content_state, COMPLETE_CONTENT_STATE);
        assert_eq!(repaired.storage_reference.as_deref(), Some("1.eml"));

        database.close().await.unwrap();
    }
}
