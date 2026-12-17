use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use crate::config::PolicyRegistry;
use crate::error::Result;
use crate::mailbox::{AccountId, MessageId};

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
    pub account: AccountId,
    pub mailbox: String,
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
    evict_candidates(
        store,
        index,
        policy.storage_limit_bytes,
        |_| policy.content_retention,
        |_| None,
    )
    .await
}

/// Evict complete content using the effective policy for each mailbox.
///
/// The global storage limit remains global and may evict content from a
/// mailbox whose age-based retention is disabled.
pub async fn evict_content_with_policies(
    store: &dyn MessageStore,
    index: &dyn EvictionIndex,
    global: &RetentionPolicy,
    policies: &PolicyRegistry,
) -> Result<EvictionReport> {
    if !policies.has_limits() && global.storage_limit_bytes.is_none() {
        return Ok(EvictionReport::default());
    }
    evict_candidates(
        store,
        index,
        global.storage_limit_bytes,
        |candidate| {
            policies
                .policy_for(candidate.account, &candidate.mailbox)
                .content_retention
        },
        |candidate| {
            policies
                .policy_for(candidate.account, &candidate.mailbox)
                .storage_limit_bytes
        },
    )
    .await
}

async fn evict_candidates<F, G>(
    store: &dyn MessageStore,
    index: &dyn EvictionIndex,
    storage_limit_bytes: Option<u64>,
    retention_for: F,
    mailbox_limit_for: G,
) -> Result<EvictionReport>
where
    F: Fn(&EvictionCandidate) -> Option<Duration>,
    G: Fn(&EvictionCandidate) -> Option<u64>,
{
    let candidates = index.eviction_candidates().await?;
    let now = now_epoch();
    let mut selected: Vec<&EvictionCandidate> = Vec::new();
    let mut selected_ids = HashSet::new();

    for candidate in &candidates {
        let Some(retention) = retention_for(candidate) else {
            continue;
        };
        let cutoff = now.saturating_sub(i64::try_from(retention.as_secs()).unwrap_or(i64::MAX));
        let last_access = candidate.last_access_at.unwrap_or(candidate.created_at);
        if last_access <= cutoff && selected_ids.insert(candidate.id) {
            selected.push(candidate);
        }
    }

    let mut groups: HashMap<(AccountId, String), Vec<&EvictionCandidate>> = HashMap::new();
    for candidate in &candidates {
        groups
            .entry((candidate.account, candidate.mailbox.clone()))
            .or_default()
            .push(candidate);
    }
    for group in groups.values() {
        let Some(limit) = group
            .first()
            .and_then(|candidate| mailbox_limit_for(candidate))
        else {
            continue;
        };
        let mut total: u64 = group.iter().map(|candidate| candidate.size).sum();
        if total <= limit {
            continue;
        }
        let mut ordered = group.clone();
        ordered.sort_by_key(|candidate| candidate.last_access_at.unwrap_or(candidate.created_at));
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

    if let Some(limit) = storage_limit_bytes {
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

    use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

    use crate::config::{
        AccountConfig, MailboxPolicyConfig, PolicyRegistry, SecurityMode, UpstreamConfig,
    };
    use crate::database::entities::{account, mailbox, message};
    use crate::database::{Database, DatabaseConfig};
    use crate::storage::recovery::{
        COMPLETE_CONTENT_STATE, CONTENT_EVICTED_STATE, METADATA_ONLY_CONTENT_STATE,
    };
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

    async fn insert_policy_message(
        database: &Database,
        account_id: i64,
        mailbox_name: &str,
        uid: i64,
        size: i64,
        last_access_at: Option<i64>,
    ) -> message::Model {
        let mailbox = match mailbox::Entity::find()
            .filter(mailbox::Column::AccountId.eq(account_id))
            .filter(mailbox::Column::RemoteName.eq(mailbox_name))
            .one(database.connection())
            .await
            .unwrap()
        {
            Some(mailbox) => mailbox,
            None => mailbox::ActiveModel {
                account_id: Set(account_id),
                remote_name: Set(mailbox_name.to_string()),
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
            .unwrap(),
        };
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
            content_state: Set(COMPLETE_CONTENT_STATE.to_string()),
            storage_reference: Set(Some(format!("{uid}.eml"))),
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
    async fn per_mailbox_retention_can_disable_eviction() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = account::ActiveModel {
            uuid: Set(uuid::Uuid::new_v4().simple().to_string()),
            local_name: Set("work".to_string()),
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
        let inbox = insert_policy_message(&database, account.id, "INBOX", 1, 10, Some(0)).await;
        let archive = insert_policy_message(&database, account.id, "Archive", 2, 10, Some(0)).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        store
            .store(MessageId::new(inbox.id as u64), b"0123456789")
            .unwrap();
        store
            .store(MessageId::new(archive.id as u64), b"0123456789")
            .unwrap();

        let mut account_config = AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.com".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "user@example.com".to_string(),
            },
            auth_reference: "work-credentials".to_string(),
            ..AccountConfig::default()
        };
        account_config.retention.content_retention_days = Some(1);
        account_config.mailbox_policies = vec![MailboxPolicyConfig {
            name: "Archive".to_string(),
            content_retention_days: Some(0),
            ..Default::default()
        }];
        let registry = PolicyRegistry::from_account_configs(
            &[account_config],
            &[(
                "work".to_string(),
                crate::mailbox::AccountId::new(account.id as u64),
            )],
            None,
        )
        .unwrap();

        let report =
            evict_content_with_policies(&store, &database, &RetentionPolicy::default(), &registry)
                .await
                .unwrap();

        assert_eq!(report.evicted_messages, 1);
        let inbox_row = message::Entity::find_by_id(inbox.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        let archive_row = message::Entity::find_by_id(archive.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbox_row.content_state, CONTENT_EVICTED_STATE);
        assert_eq!(archive_row.content_state, COMPLETE_CONTENT_STATE);
        database.close().await.unwrap();
    }

    async fn policy_test_account(database: &Database) -> account::Model {
        account::ActiveModel {
            uuid: Set(uuid::Uuid::new_v4().simple().to_string()),
            local_name: Set("work".to_string()),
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
        .unwrap()
    }

    fn policy_registry(account_id: i64, limit: u64) -> PolicyRegistry {
        let mut account_config = AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.com".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "user@example.com".to_string(),
            },
            auth_reference: "work-credentials".to_string(),
            ..AccountConfig::default()
        };
        account_config.mailbox_policies = vec![MailboxPolicyConfig {
            name: "INBOX".to_string(),
            storage_limit_bytes: Some(limit),
            ..Default::default()
        }];
        PolicyRegistry::from_account_configs(
            &[account_config],
            &[(
                "work".to_string(),
                crate::mailbox::AccountId::new(account_id as u64),
            )],
            None,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn mailbox_storage_limit_evicts_only_that_mailbox() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = policy_test_account(&database).await;
        let oldest = insert_policy_message(&database, account.id, "INBOX", 1, 10, Some(10)).await;
        let newest = insert_policy_message(&database, account.id, "INBOX", 2, 10, Some(20)).await;
        let archive =
            insert_policy_message(&database, account.id, "Archive", 3, 10, Some(10)).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        for id in [oldest.id, newest.id, archive.id] {
            store
                .store(MessageId::new(id as u64), b"0123456789")
                .unwrap();
        }

        let report = evict_content_with_policies(
            &store,
            &database,
            &RetentionPolicy::default(),
            &policy_registry(account.id, 10),
        )
        .await
        .unwrap();

        assert_eq!(report.evicted_messages, 1);
        assert_eq!(report.bytes_freed, 10);
        let oldest_row = message::Entity::find_by_id(oldest.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        let newest_row = message::Entity::find_by_id(newest.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        let archive_row = message::Entity::find_by_id(archive.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(oldest_row.content_state, CONTENT_EVICTED_STATE);
        assert_eq!(newest_row.content_state, COMPLETE_CONTENT_STATE);
        assert_eq!(archive_row.content_state, COMPLETE_CONTENT_STATE);
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn zero_mailbox_storage_limit_disables_eviction() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = policy_test_account(&database).await;
        let first = insert_policy_message(&database, account.id, "INBOX", 1, 10, Some(10)).await;
        let second = insert_policy_message(&database, account.id, "INBOX", 2, 10, Some(20)).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        for id in [first.id, second.id] {
            store
                .store(MessageId::new(id as u64), b"0123456789")
                .unwrap();
        }

        let report = evict_content_with_policies(
            &store,
            &database,
            &RetentionPolicy::default(),
            &policy_registry(account.id, 0),
        )
        .await
        .unwrap();

        assert_eq!(report.evicted_messages, 0);
        database.close().await.unwrap();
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
