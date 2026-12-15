//! Initial synchronization for one upstream account.

use futures_util::future::join_all;

use crate::database::Database;
use crate::error::{Error, Result};
use crate::mailbox::{Account, AccountId};
use crate::storage::MessageStore;

use super::credentials::CredentialProvider;
use super::discovery::discover_and_persist_mailboxes;
use super::tls::TlsConnectorFactory;
use super::{ImapUpstream, UpstreamCapabilities, UpstreamConnectionConfig};

/// Default number of UIDs requested in one metadata FETCH.
pub const DEFAULT_METADATA_BATCH_SIZE: usize = 200;

/// Default timeout for opening an upstream connection.
pub const DEFAULT_CONNECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Shared dependencies for account synchronization.
pub struct AccountSyncContext<'a> {
    pub database: &'a Database,
    pub store: &'a dyn MessageStore,
    pub batch_size: usize,
}

impl<'a> AccountSyncContext<'a> {
    pub fn new(database: &'a Database, store: &'a dyn MessageStore) -> Self {
        Self {
            database,
            store,
            batch_size: DEFAULT_METADATA_BATCH_SIZE,
        }
    }
}

/// Summary of one account synchronization pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSyncReport {
    pub account: AccountId,
    pub capabilities: UpstreamCapabilities,
    pub mailboxes: usize,
    pub messages: usize,
    pub scheduled_downloads: usize,
}

/// Result of one account in a multi-account synchronization run.
#[derive(Debug)]
pub struct AccountSyncOutcome {
    pub account: AccountId,
    pub result: Result<AccountSyncReport>,
}

/// Connect and synchronize every configured account concurrently.
///
/// Each account owns its own connection and failure, so a slow or failing
/// account does not serialize the others.
pub async fn sync_configured_accounts(
    database: &Database,
    store: &dyn MessageStore,
    credentials: &dyn CredentialProvider,
    tls: &TlsConnectorFactory,
    accounts: &[Account],
) -> Vec<AccountSyncOutcome> {
    let futures = accounts.iter().map(|account| async move {
        let config = connection_config(account);
        let mut source = match ImapUpstream::connect(
            &config,
            &account.username,
            &account.auth,
            credentials,
            tls,
        )
        .await
        {
            Ok(source) => source,
            Err(error) => {
                return AccountSyncOutcome {
                    account: account.id,
                    result: Err(error),
                }
            }
        };
        let context = AccountSyncContext::new(database, store);
        let result = sync_account(&mut source, &context, account).await;
        let _ = source.logout().await;
        AccountSyncOutcome {
            account: account.id,
            result,
        }
    });
    join_all(futures).await
}

fn connection_config(account: &Account) -> UpstreamConnectionConfig {
    UpstreamConnectionConfig {
        host: account.upstream_host.clone(),
        port: account.upstream_port,
        security: account.tls.mode,
        tls_server_name: account.tls.server_name.clone(),
        allow_plaintext: account.tls.allow_plaintext,
        connection_timeout: DEFAULT_CONNECTION_TIMEOUT,
    }
}

/// Synchronize one authenticated account.
///
/// Accounts own independent sources and can run concurrently; the database
/// connection pool serializes only individual statements.
pub async fn sync_account(
    source: &mut ImapUpstream,
    context: &AccountSyncContext<'_>,
    account: &Account,
) -> Result<AccountSyncReport> {
    let capabilities = source.capabilities().await?;
    discover_and_persist_mailboxes(source, context.database, account.id).await?;
    let mailboxes = context.database.list_mailboxes(account.id).await?;

    let mut report = AccountSyncReport {
        account: account.id,
        capabilities,
        mailboxes: 0,
        messages: 0,
        scheduled_downloads: 0,
    };

    for mailbox in mailboxes
        .iter()
        .filter(|mailbox| !mailbox.attributes.no_select)
    {
        context
            .database
            .mark_mailbox_sync_started(mailbox.id)
            .await?;
        match sync_mailbox(source, context, account.id, mailbox).await {
            Ok((messages, scheduled, status)) => {
                context
                    .database
                    .mark_mailbox_sync_completed(mailbox.id, status.uidnext, status.highest_modseq)
                    .await?;
                report.mailboxes += 1;
                report.messages += messages;
                report.scheduled_downloads += scheduled;
            }
            Err(error) => {
                context
                    .database
                    .mark_mailbox_sync_failed(mailbox.id, &error.to_string())
                    .await?;
                return Err(error);
            }
        }
    }
    Ok(report)
}

