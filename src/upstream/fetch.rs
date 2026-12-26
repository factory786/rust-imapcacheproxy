//! Fetch message metadata and content from upstream.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::error::{Error, Result};
use crate::mailbox::{AccountId, Mailbox, Message};
use crate::service::MailboxService;

use super::ImapUpstream;

/// Outcome of fetching one message.
#[derive(Debug, Clone)]
pub struct FetchReport {
    pub message: Message,
    /// True when complete content was downloaded and persisted.
    pub content_stored: bool,
    /// True when complete content was already cached and not downloaded.
    pub content_skipped: bool,
}

type ContentKey = (u64, u32, u32);

/// Coordinates concurrent requests for the same uncached message.
#[derive(Default)]
pub struct ContentFetchCoordinator {
    locks: Mutex<HashMap<ContentKey, Arc<tokio::sync::Mutex<()>>>>,
}

impl ContentFetchCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn lock_owned(
        &self,
        mailbox: crate::mailbox::MailboxId,
        uidvalidity: u32,
        uid: u32,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.lock_for((mailbox.get(), uidvalidity, uid))
            .lock_owned()
            .await
    }

    fn lock_for(&self, key: ContentKey) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        locks
            .entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}

/// Result of reading or fetching one message's complete content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrievedContent {
    pub content: Vec<u8>,
    pub from_cache: bool,
}

/// Load complete cached content for one message, if present.
pub async fn load_cached_content(
    service: &MailboxService,
    mailbox: &Mailbox,
    uid: u32,
) -> Result<Option<Vec<u8>>> {
    let uidvalidity = mailbox.uidvalidity.ok_or_else(|| {
        Error::InvalidData(format!(
            "mailbox {} has no UIDVALIDITY",
            mailbox.remote_name
        ))
    })?;
    let Some(message) = service
        .find_message_in_mailbox(mailbox, uidvalidity, uid)
        .await?
    else {
        return Ok(None);
    };
    if !message.content.is_complete() {
        return Ok(None);
    }
    service.load_content(&message)
}

/// Return cached content or fetch and persist it from upstream.
///
/// A network failure on a cache miss becomes `Unavailable`, which callers can
/// present as a temporary offline condition rather than a missing message.
pub async fn get_or_fetch_message_content(
    source: &mut ImapUpstream,
    service: &MailboxService,
    mailbox: &Mailbox,
    uid: u32,
) -> Result<RetrievedContent> {
    if let Some(content) = load_cached_content(service, mailbox, uid).await? {
        return Ok(RetrievedContent {
            content,
            from_cache: true,
        });
    }

    let fetched = fetch_and_store_message(source, service, mailbox, uid)
        .await
        .map_err(|error| match error {
            Error::Network(_) => Error::Unavailable(
                "message content is not cached and upstream is unavailable".to_string(),
            ),
            other => other,
        })?;
    let content = service
        .load_content(&fetched.message)?
        .ok_or_else(|| Error::Storage("fetched content is missing".to_string()))?;
    Ok(RetrievedContent {
        content,
        from_cache: false,
    })
}

/// Return cached content or fetch it once while coordinating concurrent callers.
///
/// Callers waiting on the same message re-check the cache after the first
/// caller completes, so only one upstream FETCH is needed.
pub async fn get_or_fetch_message_content_coordinated(
    source: &mut ImapUpstream,
    service: &MailboxService,
    coordinator: &ContentFetchCoordinator,
    mailbox: &Mailbox,
    uid: u32,
) -> Result<RetrievedContent> {
    let uidvalidity = mailbox.uidvalidity.ok_or_else(|| {
        Error::InvalidData(format!(
            "mailbox {} has no UIDVALIDITY",
            mailbox.remote_name
        ))
    })?;
    let lock = coordinator.lock_for((mailbox.id.get(), uidvalidity, uid));
    let _guard = lock.lock().await;
    get_or_fetch_message_content(source, service, mailbox, uid).await
}

/// Summary of processing queued body downloads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BodyDownloadReport {
    pub attempted: usize,
    pub stored: usize,
    pub failed: usize,
}

