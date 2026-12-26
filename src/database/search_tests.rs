use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

use sea_orm::{ActiveModelTrait, ConnectionTrait, Set};

use crate::database::entities::{account, mailbox};
use crate::database::{Database, DatabaseConfig};
use crate::mailbox::{
    AccountId, Envelope, Flags, Mailbox, MessageId, SearchFilter, SearchQuery, SearchResult,
};
use crate::storage::{publish_message, EvictionIndex, FilesystemMessageStore};
use crate::upstream::RemoteMessageMetadata;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir(std::path::PathBuf);

impl TestDir {
    fn new() -> Self {
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-search-test-{}-{}",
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

async fn setup() -> (TestDir, Database, FilesystemMessageStore, Mailbox) {
    let dir = TestDir::new();
    let config = DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
    let database = Database::connect(&config).await.unwrap();
    database.run_migrations().await.unwrap();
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
    mailbox::ActiveModel {
        account_id: Set(account.id),
        remote_name: Set("INBOX".to_string()),
        attributes: Set("[]".to_string()),
        uidvalidity: Set(Some(1)),
        uidnext: Set(Some(4)),
        highest_modseq: Set(None),
        last_sync_at: Set(None),
        sync_status: Set("synced".to_string()),
        created_at: Set(0),
        updated_at: Set(0),
        ..Default::default()
    }
    .insert(database.connection())
    .await
    .unwrap();
    let mailbox = database
        .list_mailboxes(AccountId::new(account.id as u64))
        .await
        .unwrap()
        .remove(0);
    let store = FilesystemMessageStore::open(dir.0.join("messages")).unwrap();
    (dir, database, store, mailbox)
}

async fn add_message(
    database: &Database,
    store: &FilesystemMessageStore,
    mailbox: &Mailbox,
    uid: u32,
    subject: &str,
    from: &str,
    content: Option<&str>,
) -> crate::mailbox::Message {
    let headers = format!("Subject: {subject}\r\nFrom: {from}\r\n\r\n");
    let message = database
        .upsert_message_metadata(
            mailbox,
            &RemoteMessageMetadata {
                uid,
                flags: Flags::default(),
                internal_date: Some(1_797_398_400),
                size: content.map_or(headers.len(), |body| headers.len() + body.len()) as u64,
                envelope: Some(Envelope {
                    subject: Some(subject.to_string()),
                    from: vec![from.to_string()],
                    to: vec!["bob@example.com".to_string()],
                    ..Envelope::default()
                }),
                headers: content.map(|_| headers.clone()),
                mime: None,
            },
        )
        .await
        .unwrap();
    if let Some(body) = content {
        publish_message(
            store,
            database,
            message.id,
            format!("{headers}{body}").as_bytes(),
        )
        .await
        .unwrap();
    }
    message
}

async fn search(
    database: &Database,
    mailbox: &Mailbox,
    filters: Vec<SearchFilter>,
) -> SearchResult {
    database
        .search_messages(
            mailbox,
            mailbox.uidvalidity.unwrap(),
            &SearchQuery::new(filters, None).unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn metadata_and_body_searches_use_the_index() {
    let (_dir, database, store, mailbox) = setup().await;
    let report = add_message(
        &database,
        &store,
        &mailbox,
        1,
        "Quarterly report",
        "alice@example.com",
        Some("The budget numbers are ready"),
    )
    .await;
    add_message(
        &database,
        &store,
        &mailbox,
        2,
        "Lunch",
        "carol@example.com",
        Some("see you at noon"),
    )
    .await;

    let subject = search(
        &database,
        &mailbox,
        vec![SearchFilter::Subject("report".to_string())],
    )
    .await;
    assert_eq!(subject.uids, vec![1]);
    assert!(subject.complete);

    let body = search(
        &database,
        &mailbox,
        vec![SearchFilter::Body("budget".to_string())],
    )
    .await;
    assert_eq!(body.uids, vec![1]);
    assert!(body.complete);

    let sender = search(
        &database,
        &mailbox,
        vec![SearchFilter::From("ALICE".to_string())],
    )
    .await;
    assert_eq!(sender.uids, vec![1]);
    assert!(sender.complete);

    let missing = search(
        &database,
        &mailbox,
        vec![SearchFilter::Body("absent".to_string())],
    )
    .await;
    assert!(missing.uids.is_empty());
    assert!(missing.complete);

    database
        .mark_content_evicted(MessageId::new(report.id.get()))
        .await
        .unwrap();
    let evicted = search(
        &database,
        &mailbox,
        vec![SearchFilter::Body("budget".to_string())],
    )
    .await;
    assert!(evicted.uids.is_empty());
    assert!(!evicted.complete);
}

#[tokio::test]
async fn missing_body_and_headers_are_reported_as_incomplete() {
    let (_dir, database, store, mailbox) = setup().await;
    add_message(
        &database,
        &store,
        &mailbox,
        1,
        "Metadata only",
        "alice@example.com",
        None,
    )
    .await;

    let body = search(
        &database,
        &mailbox,
        vec![SearchFilter::Body("metadata".to_string())],
    )
    .await;
    assert!(body.uids.is_empty());
    assert!(!body.complete);

    let header = search(
        &database,
        &mailbox,
        vec![SearchFilter::Header {
            name: "Subject".to_string(),
            value: "Metadata".to_string(),
        }],
    )
    .await;
    assert!(header.uids.is_empty());
    assert!(!header.complete);

    let all = search(&database, &mailbox, vec![SearchFilter::All]).await;
    assert_eq!(all.uids, vec![1]);
    assert!(all.complete);
}

#[tokio::test]
async fn deleted_messages_leave_the_index_and_rebuild_recovers_it() {
    let (_dir, database, store, mailbox) = setup().await;
    add_message(
        &database,
        &store,
        &mailbox,
        1,
        "Removable",
        "alice@example.com",
        Some("temporary body"),
    )
    .await;
    assert_eq!(
        search(
            &database,
            &mailbox,
            vec![SearchFilter::Body("temporary".to_string())]
        )
        .await
        .uids,
        vec![1]
    );

    database
        .delete_message_by_uid(&mailbox, 1, 1)
        .await
        .unwrap();
    assert!(search(
        &database,
        &mailbox,
        vec![SearchFilter::Body("temporary".to_string())]
    )
    .await
    .uids
    .is_empty());

    add_message(
        &database,
        &store,
        &mailbox,
        2,
        "Rebuilt",
        "carol@example.com",
        Some("rebuilt body"),
    )
    .await;
    database
        .connection()
        .execute_unprepared("DROP TABLE message_search")
        .await
        .unwrap();
    database.ensure_search_index(&store).await.unwrap();

    let rebuilt = search(
        &database,
        &mailbox,
        vec![SearchFilter::Body("rebuilt".to_string())],
    )
    .await;
    assert_eq!(rebuilt.uids, vec![2]);
    assert!(rebuilt.complete);
}

#[tokio::test]
async fn search_index_does_not_change_message_metadata() {
    let (_dir, database, store, mailbox) = setup().await;
    add_message(
        &database,
        &store,
        &mailbox,
        1,
        "Stable",
        "alice@example.com",
        Some("stable body"),
    )
    .await;
    let before = database
        .list_messages(&mailbox, mailbox.uidvalidity.unwrap())
        .await
        .unwrap();

    database.rebuild_search_index(&store).await.unwrap();
    let after = database
        .list_messages(&mailbox, mailbox.uidvalidity.unwrap())
        .await
        .unwrap();
    assert_eq!(before, after);
}
