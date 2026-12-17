use async_trait::async_trait;

use crate::error::{Error, Result};
use crate::mailbox::MessageId;

use super::{MessageStore, StorageReference};

/// Persists the database availability state for published message content.
#[async_trait]
pub trait ContentStateWriter: Send + Sync {
    async fn mark_content_available(
        &self,
        id: MessageId,
        reference: &StorageReference,
        content: &[u8],
    ) -> Result<()>;
}

/// Publish content atomically, then update database availability.
///
/// The database is updated only after the filesystem publication succeeds.
/// A database failure leaves content unreferenced for storage recovery rather
/// than reporting a successful download.
pub async fn publish_message(
    store: &dyn MessageStore,
    state: &dyn ContentStateWriter,
    id: MessageId,
    content: &[u8],
) -> Result<StorageReference> {
    if content.is_empty() {
        return Err(Error::InvalidData(
            "message content must not be empty".to_string(),
        ));
    }

    let reference = store.store(id, content)?;
    state
        .mark_content_available(id, &reference, content)
        .await?;
    Ok(reference)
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
                "imapcacheproxy-publish-test-{}-{}",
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

    async fn open_database(dir: &TestDir) -> Database {
        let config = DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
        let database = Database::connect(&config).await.unwrap();
        database.run_migrations().await.unwrap();
        database
    }

    async fn insert_message(database: &Database) -> message::Model {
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
            uid: Set(10),
            message_id: Set(None),
            internal_date: Set(None),
            size: Set(0),
            flags: Set("[]".to_string()),
            envelope: Set(None),
            headers: Set(None),
            mime_structure: Set(None),
            content_state: Set("metadata_only".to_string()),
            storage_reference: Set(None),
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
    async fn publish_updates_database_after_store() {
        let dir = TestDir::new();
        let database = open_database(&dir).await;
        let stored = insert_message(&database).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        let content = b"Subject: test\r\n\r\nbody".to_vec();

        let reference = publish_message(
            &store,
            &database,
            MessageId::new(stored.id as u64),
            &content,
        )
        .await
        .unwrap();

        let reloaded = message::Entity::find_by_id(stored.id)
            .one(database.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reloaded.content_state, "complete");
        assert_eq!(
            reloaded.storage_reference.as_deref(),
            Some(reference.as_str())
        );
        assert_eq!(store.load(&reference).unwrap(), Some(content));

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn large_published_message_survives_database_and_store_reopen() {
        let dir = TestDir::new();
        let database = open_database(&dir).await;
        let stored = insert_message(&database).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        let content = vec![b'x'; 5 * 1024 * 1024];

        let reference = publish_message(
            &store,
            &database,
            MessageId::new(stored.id as u64),
            &content,
        )
        .await
        .unwrap();
        database.close().await.unwrap();

        let reopened = open_database(&dir).await;
        let reloaded = message::Entity::find_by_id(stored.id)
            .one(reopened.connection())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reloaded.content_state, "complete");
        assert_eq!(
            reloaded.storage_reference.as_deref(),
            Some(reference.as_str())
        );
        let reopened_store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
        assert_eq!(
            reopened_store
                .load(&reference)
                .unwrap()
                .map(|bytes| bytes.len()),
            Some(content.len())
        );
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn publish_missing_message_returns_not_found() {
        let dir = TestDir::new();
        let database = open_database(&dir).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();

        let result = publish_message(
            &store,
            &database,
            MessageId::new(9999),
            b"Subject: test\r\n\r\nbody",
        )
        .await;
        assert!(matches!(result, Err(Error::NotFound(_))));

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn publish_rejects_empty_content() {
        let dir = TestDir::new();
        let database = open_database(&dir).await;
        let stored = insert_message(&database).await;
        let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();

        let result =
            publish_message(&store, &database, MessageId::new(stored.id as u64), b"").await;
        assert!(matches!(result, Err(Error::InvalidData(_))));
        assert_eq!(
            message::Entity::find_by_id(stored.id)
                .one(database.connection())
                .await
                .unwrap()
                .unwrap()
                .content_state,
            "metadata_only"
        );

        database.close().await.unwrap();
    }
}
