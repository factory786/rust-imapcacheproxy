use std::collections::HashSet;

use async_trait::async_trait;

use crate::error::Result;

use super::recovery::{
    ContentIndex, COMPLETE_CONTENT_STATE, HEADERS_AVAILABLE_CONTENT_STATE,
    METADATA_ONLY_CONTENT_STATE,
};
use super::{MessageStore, StorageReference};

/// Persistent storage usage snapshot.
#[async_trait]
pub trait UsageSnapshotStore: Send + Sync {
    async fn load_usage_total(&self) -> Result<Option<u64>>;
    async fn save_usage_total(&self, total_bytes: u64) -> Result<()>;
}

/// Current storage usage and content availability counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageUsageReport {
    pub total_bytes: u64,
    pub complete_messages: usize,
    pub partial_messages: usize,
    pub metadata_only_messages: usize,
    pub available_messages: usize,
    pub unavailable_messages: usize,
    pub missing_files: usize,
    pub orphaned_files: usize,
    pub growth_bytes: Option<i64>,
}

/// Measure storage usage and persist a snapshot for growth reporting.
pub async fn measure_storage(
    store: &dyn MessageStore,
    index: &dyn ContentIndex,
    snapshots: &dyn UsageSnapshotStore,
) -> Result<StorageUsageReport> {
    let records = index.message_content_records().await?;
    let files = store.list_references()?;
    let file_names: HashSet<&str> = files.iter().map(StorageReference::as_str).collect();
    let mut referenced = HashSet::new();
    let mut total_bytes = 0u64;
    for reference in &files {
        if let Some(size) = store.content_size(reference)? {
            total_bytes = total_bytes.saturating_add(size);
        }
    }

    let mut complete_messages = 0;
    let mut partial_messages = 0;
    let mut metadata_only_messages = 0;
    let mut missing_files = 0;
    for record in &records {
        let file_exists = record
            .storage_reference
            .as_ref()
            .is_some_and(|reference| file_names.contains(reference.as_str()));
        if let Some(reference) = &record.storage_reference {
            referenced.insert(reference.as_str().to_string());
        }

        match record.content_state.as_str() {
            COMPLETE_CONTENT_STATE if file_exists => complete_messages += 1,
            HEADERS_AVAILABLE_CONTENT_STATE if file_exists => partial_messages += 1,
            METADATA_ONLY_CONTENT_STATE => metadata_only_messages += 1,
            COMPLETE_CONTENT_STATE | HEADERS_AVAILABLE_CONTENT_STATE => missing_files += 1,
            _ => {}
        }
    }

    let available_messages = complete_messages + partial_messages;
    let unavailable_messages = records.len().saturating_sub(available_messages);
    let orphaned_files = files
        .iter()
        .filter(|reference| !referenced.contains(reference.as_str()))
        .count();
    let previous_total = snapshots.load_usage_total().await?;
    snapshots.save_usage_total(total_bytes).await?;

    Ok(StorageUsageReport {
        total_bytes,
        complete_messages,
        partial_messages,
        metadata_only_messages,
        available_messages,
        unavailable_messages,
        missing_files,
        orphaned_files,
        growth_bytes: previous_total.map(|previous| signed_delta(total_bytes, previous)),
    })
}

fn signed_delta(current: u64, previous: u64) -> i64 {
    let current = i64::try_from(current).unwrap_or(i64::MAX);
    let previous = i64::try_from(previous).unwrap_or(i64::MAX);
    current.saturating_sub(previous)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use sea_orm::{ActiveModelTrait, Set};

    use crate::mailbox::MessageId;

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
                "imapcacheproxy-usage-test-{}-{}",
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
    async fn usage_counts_content_and_tracks_growth() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        insert_message(&database, 1, COMPLETE_CONTENT_STATE, Some("1.eml")).await;
        insert_message(&database, 2, HEADERS_AVAILABLE_CONTENT_STATE, Some("2.eml")).await;
        insert_message(&database, 3, METADATA_ONLY_CONTENT_STATE, None).await;
        insert_message(&database, 4, COMPLETE_CONTENT_STATE, Some("4.eml")).await;
        store.store(MessageId::new(1), b"0123456789").unwrap();
        store.store(MessageId::new(2), b"abcde").unwrap();
        store.store(MessageId::new(99), b"orphan!").unwrap();

        let report = measure_storage(&store, &database, &database).await.unwrap();
        assert_eq!(report.total_bytes, 22);
        assert_eq!(report.complete_messages, 1);
        assert_eq!(report.partial_messages, 1);
        assert_eq!(report.metadata_only_messages, 1);
        assert_eq!(report.available_messages, 2);
        assert_eq!(report.unavailable_messages, 2);
        assert_eq!(report.missing_files, 1);
        assert_eq!(report.orphaned_files, 1);
        assert_eq!(report.growth_bytes, None);

        let second = measure_storage(&store, &database, &database).await.unwrap();
        assert_eq!(second.total_bytes, 22);
        assert_eq!(second.growth_bytes, Some(0));

        store.store(MessageId::new(100), b"xyz").unwrap();
        let third = measure_storage(&store, &database, &database).await.unwrap();
        assert_eq!(third.total_bytes, 25);
        assert_eq!(third.growth_bytes, Some(3));
        assert_eq!(third.orphaned_files, 2);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn usage_snapshot_survives_database_reopen() {
        let dir = TestDir::new();
        let path = dir.0.join("metadata.db");
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        store.store(MessageId::new(1), b"content").unwrap();

        {
            let config = DatabaseConfig::sqlite(&path).unwrap();
            let database = Database::connect(&config).await.unwrap();
            database.run_migrations().await.unwrap();
            let report = measure_storage(&store, &database, &database).await.unwrap();
            assert_eq!(report.total_bytes, 7);
            assert_eq!(report.growth_bytes, None);
            database.close().await.unwrap();
        }

        let config = DatabaseConfig::sqlite(&path).unwrap();
        let database = Database::connect(&config).await.unwrap();
        let report = measure_storage(&store, &database, &database).await.unwrap();
        assert_eq!(report.total_bytes, 7);
        assert_eq!(report.growth_bytes, Some(0));
        database.close().await.unwrap();
    }
}