/// Process persisted body-download operations for one account.
///
/// Pending operations survive process restarts. Individual failures are
/// recorded and do not prevent the remaining downloads from running.
pub async fn process_pending_body_downloads(
    source: &mut ImapUpstream,
    service: &MailboxService,
    account: AccountId,
    limit: usize,
) -> Result<BodyDownloadReport> {
    let mut report = BodyDownloadReport::default();
    let mut pending = service.pending_body_downloads(account).await?;
    if limit > 0 {
        pending.truncate(limit);
    }
    for operation in pending {
        report.attempted += 1;
        let mailbox = service.find_mailbox(operation.mailbox).await;
        let message = service.find_message_by_id(operation.message).await;
        let result = match (mailbox, message) {
            (Ok(mailbox), Ok(message)) => match source.select_mailbox(&mailbox.remote_name).await {
                Ok(_) => {
                    fetch_and_store_message(source, service, &mailbox, message.identity.uid()).await
                }
                Err(error) => Err(error),
            },
            (Err(error), _) | (_, Err(error)) => Err(error),
        };
        match result {
            Ok(_) => {
                service.complete_body_download(operation.id).await?;
                report.stored += 1;
            }
            Err(error) => {
                service
                    .fail_body_download(operation.id, &error.to_string())
                    .await?;
                report.failed += 1;
            }
        }
    }
    Ok(report)
}