async fn sync_mailbox(
    source: &mut ImapUpstream,
    context: &AccountSyncContext<'_>,
    account: AccountId,
    mailbox: &crate::mailbox::Mailbox,
) -> Result<(usize, usize, super::UpstreamMailboxStatus)> {
    let status = source.select_mailbox(&mailbox.remote_name).await?;
    if status.uidvalidity.is_none() {
        return Err(Error::Protocol(format!(
            "mailbox {} did not report UIDVALIDITY",
            mailbox.remote_name
        )));
    }
    let uids = source.search_all_uids().await?;
    let mut messages = 0;
    let mut scheduled = 0;
    let batch_size = context.batch_size.max(1);

    for chunk in uids.chunks(batch_size) {
        let metadata = source.fetch_metadata(chunk).await?;
        for remote in metadata {
            let message = context
                .database
                .upsert_message_metadata(mailbox, &remote)
                .await?;
            if !message.content.is_complete()
                && context
                    .database
                    .enqueue_body_download(account, mailbox.id, message.id)
                    .await?
            {
                scheduled += 1;
            }
            messages += 1;
        }
    }
    Ok((messages, scheduled, status))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
    use crate::database::DatabaseConfig;
    use crate::mailbox::{AccountId, AuthReference, TlsMode};
    use crate::storage::FilesystemMessageStore;
    use crate::upstream::credentials::StaticCredentialProvider;
    use crate::upstream::test_server::{spawn_tls, TestMailbox, TestServer, TestServerOptions};
    use crate::upstream::{TlsConnectorFactory, UpstreamConnectionConfig};

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-sync-{}-{}",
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

    async fn accounts(
        database: &Database,
        work_port: u16,
        personal_port: u16,
    ) -> (Account, Account) {
        let configs = vec![
            AccountConfig {
                name: "work".to_string(),
                upstream: UpstreamConfig {
                    host: "localhost".to_string(),
                    port: work_port,
                    security: SecurityMode::Tls,
                    username: "user@example.com".to_string(),
                },
                auth_reference: "work-credentials".to_string(),
                tls_server_name: Some("localhost".to_string()),
                ..AccountConfig::default()
            },
            AccountConfig {
                name: "personal".to_string(),
                upstream: UpstreamConfig {
                    host: "localhost".to_string(),
                    port: personal_port,
                    security: SecurityMode::Tls,
                    username: "user@example.com".to_string(),
                },
                auth_reference: "personal-credentials".to_string(),
                tls_server_name: Some("localhost".to_string()),
                ..AccountConfig::default()
            },
        ];
        let stored = database.sync_accounts(&configs).await.unwrap();
        (
            database
                .find_account(AccountId::new(stored[0].id as u64))
                .await
                .unwrap(),
            database
                .find_account(AccountId::new(stored[1].id as u64))
                .await
                .unwrap(),
        )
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

    #[tokio::test]
    async fn synchronizes_accounts_independently_and_schedules_bodies() {
        let work_server = spawn_tls(TestServerOptions {
            mailboxes: vec![
                TestMailbox::new("INBOX", "\\HasNoChildren", 1, 10, Some(1)),
                TestMailbox::new("Archive", "\\HasNoChildren", 2, 20, Some(2)),
            ],
            ..TestServerOptions::default()
        })
        .await;
        let personal_server = spawn_tls(TestServerOptions {
            mailboxes: vec![TestMailbox::new("INBOX", "\\HasNoChildren", 3, 30, Some(3))],
            ..TestServerOptions::default()
        })
        .await;
        let mut work_source = connect(&work_server).await;
        let mut personal_source = connect(&personal_server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let (work, personal) = accounts(&database, 993, 993).await;
        let store = FilesystemMessageStore::open(dir.0.join("content")).unwrap();
        let context = AccountSyncContext::new(&database, &store);

        let (work_report, personal_report) = tokio::join!(
            sync_account(&mut work_source, &context, &work),
            sync_account(&mut personal_source, &context, &personal),
        );
        let work_report = work_report.unwrap();
        let personal_report = personal_report.unwrap();
        assert_eq!(work_report.mailboxes, 2);
        assert_eq!(work_report.messages, 2);
        assert_eq!(work_report.scheduled_downloads, 2);
        assert_eq!(personal_report.mailboxes, 1);
        assert_eq!(personal_report.messages, 1);
        assert_eq!(personal_report.scheduled_downloads, 1);

        let work_mailboxes = database.list_mailboxes(work.id).await.unwrap();
        assert_eq!(work_mailboxes.len(), 2);
        for mailbox in &work_mailboxes {
            assert!(mailbox.sync_state.last_successful.is_some());
            assert_eq!(mailbox.sync_state.status, crate::mailbox::SyncStatus::Idle);
            let message = database
                .find_message_in_mailbox(mailbox, mailbox.uidvalidity.unwrap(), 101)
                .await
                .unwrap()
                .unwrap();
            assert!(message.headers.is_some());
            assert!(!message.content.is_complete());
        }
        assert_eq!(
            database
                .pending_body_downloads(work.id)
                .await
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            database
                .pending_body_downloads(personal.id)
                .await
                .unwrap()
                .len(),
            1
        );

        let repeated = sync_account(&mut work_source, &context, &work)
            .await
            .unwrap();
        assert_eq!(repeated.messages, 2);
        assert_eq!(repeated.scheduled_downloads, 0);
        assert_eq!(
            database
                .pending_body_downloads(work.id)
                .await
                .unwrap()
                .len(),
            2
        );

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn connects_and_synchronizes_configured_accounts_concurrently() {
        let work_server = spawn_tls(TestServerOptions::default()).await;
        let personal_server = spawn_tls(TestServerOptions::default()).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let _ = accounts(
            &database,
            work_server.addr.port(),
            personal_server.addr.port(),
        )
        .await;
        let store = FilesystemMessageStore::open(dir.0.join("content")).unwrap();
        let credentials = StaticCredentialProvider::new("secret");
        let tls = TlsConnectorFactory::with_extra_roots(
            None,
            vec![
                work_server.certificate.clone(),
                personal_server.certificate.clone(),
            ],
        )
        .unwrap();
        let configured = database.list_accounts().await.unwrap();

        let outcomes =
            sync_configured_accounts(&database, &store, &credentials, &tls, &configured).await;
        assert_eq!(outcomes.len(), 2);
        for outcome in outcomes {
            assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        }
        for account in configured {
            assert_eq!(
                database
                    .pending_body_downloads(account.id)
                    .await
                    .unwrap()
                    .len(),
                1
            );
        }

        database.close().await.unwrap();
    }
}
