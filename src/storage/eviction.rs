use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use crate::error::Result;
use crate::mailbox::MessageId;

use super::{MessageStore, StorageReference};

/// Retention policy. All limits are disabled by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetentionPolicy {
    pub content_retention: Option<Duration>,
    pub storage_limit_bytes: Option<u64>,
}

/// Complete content eligible for eviction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvictionCandidate {
    pub id: MessageId,
    pub storage_reference: StorageReference,
    pub size: u64,
    pub last_access_at: Option<i64>,
    pub created_at: i64,
}

/// Database operations needed by eviction.
#[async_trait]
pub trait EvictionIndex: Send + Sync {
    async fn eviction_candidates(&self) -> Result<Vec<EvictionCandidate>>;
    async fn mark_content_evicted(&self, id: MessageId) -> Result<()>;
}

/// Result of one eviction pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvictionReport {
    pub evicted_messages: usize,
    pub bytes_freed: u64,
}

/// Evict complete content according to the policy while preserving metadata.
pub async fn evict_content(
    store: &dyn MessageStore,
    index: &dyn EvictionIndex,
    policy: &RetentionPolicy,
) -> Result<EvictionReport> {
    if policy.content_retention.is_none() && policy.storage_limit_bytes.is_none() {
        return Ok(EvictionReport::default());
    }

    let candidates = index.eviction_candidates().await?;
    let now = now_epoch();
    let mut selected: Vec<&EvictionCandidate> = Vec::new();
    let mut selected_ids = HashSet::new();

    if let Some(retention) = policy.content_retention {
        let cutoff = now.saturating_sub(i64::try_from(retention.as_secs()).unwrap_or(i64::MAX));
        for candidate in &candidates {
            let last_access = candidate.last_access_at.unwrap_or(candidate.created_at);
            if last_access <= cutoff && selected_ids.insert(candidate.id) {
                selected.push(candidate);
            }
        }
    }

    if let Some(limit) = policy.storage_limit_bytes {
        let mut total: u64 = candidates.iter().map(|candidate| candidate.size).sum();
        for candidate in &selected {
            total = total.saturating_sub(candidate.size);
        }
        if total > limit {
            let mut ordered: Vec<&EvictionCandidate> = candidates.iter().collect();
            ordered
                .sort_by_key(|candidate| candidate.last_access_at.unwrap_or(candidate.created_at));
            for candidate in ordered {
                if total <= limit {
                    break;
                }
                if selected_ids.insert(candidate.id) {
                    total = total.saturating_sub(candidate.size);
                    selected.push(candidate);
                }
            }
        }
    }

    let mut report = EvictionReport::default();
    for candidate in selected {
        index.mark_content_evicted(candidate.id).await?;
        store.remove(&candidate.storage_reference)?;
        report.evicted_messages += 1;
        report.bytes_freed = report.bytes_freed.saturating_add(candidate.size);
    }
    Ok(report)
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use sea_orm::{ActiveModelTrait, EntityTrait, Set};

    use crate::database::entities::{account, mailbox, message};
    use crate::database::{Database, DatabaseConfig};
    use crate::storage::recovery::{COMPLETE_CONTENT_STATE, METADATA_ONLY_CONTENT_STATE};
    use crate::storage::FilesystemMessageStore;

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-eviction-test-{}-{}",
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
        size: i64,
        last_access_at: Option<i64>,
    ) -> message::Model {
        let account = account::ActiveModel {
            local_name: Set(format!("work-{uid}")),
            upstream_host: Set("imap.example.com".to_string()),
            upstream_port: Set(993),
            username: Set("user@example.com".to_string()),
            auth_reference: Set("work-credentials".to_string()),
            tls_mode: Set("implicit".to_string()),
            tls_server_name: Set(None),
            allow_plaintext: Set(false),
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
            size: Set(size),
            flags: Set("[]".to_string()),
            envelope: Set(None),
            headers: Set(None),
            mime_structure: Set(None),
            content_state: Set(content_state.to_string()),
            storage_reference: Set(storage_reference.map(str::to_string)),
            last_sync_at: Set(None),
            last_access_at: Set(last_access_at),
            created_at: Set(0),
            updated_at: Set(0),
            ..Default::default()
        }
        .insert(database.connection())
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn eviction_is_disabled_by_default() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        let stored = insert_message(
            &database,
            1,
            COMPLETE_CONTENT_STATE,
            Some("1.eml"),
            10,
            Some(0),
        )
        .await;
        store.store(MessageId::new(1), b"0123456789").unwrap();

        let report = evict_content(&store, &database, &RetentionPolicy::default())
            .await
            .unwrap();
        assert_eq!(report, EvictionReport::default());
        let row = message::Entity::find_by_id(stored.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.content_state, COMPLETE_CONTENT_STATE);
        assert!(store
            .load(&StorageReference::new("1.eml").unwrap())
            .unwrap()
            .is_some());

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn time_based_eviction_preserves_metadata() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        let stored = insert_message(
            &database,
            1,
            COMPLETE_CONTENT_STATE,
            Some("1.eml"),
            10,
            Some(0),
        )
        .await;
        let metadata =
            insert_message(&database, 2, METADATA_ONLY_CONTENT_STATE, None, 0, None).await;
        store.store(MessageId::new(1), b"0123456789").unwrap();

        let policy = RetentionPolicy {
            content_retention: Some(Duration::from_secs(1)),
            storage_limit_bytes: None,
        };
        let report = evict_content(&store, &database, &policy).await.unwrap();
        assert_eq!(report.evicted_messages, 1);
        assert_eq!(report.bytes_freed, 10);

        let row = message::Entity::find_by_id(stored.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.content_state, super::super::CONTENT_EVICTED_STATE);
        assert_eq!(row.storage_reference, None);
        assert!(store
            .load(&StorageReference::new("1.eml").unwrap())
            .unwrap()
            .is_none());
        let metadata = message::Entity::find_by_id(metadata.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(metadata.content_state, METADATA_ONLY_CONTENT_STATE);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn storage_limit_evicts_oldest_content() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        let oldest = insert_message(
            &database,
            1,
            COMPLETE_CONTENT_STATE,
            Some("1.eml"),
            20,
            Some(10),
        )
        .await;
        let newest = insert_message(
            &database,
            2,
            COMPLETE_CONTENT_STATE,
            Some("2.eml"),
            10,
            Some(20),
        )
        .await;
        store
            .store(MessageId::new(1), b"01234567890123456789")
            .unwrap();
        store.store(MessageId::new(2), b"0123456789").unwrap();

        let policy = RetentionPolicy {
            content_retention: None,
            storage_limit_bytes: Some(15),
        };
        let report = evict_content(&store, &database, &policy).await.unwrap();
        assert_eq!(report.evicted_messages, 1);
        assert_eq!(report.bytes_freed, 20);

        let oldest = message::Entity::find_by_id(oldest.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(oldest.content_state, super::super::CONTENT_EVICTED_STATE);
        let newest = message::Entity::find_by_id(newest.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(newest.content_state, COMPLETE_CONTENT_STATE);
        assert!(store
            .load(&StorageReference::new("2.eml").unwrap())
            .unwrap()
            .is_some());

        database.close().await.unwrap();
    }
}
