//! Mailbox discovery and persistence.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::Result;
use crate::mailbox::{local_mailbox_name, AccountId};
use crate::service::MailboxService;

use super::ImapUpstream;

/// Outcome of one mailbox discovery pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryReport {
    pub account: AccountId,
    pub discovered: usize,
    pub updated: usize,
    /// Mailboxes present locally but absent upstream. They are reported, not
    /// deleted, so cached messages remain available until an explicit policy
    /// decision removes them.
    pub removed: Vec<String>,
    /// Upstream mailboxes skipped because their canonical local path is
    /// already claimed by another mailbox.
    pub conflicts: Vec<DiscoveryConflict>,
}

/// An upstream mailbox that could not be exposed without colliding locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryConflict {
    pub remote_name: String,
    pub local_name: String,
    pub existing_remote_name: String,
}

/// Discover upstream mailboxes and persist their hierarchy and UID state.
pub async fn discover_and_persist_mailboxes(
    source: &mut ImapUpstream,
    service: &MailboxService,
    account_id: AccountId,
) -> Result<DiscoveryReport> {
    let remote = source.list_mailboxes().await?;
    let account = service.find_account(account_id).await?;
    let renaming = service.pending_rename_sources(account_id).await?;
    let existing = service.list_account_mailboxes(account_id).await?;
    let existing_names: BTreeSet<String> = existing
        .iter()
        .map(|mailbox| mailbox.remote_name.clone())
        .collect();
    let remote_names: BTreeSet<String> = remote
        .iter()
        .map(|mailbox| mailbox.remote_name.clone())
        .collect();
    let mut claimed_names = BTreeMap::new();
    for mailbox in &existing {
        let local_name = local_mailbox_name(
            &account.name,
            &mailbox.remote_name,
            mailbox.delimiter.as_deref(),
        )?;
        claimed_names.insert(local_name, mailbox.remote_name.clone());
    }

    let mut discovered = 0;
    let mut updated = 0;
    let mut conflicts = Vec::new();
    for mailbox in &remote {
        if renaming.contains(&mailbox.remote_name) {
            continue;
        }
        let local_name = local_mailbox_name(
            &account.name,
            &mailbox.remote_name,
            mailbox.delimiter.as_deref(),
        )?;
        if let Some(existing_remote_name) = claimed_names.get(&local_name) {
            if existing_remote_name != &mailbox.remote_name {
                log::warn!(
                    "skipping upstream mailbox {} for {}: local path {} is already used by {}",
                    mailbox.remote_name,
                    account.name,
                    local_name,
                    existing_remote_name
                );
                conflicts.push(DiscoveryConflict {
                    remote_name: mailbox.remote_name.clone(),
                    local_name,
                    existing_remote_name: existing_remote_name.clone(),
                });
                continue;
            }
        }
        if existing_names.contains(&mailbox.remote_name) {
            updated += 1;
        } else {
            discovered += 1;
            claimed_names.insert(local_name, mailbox.remote_name.clone());
        }
        service.upsert_mailbox(account_id, mailbox).await?;
    }

    Ok(DiscoveryReport {
        account: account_id,
        discovered,
        updated,
        removed: existing_names.difference(&remote_names).cloned().collect(),
        conflicts,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
    use std::sync::Arc;

    use crate::database::{Database, DatabaseConfig};
    use crate::mailbox::{AuthReference, TlsMode};
    use crate::service::MailboxService;
    use crate::storage::{FilesystemMessageStore, MessageStore};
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
                "imapcacheproxy-discovery-{}-{}",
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

    fn service(database: &Arc<Database>, dir: &TestDir) -> MailboxService {
        let store: Arc<dyn MessageStore> =
            Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        MailboxService::new(Arc::clone(database), store)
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

    fn options(mailboxes: Vec<TestMailbox>) -> TestServerOptions {
        TestServerOptions {
            mailboxes,
            ..TestServerOptions::default()
        }
    }

    #[tokio::test]
    async fn discovers_hierarchy_attributes_and_uid_state() {
        let server = spawn_tls(options(vec![
            TestMailbox::new("INBOX", "\\HasNoChildren", 11, 20, Some(5)),
            TestMailbox::new("Archive", "\\HasChildren", 12, 30, Some(6)),
            TestMailbox::new("Archive/2026", "\\HasNoChildren", 13, 40, Some(7)),
        ]))
        .await;
        let mut source = connect(&server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = service(&database, &dir);
        let account = account(&database).await;

        let report = discover_and_persist_mailboxes(&mut source, &service, account)
            .await
            .unwrap();
        assert_eq!(report.discovered, 3);
        assert_eq!(report.updated, 0);
        assert!(report.removed.is_empty());

        let stored = database.list_mailboxes(account).await.unwrap();
        assert_eq!(stored.len(), 3);
        let inbox = stored.iter().find(|m| m.remote_name == "INBOX").unwrap();
        assert_eq!(inbox.delimiter.as_deref(), Some("/"));
        assert_eq!(inbox.uidvalidity, Some(11));
        assert_eq!(inbox.uidnext, Some(20));
        assert_eq!(inbox.highest_modseq, Some(5));
        assert!(inbox.attributes.has_no_children);

        let archive = stored.iter().find(|m| m.remote_name == "Archive").unwrap();
        assert!(archive.attributes.has_children);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn skips_and_reports_upstream_mailbox_with_conflicting_local_path() {
        let server = spawn_tls(TestServerOptions {
            delimiter: ".".to_string(),
            mailboxes: vec![
                TestMailbox::new("INBOX", "\\HasNoChildren", 11, 20, None),
                TestMailbox::new("INBOX.Sub", "\\HasNoChildren", 12, 30, None),
            ],
            ..TestServerOptions::default()
        })
        .await;
        let mut source = connect(&server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = service(&database, &dir);
        let account = account(&database).await;
        database
            .create_local_mailbox(account, "INBOX/Sub")
            .await
            .unwrap();

        let report = discover_and_persist_mailboxes(&mut source, &service, account)
            .await
            .unwrap();
        assert_eq!(report.discovered, 1);
        assert_eq!(report.updated, 0);
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].remote_name, "INBOX.Sub");
        assert_eq!(report.conflicts[0].local_name, "work/INBOX/Sub");
        assert_eq!(report.conflicts[0].existing_remote_name, "INBOX/Sub");

        let stored = database.list_mailboxes(account).await.unwrap();
        assert_eq!(stored.len(), 2);
        assert!(stored
            .iter()
            .any(|mailbox| mailbox.remote_name == "INBOX/Sub" && mailbox.local_only));
        assert!(!stored
            .iter()
            .any(|mailbox| mailbox.remote_name == "INBOX.Sub"));
        assert!(stored.iter().any(|mailbox| mailbox.remote_name == "INBOX"));

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn non_selectable_mailboxes_have_no_uid_state() {
        let server = spawn_tls(options(vec![
            TestMailbox::new("INBOX", "\\HasNoChildren", 1, 2, None),
            TestMailbox::new("Parent", "\\Noselect \\HasChildren", 99, 99, Some(9)),
        ]))
        .await;
        let mut source = connect(&server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = service(&database, &dir);
        let account = account(&database).await;

        discover_and_persist_mailboxes(&mut source, &service, account)
            .await
            .unwrap();
        let stored = database.list_mailboxes(account).await.unwrap();
        let parent = stored.iter().find(|m| m.remote_name == "Parent").unwrap();
        assert!(parent.attributes.no_select);
        assert!(parent.attributes.has_children);
        assert_eq!(parent.uidvalidity, None);
        assert_eq!(parent.uidnext, None);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn rediscovers_updates_and_reports_removed_mailboxes() {
        let first = spawn_tls(options(vec![
            TestMailbox::new("INBOX", "\\HasNoChildren", 1, 10, None),
            TestMailbox::new("Old", "\\HasNoChildren", 2, 20, None),
        ]))
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = service(&database, &dir);
        let account = account(&database).await;

        let mut source = connect(&first).await;
        discover_and_persist_mailboxes(&mut source, &service, account)
            .await
            .unwrap();

        let second = spawn_tls(options(vec![TestMailbox::new(
            "INBOX",
            "\\HasNoChildren",
            1,
            15,
            None,
        )]))
        .await;
        let mut source = connect(&second).await;
        let report = discover_and_persist_mailboxes(&mut source, &service, account)
            .await
            .unwrap();
        assert_eq!(report.discovered, 0);
        assert_eq!(report.updated, 1);
        assert_eq!(report.removed, vec!["Old".to_string()]);

        let stored = database.list_mailboxes(account).await.unwrap();
        assert_eq!(stored.len(), 2);
        let inbox = stored.iter().find(|m| m.remote_name == "INBOX").unwrap();
        assert_eq!(inbox.uidnext, Some(15));

        database.close().await.unwrap();
    }
}