/// Fetch metadata and, when not already cached, complete content for one UID.
///
/// Metadata is persisted before content is requested. A failed or rejected
/// content download therefore leaves a usable metadata-only message.
pub async fn fetch_and_store_message(
    source: &mut ImapUpstream,
    service: &MailboxService,
    mailbox: &Mailbox,
    uid: u32,
) -> Result<FetchReport> {
    let metadata = source.fetch_metadata(&[uid]).await?;
    let metadata = metadata
        .into_iter()
        .find(|metadata| metadata.uid == uid)
        .ok_or_else(|| Error::NotFound(format!("upstream message UID {uid}")))?;
    let message = service.upsert_message_metadata(mailbox, &metadata).await?;

    if message.content.is_complete() && message.storage_reference.is_some() {
        return Ok(FetchReport {
            message,
            content_stored: false,
            content_skipped: true,
        });
    }

    let content = source.fetch_content(uid).await?;
    service
        .publish_content(message.id, &content.content)
        .await?;
    let message = service.find_message_by_id(message.id).await?;
    Ok(FetchReport {
        message,
        content_stored: true,
        content_skipped: false,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
    use crate::database::{Database, DatabaseConfig};
    use crate::mailbox::{AccountId, AuthReference, MessageSection, TlsMode};
    use crate::storage::{FilesystemMessageStore, MessageStore, StorageReference};
    use crate::upstream::credentials::StaticCredentialProvider;
    use crate::upstream::discovery::discover_and_persist_mailboxes;
    use crate::upstream::test_server::{spawn_tls, TestServer, TestServerOptions};
    use crate::upstream::{TlsConnectorFactory, UpstreamConnectionConfig};

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-fetch-{}-{}",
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

    async fn database(dir: &TestDir) -> Arc<Database> {
        let config = DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
        let database = Database::connect(&config).await.unwrap();
        database.run_migrations().await.unwrap();
        Arc::new(database)
    }

    async fn account(database: &Database) -> AccountId {
        let stored = database
            .sync_accounts(&[AccountConfig {
                name: "work".to_string(),
                upstream: UpstreamConfig {
                    host: "imap.example.com".to_string(),
                    port: 993,
                    security: SecurityMode::Tls,
                    username: "user@example.com".to_string(),
                },
                auth_reference: "test-credentials".to_string(),
                ..AccountConfig::default()
            }])
            .await
            .unwrap();
        AccountId::new(stored[0].id as u64)
    }

    async fn connect(server: &TestServer) -> ImapUpstream {
        let settings = UpstreamConnectionConfig {
            host: "localhost".to_string(),
            port: server.addr.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("localhost".to_string()),
            allow_plaintext: false,
            connection_timeout: std::time::Duration::from_secs(5),
        };
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();
        ImapUpstream::connect(
            &settings,
            "user@example.com",
            &reference,
            &credentials,
            &tls,
        )
        .await
        .unwrap()
    }

    async fn mailbox(
        source: &mut ImapUpstream,
        service: &MailboxService,
        account: AccountId,
    ) -> Mailbox {
        discover_and_persist_mailboxes(source, service, account)
            .await
            .unwrap();
        service
            .list_account_mailboxes(account)
            .await
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    #[tokio::test]
    async fn fetches_metadata_headers_flags_envelope_and_mime() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let mut source = connect(&server).await;
        let metadata = source.fetch_metadata(&[101]).await.unwrap();

        assert_eq!(metadata.len(), 1);
        let message = &metadata[0];
        assert_eq!(message.uid, 101);
        assert!(message.flags.seen);
        assert_eq!(message.internal_date, Some(1_797_336_000));
        assert_eq!(message.size, 54);
        let envelope = message.envelope.as_ref().unwrap();
        assert_eq!(envelope.subject.as_deref(), Some("test message"));
        assert_eq!(envelope.from, vec!["Test <user@example.com>".to_string()]);
        assert_eq!(envelope.message_id.as_deref(), Some("<msg@example.com>"));
        let headers = message.headers.as_ref().unwrap();
        assert!(headers.contains("Subject: test"));
        let mime = message.mime.as_ref().unwrap();
        assert_eq!(mime.root().media_type, "text");
        assert_eq!(mime.root().media_subtype, "plain");
        assert_eq!(mime.root().encoding.as_deref(), Some("7BIT"));
        assert_eq!(mime.root().size, Some(54));
    }

    #[tokio::test]
    async fn fetches_complete_content_and_sections() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let mut source = connect(&server).await;

        let content = source.fetch_content(101).await.unwrap();
        assert_eq!(
            content.content,
            b"Subject: test\r\nFrom: Test <user@example.com>\r\n\r\nbody\r\n"
        );

        let headers = source
            .fetch_section(101, &MessageSection::Headers)
            .await
            .unwrap();
        assert_eq!(
            headers,
            b"Subject: test\r\nFrom: Test <user@example.com>\r\n\r\n"
        );
        let part = source
            .fetch_section(101, &MessageSection::mime_part("1").unwrap())
            .await
            .unwrap();
        assert_eq!(
            part,
            b"Subject: test\r\nFrom: Test <user@example.com>\r\n\r\nbody\r\n"
        );
        assert_eq!(server.body_fetches.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn stores_content_and_skips_duplicate_downloads() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let mut source = connect(&server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = account(&database).await;
        let store = Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        let service = MailboxService::new(Arc::clone(&database), store.clone());
        let mailbox = mailbox(&mut source, &service, account).await;

        let first = fetch_and_store_message(&mut source, &service, &mailbox, 101)
            .await
            .unwrap();
        assert!(first.content_stored);
        assert!(!first.content_skipped);
        assert!(first.message.content.is_complete());
        let reference =
            StorageReference::new(first.message.storage_reference.as_ref().unwrap()).unwrap();
        assert_eq!(
            store.load(&reference).unwrap().unwrap(),
            b"Subject: test\r\nFrom: Test <user@example.com>\r\n\r\nbody\r\n"
        );
        assert_eq!(server.body_fetches.load(Ordering::Relaxed), 1);

        let second = fetch_and_store_message(&mut source, &service, &mailbox, 101)
            .await
            .unwrap();
        assert!(!second.content_stored);
        assert!(second.content_skipped);
        assert_eq!(server.body_fetches.load(Ordering::Relaxed), 1);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn lazy_retrieval_fetches_missing_content_once() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let mut source = connect(&server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = account(&database).await;
        let store = Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        let service = MailboxService::new(Arc::clone(&database), store);
        let mailbox = mailbox(&mut source, &service, account).await;

        let first = get_or_fetch_message_content(&mut source, &service, &mailbox, 101)
            .await
            .unwrap();
        assert!(!first.from_cache);
        assert_eq!(
            first.content,
            b"Subject: test\r\nFrom: Test <user@example.com>\r\n\r\nbody\r\n"
        );
        assert_eq!(server.body_fetches.load(Ordering::Relaxed), 1);

        let second = get_or_fetch_message_content(&mut source, &service, &mailbox, 101)
            .await
            .unwrap();
        assert!(second.from_cache);
        assert_eq!(second.content, first.content);
        assert_eq!(server.body_fetches.load(Ordering::Relaxed), 1);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn concurrent_requests_share_one_upstream_fetch() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let mut first_source = connect(&server).await;
        let mut second_source = connect(&server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = account(&database).await;
        let store = Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        let service = MailboxService::new(Arc::clone(&database), store);
        let mailbox = mailbox(&mut first_source, &service, account).await;
        let coordinator = ContentFetchCoordinator::new();

        let (first, second) = tokio::join!(
            get_or_fetch_message_content_coordinated(
                &mut first_source,
                &service,
                &coordinator,
                &mailbox,
                101,
            ),
            get_or_fetch_message_content_coordinated(
                &mut second_source,
                &service,
                &coordinator,
                &mailbox,
                101,
            ),
        );
        let first = first.unwrap();
        let second = second.unwrap();
        assert_eq!(first.content, second.content);
        assert!(first.from_cache || second.from_cache);
        assert_eq!(server.body_fetches.load(Ordering::Relaxed), 1);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn offline_cache_miss_returns_unavailable() {
        let server = spawn_tls(TestServerOptions {
            close_on_fetch: true,
            ..TestServerOptions::default()
        })
        .await;
        let mut source = connect(&server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = account(&database).await;
        let store = Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        let service = MailboxService::new(Arc::clone(&database), store);
        let mailbox = mailbox(&mut source, &service, account).await;

        let error = get_or_fetch_message_content(&mut source, &service, &mailbox, 101)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unavailable(_)));

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn cached_content_is_served_without_upstream_access() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let body_fetches = Arc::clone(&server.body_fetches);
        let mut source = connect(&server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = account(&database).await;
        let store = Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        let service = MailboxService::new(Arc::clone(&database), store);
        let mailbox = mailbox(&mut source, &service, account).await;

        let first = get_or_fetch_message_content(&mut source, &service, &mailbox, 101)
            .await
            .unwrap();
        assert!(!first.from_cache);
        assert_eq!(body_fetches.load(Ordering::Relaxed), 1);

        drop(server);
        let second = get_or_fetch_message_content(&mut source, &service, &mailbox, 101)
            .await
            .unwrap();
        assert!(second.from_cache);
        assert_eq!(second.content, first.content);
        assert_eq!(body_fetches.load(Ordering::Relaxed), 1);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn transient_fetch_failure_recovers_on_reconnect() {
        let failing = spawn_tls(TestServerOptions {
            close_on_fetch: true,
            ..TestServerOptions::default()
        })
        .await;
        let mut source = connect(&failing).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = account(&database).await;
        let store = Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        let service = MailboxService::new(Arc::clone(&database), store);
        let mailbox = mailbox(&mut source, &service, account).await;

        let error = get_or_fetch_message_content(&mut source, &service, &mailbox, 101)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unavailable(_)), "{error:?}");

        let healthy = spawn_tls(TestServerOptions::default()).await;
        let mut recovered = connect(&healthy).await;
        let fetched = get_or_fetch_message_content(&mut recovered, &service, &mailbox, 101)
            .await
            .unwrap();
        assert!(!fetched.from_cache);
        assert_eq!(
            fetched.content,
            b"Subject: test\r\nFrom: Test <user@example.com>\r\n\r\nbody\r\n"
        );

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn rejects_oversized_messages_without_losing_metadata() {
        let options = TestServerOptions {
            body: vec![b'x'; 100],
            ..TestServerOptions::default()
        };
        let server = spawn_tls(options).await;
        let mut source = connect(&server).await;
        source.max_message_size = 10;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let account = account(&database).await;
        let store = Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        let service = MailboxService::new(Arc::clone(&database), store);
        let mailbox = mailbox(&mut source, &service, account).await;

        let error = fetch_and_store_message(&mut source, &service, &mailbox, 101)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unavailable(_)));
        assert_eq!(server.body_fetches.load(Ordering::Relaxed), 0);

        let stored = database
            .find_message_in_mailbox(&mailbox, mailbox.uidvalidity.unwrap(), 101)
            .await
            .unwrap()
            .unwrap();
        assert!(!stored.content.is_complete());
        assert!(stored.headers.is_some());

        database.close().await.unwrap();
    }
}
