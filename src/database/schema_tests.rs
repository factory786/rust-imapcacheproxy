use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

use sea_orm::{
    ActiveModelTrait, ConnectionTrait, EntityTrait, PaginatorTrait, Set, TransactionTrait,
};
use sea_orm_migration::SchemaManager;

use super::entities::{account, app_metadata, mailbox, message, pending_operation, sync_state};
use super::{Database, DatabaseConfig};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir(std::path::PathBuf);

impl TestDir {
    fn new() -> Self {
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-schema-test-{}-{}",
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

async fn migrated(dir: &TestDir) -> Database {
    let config = DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
    let database = Database::connect(&config).await.unwrap();
    database.run_migrations().await.unwrap();
    database
}

fn account_active(local_name: &str) -> account::ActiveModel {
    account::ActiveModel {
        local_name: Set(local_name.to_string()),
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
}

fn mailbox_active(account_id: i64, remote_name: &str) -> mailbox::ActiveModel {
    mailbox::ActiveModel {
        account_id: Set(account_id),
        remote_name: Set(remote_name.to_string()),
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
}

fn message_active(mailbox_id: i64, uidvalidity: i64, uid: i64) -> message::ActiveModel {
    message::ActiveModel {
        mailbox_id: Set(mailbox_id),
        uidvalidity: Set(uidvalidity),
        uid: Set(uid),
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
}

fn sync_state_active(mailbox_id: i64) -> sync_state::ActiveModel {
    sync_state::ActiveModel {
        mailbox_id: Set(mailbox_id),
        last_uid_checked: Set(None),
        highest_modseq: Set(None),
        last_successful_sync: Set(None),
        last_attempted_sync: Set(None),
        sync_status: Set("never_synced".to_string()),
        last_error: Set(None),
        created_at: Set(0),
        updated_at: Set(0),
        ..Default::default()
    }
}

fn pending_operation_active(
    account_id: i64,
    mailbox_id: i64,
    message_id: Option<i64>,
) -> pending_operation::ActiveModel {
    pending_operation::ActiveModel {
        account_id: Set(account_id),
        mailbox_id: Set(mailbox_id),
        message_id: Set(message_id),
        operation_type: Set("flag_update".to_string()),
        operation_data: Set("{}".to_string()),
        status: Set("pending".to_string()),
        retry_count: Set(0),
        created_at: Set(0),
        updated_at: Set(0),
        last_error: Set(None),
        ..Default::default()
    }
}

#[tokio::test]
async fn core_schema_tables_exist() {
    let dir = TestDir::new();
    let database = migrated(&dir).await;
    let manager = SchemaManager::new(database.connection());

    for table in [
        "accounts",
        "mailboxes",
        "messages",
        "sync_state",
        "pending_operations",
    ] {
        assert!(manager.has_table(table).await.unwrap(), "missing {table}");
    }

    database.close().await.unwrap();
}

#[tokio::test]
async fn foreign_keys_are_enforced() {
    let dir = TestDir::new();
    let database = migrated(&dir).await;

    let result = mailbox_active(999, "INBOX")
        .insert(database.connection())
        .await;
    assert!(result.is_err(), "orphan mailbox must be rejected");

    database.close().await.unwrap();
}

#[tokio::test]
async fn unique_account_name_is_enforced() {
    let dir = TestDir::new();
    let database = migrated(&dir).await;

    account_active("work")
        .insert(database.connection())
        .await
        .unwrap();
    let duplicate = account_active("work").insert(database.connection()).await;
    assert!(
        duplicate.is_err(),
        "duplicate account name must be rejected"
    );

    database.close().await.unwrap();
}

#[tokio::test]
async fn unique_message_identity_is_enforced() {
    let dir = TestDir::new();
    let database = migrated(&dir).await;

    let account = account_active("work")
        .insert(database.connection())
        .await
        .unwrap();
    let mailbox = mailbox_active(account.id, "INBOX")
        .insert(database.connection())
        .await
        .unwrap();
    message_active(mailbox.id, 1, 10)
        .insert(database.connection())
        .await
        .unwrap();
    let duplicate = message_active(mailbox.id, 1, 10)
        .insert(database.connection())
        .await;
    assert!(
        duplicate.is_err(),
        "duplicate mailbox/uidvalidity/uid must be rejected"
    );

    database.close().await.unwrap();
}

#[tokio::test]
async fn core_records_survive_reopen() {
    let dir = TestDir::new();
    let path = dir.0.join("metadata.db");

    let (account_id, mailbox_id, message_id) = {
        let database = migrated(&dir).await;
        let account = account_active("work")
            .insert(database.connection())
            .await
            .unwrap();
        let mailbox = mailbox_active(account.id, "INBOX")
            .insert(database.connection())
            .await
            .unwrap();
        let message = message_active(mailbox.id, 1, 10)
            .insert(database.connection())
            .await
            .unwrap();
        sync_state_active(mailbox.id)
            .insert(database.connection())
            .await
            .unwrap();
        pending_operation_active(account.id, mailbox.id, Some(message.id))
            .insert(database.connection())
            .await
            .unwrap();
        database.close().await.unwrap();
        (account.id, mailbox.id, message.id)
    };

    let config = DatabaseConfig::sqlite(&path).unwrap();
    let database = Database::connect(&config).await.unwrap();
    let db = database.connection();

    assert_eq!(
        account::Entity::find().one(db).await.unwrap().unwrap().id,
        account_id
    );
    assert_eq!(
        mailbox::Entity::find().one(db).await.unwrap().unwrap().id,
        mailbox_id
    );
    assert_eq!(
        message::Entity::find().one(db).await.unwrap().unwrap().id,
        message_id
    );
    assert!(sync_state::Entity::find().one(db).await.unwrap().is_some());
    assert!(pending_operation::Entity::find()
        .one(db)
        .await
        .unwrap()
        .is_some());

    database.close().await.unwrap();
}

#[tokio::test]
async fn legacy_app_metadata_timestamps_are_migrated() {
    let dir = TestDir::new();
    let config = DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
    let database = Database::connect(&config).await.unwrap();
    database
        .connection()
        .execute_unprepared(
            "CREATE TABLE app_metadata (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                key TEXT NOT NULL UNIQUE,
                value TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO app_metadata (key, value, created_at, updated_at)
            VALUES ('storage.usage.total_bytes', '7', '2026-12-15 17:59:11', '2026-12-15 17:59:11');",
        )
        .await
        .unwrap();

    database.run_migrations().await.unwrap();

    let row = app_metadata::Entity::find()
        .one(database.connection())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.value, "7");
    assert!(row.created_at > 0);
    assert!(row.updated_at > 0);
    database.close().await.unwrap();
}

#[tokio::test]
async fn transaction_rollback_discards_uncommitted_rows() {
    let dir = TestDir::new();
    let database = migrated(&dir).await;
    let transaction = database.connection().begin().await.unwrap();
    account_active("rollback")
        .insert(&transaction)
        .await
        .unwrap();
    transaction.rollback().await.unwrap();
    assert_eq!(
        account::Entity::find()
            .count(database.connection())
            .await
            .unwrap(),
        0
    );
    database.close().await.unwrap();
}
