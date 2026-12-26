//! Account synchronization for upstream accounts.

use std::collections::BTreeSet;

use futures_util::future::join_all;

use crate::error::{Error, Result};
use crate::mailbox::{Account, AccountId, Mailbox};
use crate::service::MailboxService;

use super::credentials::CredentialProvider;
use super::discovery::discover_and_persist_mailboxes;
use super::limiter::ConnectionLimiter;
use super::qresync::select_qresync;
use super::tls::TlsConnectorFactory;
use super::{ImapUpstream, UpstreamCapabilities, UpstreamConnectionConfig};

/// Default number of UIDs requested in one metadata FETCH.
pub const DEFAULT_METADATA_BATCH_SIZE: usize = 200;

/// Default window for proactive complete-body downloads.
pub const DEFAULT_BODY_DOWNLOAD_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(90 * 24 * 60 * 60);

/// Default timeout for opening an upstream connection.
pub const DEFAULT_CONNECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Maximum time spent on one mailbox before rotating to the next one.
pub const DEFAULT_MAILBOX_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Body caching policy for proactive downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CachePolicy {
    Lazy,
    Recent(std::time::Duration),
    Background,
    Full,
    Hybrid(std::time::Duration),
}

impl Default for CachePolicy {
    fn default() -> Self {
        Self::Hybrid(DEFAULT_BODY_DOWNLOAD_WINDOW)
    }
}

/// Shared dependencies for account synchronization.
pub struct AccountSyncContext<'a> {
    pub service: &'a MailboxService,
    pub batch_size: usize,
    mailbox_timeout: Option<std::time::Duration>,
    cache_policy_override: Option<CachePolicy>,
}

impl<'a> AccountSyncContext<'a> {
    pub fn new(service: &'a MailboxService) -> Self {
        Self {
            service,
            batch_size: DEFAULT_METADATA_BATCH_SIZE,
            mailbox_timeout: Some(DEFAULT_MAILBOX_TIMEOUT),
            cache_policy_override: None,
        }
    }

    /// Override the per-mailbox time slice. `None` disables the time slice.
    pub fn with_mailbox_timeout(mut self, timeout: Option<std::time::Duration>) -> Self {
        self.mailbox_timeout = timeout;
        self
    }

    pub fn with_cache_policy(mut self, policy: CachePolicy) -> Self {
        self.cache_policy_override = Some(policy);
        self
    }

    /// Override the recent-message body window. `None` downloads all bodies.
    pub fn with_body_download_window(self, window: Option<std::time::Duration>) -> Self {
        self.with_cache_policy(match window {
            Some(window) => CachePolicy::Recent(window),
            None => CachePolicy::Full,
        })
    }

    #[cfg(test)]
    fn should_download_body(&self, internal_date: Option<i64>, now: i64) -> bool {
        if let Some(policy) = self.cache_policy_override {
            return cache_policy_allows(policy, internal_date, now);
        }
        crate::config::EffectiveMailboxPolicy::default()
            .should_download_proactively(internal_date, now)
    }

    fn should_download_body_for(
        &self,
        account: AccountId,
        mailbox: &Mailbox,
        internal_date: Option<i64>,
        now: i64,
    ) -> bool {
        if let Some(policy) = self.cache_policy_override {
            return cache_policy_allows(policy, internal_date, now);
        }
        self.service
            .policy_for(account, &mailbox.remote_name)
            .should_download_proactively(internal_date, now)
    }
}

fn cache_policy_allows(policy: CachePolicy, internal_date: Option<i64>, now: i64) -> bool {
    let window = match policy {
        CachePolicy::Lazy => return false,
        CachePolicy::Background | CachePolicy::Full => return true,
        CachePolicy::Recent(window) | CachePolicy::Hybrid(window) => window,
    };
    internal_date
        .map(|date| date >= now.saturating_sub(window.as_secs() as i64))
        .unwrap_or(true)
}

/// Summary of one account synchronization pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSyncReport {
    pub account: AccountId,
    pub capabilities: UpstreamCapabilities,
    pub mailboxes: usize,
    pub messages: usize,
    pub scheduled_downloads: usize,
    pub flags_updated: usize,
    pub deleted: usize,
    pub operations_replayed: usize,
    pub operations_conflicted: usize,
    pub failed_mailboxes: Vec<String>,
}

/// Result of one account in a multi-account synchronization run.
#[derive(Debug)]
pub struct AccountSyncOutcome {
    pub account: AccountId,
    pub result: Result<AccountSyncReport>,
}

/// Connection data needed to open a short-lived QRESYNC selection.
pub struct QresyncAccess<'a> {
    pub config: &'a UpstreamConnectionConfig,
    pub username: &'a str,
    pub auth_reference: &'a crate::mailbox::AuthReference,
    pub credentials: &'a dyn CredentialProvider,
    pub tls: &'a TlsConnectorFactory,
}

/// Connect and synchronize every configured account concurrently.
///
/// Each account owns its own connection and failure, so a slow or failing
/// account does not serialize the others.
pub async fn sync_configured_accounts(
    service: &MailboxService,
    credentials: &dyn CredentialProvider,
    tls: &TlsConnectorFactory,
    accounts: &[Account],
) -> Vec<AccountSyncOutcome> {
    let limiter = ConnectionLimiter::new();
    sync_configured_accounts_with_limiter(service, credentials, tls, accounts, &limiter).await
}

/// Connect and synchronize accounts while enforcing per-account connection
/// limits across concurrent runs.
pub async fn sync_configured_accounts_with_limiter(
    service: &MailboxService,
    credentials: &dyn CredentialProvider,
    tls: &TlsConnectorFactory,
    accounts: &[Account],
    limiter: &ConnectionLimiter,
) -> Vec<AccountSyncOutcome> {
    let futures = accounts.iter().map(|account| async move {
        let _permit = match limiter.acquire(account.id, account.connection_limit).await {
            Ok(permit) => permit,
            Err(error) => {
                return AccountSyncOutcome {
                    account: account.id,
                    result: Err(error),
                }
            }
        };
        let mut result = connect_and_sync(service, credentials, tls, account).await;
        if result
            .as_ref()
            .err()
            .is_some_and(is_transient_network_error)
        {
            log::warn!(
                "account {} synchronization hit a transient upstream failure: {}; retrying with a fresh connection",
                account.name,
                result.as_ref().err().map(ToString::to_string).unwrap_or_default()
            );
            result = connect_and_sync(service, credentials, tls, account).await;
        }
        AccountSyncOutcome {
            account: account.id,
            result,
        }
    });
    join_all(futures).await
}

async fn connect_and_sync(
    service: &MailboxService,
    credentials: &dyn CredentialProvider,
    tls: &TlsConnectorFactory,
    account: &Account,
) -> Result<AccountSyncReport> {
    let config = connection_config(account);
    let mut source =
        ImapUpstream::connect(&config, &account.username, &account.auth, credentials, tls).await?;
    let context = AccountSyncContext::new(service);
    let access = QresyncAccess {
        config: &config,
        username: &account.username,
        auth_reference: &account.auth,
        credentials,
        tls,
    };
    let result = sync_account_with_qresync(&mut source, &context, account, Some(&access)).await;
    let _ = source.logout().await;
    result
}

async fn reconnect(source: &mut ImapUpstream, access: &QresyncAccess<'_>) -> Result<()> {
    *source = ImapUpstream::connect(
        access.config,
        access.username,
        access.auth_reference,
        access.credentials,
        access.tls,
    )
    .await?;
    Ok(())
}

fn operation_error(error: Error, operation: &str) -> Error {
    match error {
        Error::Network(message) => Error::Network(format!("{operation}: {message}")),
        other => other,
    }
}

fn is_mailbox_timeout(error: Option<&Error>) -> bool {
    matches!(
        error,
        Some(Error::Protocol(message))
            if message.starts_with("mailbox ") && message.contains("synchronization exceeded")
    )
}

fn is_transient_network_error(error: &Error) -> bool {
    let Error::Network(message) = error else {
        return false;
    };
    let message = message.to_ascii_lowercase();
    [
        "broken pipe",
        "connection reset",
        "connection lost",
        "connection closed",
        "closed the connection",
        "unexpected eof",
        "peer closed connection",
        "close_notify",
        "timed out",
    ]
    .iter()
    .any(|fragment| message.contains(fragment))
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

/// Wait for IDLE and synchronize when the upstream reports a change.
///
/// A timeout leaves the session reusable for periodic polling. Errors from
/// IDLE are returned so the caller can reconnect or fall back to polling.
pub async fn sync_account_on_idle(
    source: ImapUpstream,
    context: &AccountSyncContext<'_>,
    account: &Account,
    idle_timeout: std::time::Duration,
) -> Result<(ImapUpstream, super::IdleOutcome, Option<AccountSyncReport>)> {
    let (mut source, outcome) = source.idle_wait(idle_timeout).await?;
    let report = if outcome == super::IdleOutcome::Changed {
        Some(sync_account(&mut source, context, account).await?)
    } else {
        None
    };
    Ok((source, outcome, report))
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
    sync_account_with_qresync(source, context, account, None).await
}

async fn sync_account_with_qresync(
    source: &mut ImapUpstream,
    context: &AccountSyncContext<'_>,
    account: &Account,
    qresync: Option<&QresyncAccess<'_>>,
) -> Result<AccountSyncReport> {
    let capabilities = source
        .capabilities()
        .await
        .map_err(|error| operation_error(error, "CAPABILITY"))?;
    discover_and_persist_mailboxes(source, context.service, account.id)
        .await
        .map_err(|error| operation_error(error, "discover mailboxes"))?;
    let replay = crate::sync::replay_pending_operations(
        context.service,
        account.id,
        &mut crate::sync::operations::ImapOperationApplier(source),
    )
    .await?;
    let mut mailboxes = context
        .service
        .list_account_mailboxes(account.id)
        .await
        .map_err(|error| operation_error(error, "load local mailboxes"))?;
    order_mailboxes_for_sync(&mut mailboxes);

    let mut report = AccountSyncReport {
        account: account.id,
        capabilities,
        mailboxes: 0,
        messages: 0,
        scheduled_downloads: 0,
        flags_updated: 0,
        deleted: 0,
        operations_replayed: replay.completed,
        operations_conflicted: replay.conflicts,
        failed_mailboxes: Vec::new(),
    };

    let mut failures = Vec::new();
    for mailbox in mailboxes
        .iter()
        .filter(|mailbox| !mailbox.local_only && !mailbox.attributes.no_select)
    {
        context
            .service
            .mark_mailbox_sync_started(mailbox.id)
            .await?;
        log::debug!(
            "account {}: synchronizing mailbox {}",
            account.id.get(),
            mailbox.remote_name
        );
        let mut result =
            sync_mailbox_bounded(source, context, account.id, mailbox, capabilities, qresync)
                .await
                .map_err(|error| {
                    operation_error(error, &format!("sync mailbox {}", mailbox.remote_name))
                });
        if matches!(result.as_ref().err(), Some(Error::Network(_))) {
            if let Some(access) = qresync {
                log::warn!(
                    "mailbox {} synchronization lost the upstream connection; reconnecting and retrying once",
                    mailbox.remote_name
                );
                reconnect(source, access).await?;
                result = sync_mailbox_bounded(
                    source,
                    context,
                    account.id,
                    mailbox,
                    capabilities,
                    qresync,
                )
                .await
                .map_err(|error| {
                    operation_error(error, &format!("sync mailbox {}", mailbox.remote_name))
                });
            }
        }
        if is_mailbox_timeout(result.as_ref().err()) {
            let Some(access) = qresync else {
                return Err(Error::Protocol(format!(
                    "mailbox {} timed out and cannot be reset without a reconnect",
                    mailbox.remote_name
                )));
            };
            log::warn!(
                "mailbox {} reached its time slice; reconnecting before the next mailbox",
                mailbox.remote_name
            );
            reconnect(source, access).await?;
        }
        match result {
            Ok(result) => {
                context
                    .service
                    .mark_mailbox_sync_completed(
                        mailbox.id,
                        result.status.uidnext,
                        result.status.highest_modseq,
                    )
                    .await?;
                if mailbox.sync_state.last_successful.is_none() || result.messages > 0 {
                    log::info!(
                        "account {}: mailbox {} synchronized ({} new message(s), {} body download(s) queued)",
                        account.id.get(),
                        mailbox.remote_name,
                        result.messages,
                        result.scheduled
                    );
                }
                report.mailboxes += 1;
                report.messages += result.messages;
                report.scheduled_downloads += result.scheduled;
                report.flags_updated += result.flags_updated;
                report.deleted += result.deleted;
            }
            Err(error) => {
                context
                    .service
                    .mark_mailbox_sync_failed(mailbox.id, &error.to_string())
                    .await?;
                if let Ok(cursor) = context.service.load_mailbox_cursor(mailbox.id).await {
                    let _ = context
                        .service
                        .save_mailbox_cursor(mailbox.id, cursor, "failed", Some(&error.to_string()))
                        .await;
                }
                log::warn!(
                    "mailbox {} synchronization failed: {error}; continuing with the next mailbox",
                    mailbox.remote_name
                );
                failures.push(format!("{}: {error}", mailbox.remote_name));
                if matches!(error, Error::Network(_)) {
                    if let Some(access) = qresync {
                        log::warn!(
                            "mailbox {} synchronization still failed after reconnect; continuing with a fresh connection",
                            mailbox.remote_name
                        );
                        reconnect(source, access).await?;
                        continue;
                    }
                }
                if matches!(
                    error,
                    Error::Authentication(_) | Error::Network(_) | Error::Tls(_)
                ) {
                    return Err(error);
                }
            }
        }
    }
    if !failures.is_empty() {
        log::warn!(
            "account {}: {} mailbox(es) failed to synchronize: {}",
            account.id.get(),
            failures.len(),
            failures.join("; ")
        );
        report.failed_mailboxes = failures;
    }
    Ok(report)
}

struct MailboxSyncResult {
    messages: usize,
    scheduled: usize,
    flags_updated: usize,
    deleted: usize,
    status: super::UpstreamMailboxStatus,
}

/// Rotate the first mailbox on each pass so a slow mailbox cannot starve later ones.
fn order_mailboxes_for_sync(mailboxes: &mut [Mailbox]) {
    mailboxes.sort_by(|left, right| {
        let left_inbox = left.remote_name.eq_ignore_ascii_case("INBOX");
        let right_inbox = right.remote_name.eq_ignore_ascii_case("INBOX");
        left.sync_state
            .last_attempted
            .unwrap_or(0)
            .cmp(&right.sync_state.last_attempted.unwrap_or(0))
            .then_with(|| left_inbox.cmp(&right_inbox))
            .then_with(|| {
                left.sync_state
                    .last_successful
                    .is_some()
                    .cmp(&right.sync_state.last_successful.is_some())
            })
            .then_with(|| left.remote_name.cmp(&right.remote_name))
    });
}

async fn sync_mailbox_bounded(
    source: &mut ImapUpstream,
    context: &AccountSyncContext<'_>,
    account: AccountId,
    mailbox: &Mailbox,
    capabilities: UpstreamCapabilities,
    qresync: Option<&QresyncAccess<'_>>,
) -> Result<MailboxSyncResult> {
    let Some(limit) = context.mailbox_timeout else {
        return sync_mailbox(source, context, account, mailbox, capabilities, qresync).await;
    };
    match tokio::time::timeout(
        limit,
        sync_mailbox(source, context, account, mailbox, capabilities, qresync),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err(Error::Protocol(format!(
            "mailbox {} synchronization exceeded {} seconds",
            mailbox.remote_name,
            limit.as_secs()
        ))),
    }
}

async fn sync_mailbox(
    source: &mut ImapUpstream,
    context: &AccountSyncContext<'_>,
    account: AccountId,
    mailbox: &crate::mailbox::Mailbox,
    capabilities: UpstreamCapabilities,
    qresync: Option<&QresyncAccess<'_>>,
) -> Result<MailboxSyncResult> {
    let status = source.select_mailbox(&mailbox.remote_name).await?;
    let uidvalidity = status.uidvalidity.ok_or_else(|| {
        Error::Protocol(format!(
            "mailbox {} did not report UIDVALIDITY",
            mailbox.remote_name
        ))
    })?;
    let mut cursor = context.service.load_mailbox_cursor(mailbox.id).await?;
    if cursor.last_uid_checked.is_none() {
        cursor.last_uid_checked = context
            .service
            .max_message_uid(mailbox, uidvalidity)
            .await?;
    }

    let vanished = match (capabilities.qresync, cursor.highest_modseq, qresync) {
        (true, Some(modseq), Some(access)) => Some(
            select_qresync(&super::QresyncRequest {
                config: access.config,
                username: access.username,
                auth_reference: access.auth_reference,
                credentials: access.credentials,
                tls: access.tls,
                mailbox: &mailbox.remote_name,
                uidvalidity,
                modseq,
            })
            .await?
            .vanished,
        ),
        _ => None,
    };

    let new_uids = source.search_uids_since(cursor.last_uid_checked).await?;
    let mut messages = 0;
    let mut scheduled = 0;
    let batch_size = context.batch_size.max(1);
    let now = crate::database::now_epoch();
    for chunk in new_uids.chunks(batch_size) {
        let metadata = source.fetch_metadata(chunk).await?;
        for remote in metadata {
            context
                .service
                .reconcile_pending_append(mailbox, &remote)
                .await?;
            let message = context
                .service
                .upsert_message_metadata(mailbox, &remote)
                .await?;
            if !message.content.is_complete()
                && context.should_download_body_for(account, mailbox, message.internal_date, now)
                && context
                    .service
                    .enqueue_body_download(account, mailbox.id, message.id)
                    .await?
            {
                scheduled += 1;
            }
            messages += 1;
        }
    }

    let upstream_uids = if vanished.is_some() {
        Vec::new()
    } else {
        source.search_all_uids().await?
    };
    let flag_updates = if capabilities.condstore {
        match cursor.highest_modseq {
            Some(modseq) => source.fetch_flags_changed_since(modseq).await?,
            None => source.fetch_flags(&upstream_uids).await?,
        }
    } else {
        source.fetch_flags(&upstream_uids).await?
    };
    let pending_flags = context.service.pending_flag_uids(mailbox.id).await?;
    let mut flags_updated = 0;
    for update in flag_updates {
        if pending_flags.contains(&update.uid) {
            continue;
        }
        if context
            .service
            .apply_remote_flags(mailbox, uidvalidity, update.uid, &update.flags)
            .await?
        {
            flags_updated += 1;
        }
    }

    let mut deleted = 0;
    if let Some(vanished) = vanished {
        for uid in vanished {
            if context
                .service
                .find_message_in_mailbox(mailbox, uidvalidity, uid)
                .await?
                .is_some()
                && context
                    .service
                    .delete_message_by_uid(mailbox, uidvalidity, uid)
                    .await?
                    .is_some()
            {
                deleted += 1;
            }
        }
    } else {
        let upstream_set: BTreeSet<u32> = upstream_uids.iter().copied().collect();
        let local_uids = context
            .service
            .list_message_uids(mailbox, uidvalidity)
            .await?;
        for uid in local_uids {
            if upstream_set.contains(&uid) {
                continue;
            }
            if context
                .service
                .find_message_in_mailbox(mailbox, uidvalidity, uid)
                .await?
                .is_some()
                && context
                    .service
                    .delete_message_by_uid(mailbox, uidvalidity, uid)
                    .await?
                    .is_some()
            {
                deleted += 1;
            }
        }
    }

    let next_cursor = crate::database::MailboxSyncCursor {
        last_uid_checked: new_uids
            .last()
            .copied()
            .or(upstream_uids.last().copied())
            .or(cursor.last_uid_checked),
        highest_modseq: status.highest_modseq.or(cursor.highest_modseq),
    };
    context
        .service
        .save_mailbox_cursor(mailbox.id, next_cursor, "idle", None)
        .await?;

    Ok(MailboxSyncResult {
        messages,
        scheduled,
        flags_updated,
        deleted,
        status,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use crate::config::{
        AccountConfig, MailboxPolicyConfig, PolicyRegistry, SecurityMode, UpstreamConfig,
    };
    use crate::database::{Database, DatabaseConfig};
    use crate::mailbox::{AccountId, AuthReference, TlsMode};
    use crate::server::{bind, ServerConfig, StaticAuthenticator};
    use crate::service::MailboxService;
    use crate::storage::{FilesystemMessageStore, MessageStore};
    use crate::upstream::credentials::StaticCredentialProvider;
    use crate::upstream::test_server::{spawn_tls, TestMailbox, TestServer, TestServerOptions};
    use crate::upstream::{TlsConnectorFactory, UpstreamConnectionConfig};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::net::TcpStream;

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

    async fn database(dir: &TestDir) -> Arc<Database> {
        let config = DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
        let database = Database::connect(&config).await.unwrap();
        database.run_migrations().await.unwrap();
        Arc::new(database)
    }

    fn make_service(database: &Arc<Database>, dir: &TestDir) -> MailboxService {
        let store: Arc<dyn MessageStore> =
            Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        MailboxService::new(Arc::clone(database), store)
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

    #[test]
    fn mailbox_order_rotates_away_from_the_last_attempted_mailbox() {
        let mailbox = |name: &str, attempted: Option<i64>, successful: Option<i64>| Mailbox {
            id: crate::mailbox::MailboxId::new(1),
            account: crate::mailbox::AccountId::new(1),
            remote_name: name.to_string(),
            delimiter: Some("/".to_string()),
            attributes: crate::mailbox::MailboxAttributes::default(),
            uidvalidity: Some(1),
            uidnext: Some(1),
            highest_modseq: None,
            sync_state: crate::mailbox::SyncState {
                last_successful: successful,
                last_attempted: attempted,
                status: crate::mailbox::SyncStatus::Idle,
                last_error: None,
            },
            local_only: false,
        };
        let mut mailboxes = vec![
            mailbox("INBOX", Some(300), Some(200)),
            mailbox("Sent Items", None, None),
            mailbox("Archive", Some(100), Some(50)),
        ];
        order_mailboxes_for_sync(&mut mailboxes);
        assert_eq!(
            mailboxes
                .iter()
                .map(|mailbox| mailbox.remote_name.as_str())
                .collect::<Vec<_>>(),
            ["Sent Items", "Archive", "INBOX"]
        );

        let mut first_pass = vec![
            mailbox("INBOX", None, None),
            mailbox("Sent Items", None, None),
            mailbox("Archive", None, None),
        ];
        order_mailboxes_for_sync(&mut first_pass);
        assert_eq!(
            first_pass
                .iter()
                .map(|mailbox| mailbox.remote_name.as_str())
                .collect::<Vec<_>>(),
            ["Archive", "Sent Items", "INBOX"]
        );
    }

    #[tokio::test]
    async fn one_mailbox_failure_does_not_stop_later_mailboxes() {
        let server = spawn_tls(TestServerOptions {
            mailboxes: vec![
                TestMailbox::new("Archive", "\\HasNoChildren", 1, 10, Some(1)),
                TestMailbox::new("INBOX", "\\HasNoChildren", 2, 20, Some(2)),
                TestMailbox::new("Sent Items", "\\HasNoChildren", 3, 30, Some(3)),
            ],
            uids: vec![101],
            fail_examine: vec!["Archive".to_string()],
            ..TestServerOptions::default()
        })
        .await;
        let mut source = connect(&server).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (work, _) = accounts(&database, server.addr.port(), 993).await;
        let context = AccountSyncContext::new(&service);

        let report = sync_account(&mut source, &context, &work).await.unwrap();
        assert_eq!(report.failed_mailboxes.len(), 1);
        assert!(
            report.failed_mailboxes[0].contains("Archive"),
            "failure should name the mailbox"
        );

        let mailboxes = database.list_mailboxes(work.id).await.unwrap();
        assert_eq!(mailboxes.len(), 3);
        let archive = mailboxes
            .iter()
            .find(|mailbox| mailbox.remote_name == "Archive")
            .unwrap();
        assert_eq!(
            archive.sync_state.status,
            crate::mailbox::SyncStatus::Failed
        );
        for name in ["INBOX", "Sent Items"] {
            let mailbox = mailboxes
                .iter()
                .find(|mailbox| mailbox.remote_name == name)
                .unwrap();
            assert_eq!(mailbox.sync_state.status, crate::mailbox::SyncStatus::Idle);
            assert!(
                database
                    .find_message_in_mailbox(mailbox, mailbox.uidvalidity.unwrap(), 101)
                    .await
                    .unwrap()
                    .is_some(),
                "mailbox {name} should have synchronized after Archive failed"
            );
        }
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn transient_mailbox_disconnect_is_retried_on_a_fresh_connection() {
        let server = spawn_tls(TestServerOptions {
            close_on_fetch_once: true,
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (work, _) = accounts(&database, server.addr.port(), 993).await;
        let credentials = StaticCredentialProvider::new("secret");
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();

        let report = connect_and_sync(&service, &credentials, &tls, &work)
            .await
            .unwrap();
        assert_eq!(report.mailboxes, 1);
        assert_eq!(report.messages, 1);

        let mailboxes = database.list_mailboxes(work.id).await.unwrap();
        let inbox = mailboxes
            .iter()
            .find(|mailbox| mailbox.remote_name == "INBOX")
            .unwrap();
        assert_eq!(inbox.sync_state.status, crate::mailbox::SyncStatus::Idle);
        assert!(database
            .find_message_in_mailbox(inbox, inbox.uidvalidity.unwrap(), 101)
            .await
            .unwrap()
            .is_some());
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn network_failure_in_one_mailbox_reconnects_and_syncs_later_mailboxes() {
        let server = spawn_tls(TestServerOptions {
            mailboxes: vec![
                TestMailbox::new("Broken", r"\HasNoChildren", 1, 10, Some(1)),
                TestMailbox::new("INBOX", r"\HasNoChildren", 2, 20, Some(2)),
                TestMailbox::new("Later", r"\HasNoChildren", 3, 30, Some(3)),
            ],
            uids: vec![101],
            close_on_fetch_mailboxes: vec!["Broken".to_string()],
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (work, _) = accounts(&database, server.addr.port(), 993).await;
        let credentials = StaticCredentialProvider::new("secret");
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();

        let report = connect_and_sync(&service, &credentials, &tls, &work)
            .await
            .unwrap();
        assert_eq!(report.failed_mailboxes.len(), 1);
        assert!(
            report.failed_mailboxes[0].contains("Broken"),
            "{:?}",
            report.failed_mailboxes
        );

        let mailboxes = database.list_mailboxes(work.id).await.unwrap();
        let broken = mailboxes
            .iter()
            .find(|mailbox| mailbox.remote_name == "Broken")
            .unwrap();
        assert_eq!(broken.sync_state.status, crate::mailbox::SyncStatus::Failed);
        for name in ["INBOX", "Later"] {
            let mailbox = mailboxes
                .iter()
                .find(|mailbox| mailbox.remote_name == name)
                .unwrap();
            assert_eq!(mailbox.sync_state.status, crate::mailbox::SyncStatus::Idle);
            assert!(
                database
                    .find_message_in_mailbox(mailbox, mailbox.uidvalidity.unwrap(), 101)
                    .await
                    .unwrap()
                    .is_some(),
                "mailbox {name} should have synchronized after reconnecting"
            );
        }
        database.close().await.unwrap();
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
        let service = make_service(&database, &dir);
        let (work, personal) = accounts(&database, 993, 993).await;
        let context = AccountSyncContext::new(&service);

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
        assert_eq!(repeated.messages, 0);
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
        let service = make_service(&database, &dir);
        let _ = accounts(
            &database,
            work_server.addr.port(),
            personal_server.addr.port(),
        )
        .await;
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

        let outcomes = sync_configured_accounts(&service, &credentials, &tls, &configured).await;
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

    async fn sync_one(
        service: &MailboxService,
        account: &Account,
        server: &TestServer,
    ) -> AccountSyncReport {
        let mut source = connect(server).await;
        let context = AccountSyncContext::new(service);
        sync_account(&mut source, &context, account).await.unwrap()
    }

    async fn inbox(database: &Database, account: &Account) -> crate::mailbox::Mailbox {
        database
            .list_mailboxes(account.id)
            .await
            .unwrap()
            .into_iter()
            .find(|mailbox| mailbox.remote_name == "INBOX")
            .unwrap()
    }

    struct LocalClient {
        reader: BufReader<OwnedReadHalf>,
        writer: OwnedWriteHalf,
    }

    impl LocalClient {
        async fn connect(addr: std::net::SocketAddr) -> Self {
            let stream = TcpStream::connect(addr).await.unwrap();
            let (reader, writer) = stream.into_split();
            Self {
                reader: BufReader::new(reader),
                writer,
            }
        }

        async fn line(&mut self) -> String {
            let mut line = String::new();
            self.reader.read_line(&mut line).await.unwrap();
            line
        }

        async fn command(&mut self, tag: &str, command: &str) -> String {
            self.writer.write_all(command.as_bytes()).await.unwrap();
            self.writer.write_all(b"\r\n").await.unwrap();
            self.writer.flush().await.unwrap();
            self.read_until(tag).await
        }

        async fn read_until(&mut self, tag: &str) -> String {
            let mut output = String::new();
            loop {
                let line = self.line().await;
                output.push_str(&line);
                if let Some(length) = literal_length(&line) {
                    let mut bytes = vec![0u8; length];
                    self.reader.read_exact(&mut bytes).await.unwrap();
                    output.push_str(&String::from_utf8_lossy(&bytes));
                }
                if line.starts_with(&format!("{tag} ")) {
                    break;
                }
            }
            output
        }
    }

    fn literal_length(line: &str) -> Option<usize> {
        let end = line.trim_end_matches(['\r', '\n']);
        let start = end.rfind('{')?;
        if !end.ends_with('}') {
            return None;
        }
        end[start + 1..end.len() - 1].parse().ok()
    }

    #[tokio::test]
    async fn incremental_sync_adds_only_new_messages() {
        let first_server = spawn_tls(TestServerOptions {
            uids: vec![101],
            ..TestServerOptions::default()
        })
        .await;
        let second_server = spawn_tls(TestServerOptions {
            uids: vec![101, 102],
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (account, _) = accounts(&database, 993, 993).await;

        let first = sync_one(&service, &account, &first_server).await;
        assert_eq!(first.messages, 1);
        let second = sync_one(&service, &account, &second_server).await;
        assert_eq!(second.messages, 1);
        assert_eq!(second.scheduled_downloads, 1);
        let mailbox = inbox(&database, &account).await;
        assert_eq!(
            database
                .list_message_uids(&mailbox, mailbox.uidvalidity.unwrap())
                .await
                .unwrap(),
            vec![101, 102]
        );

        let cursor = database.load_mailbox_cursor(mailbox.id).await.unwrap();
        assert_eq!(cursor.last_uid_checked, Some(102));
        assert_eq!(cursor.highest_modseq, Some(7));

        let repeated = sync_one(&service, &account, &second_server).await;
        assert_eq!(repeated.messages, 0);
        assert_eq!(
            database
                .list_message_uids(&mailbox, mailbox.uidvalidity.unwrap())
                .await
                .unwrap(),
            vec![101, 102]
        );

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn repeated_sync_does_not_duplicate_messages() {
        let server = spawn_tls(TestServerOptions {
            uids: vec![101, 102],
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (account, _) = accounts(&database, 993, 993).await;

        let first = sync_one(&service, &account, &server).await;
        assert_eq!(first.messages, 2);
        let second = sync_one(&service, &account, &server).await;
        assert_eq!(second.messages, 0);

        let mailbox = inbox(&database, &account).await;
        assert_eq!(
            database
                .list_message_uids(&mailbox, mailbox.uidvalidity.unwrap())
                .await
                .unwrap(),
            vec![101, 102]
        );
        assert_eq!(
            database
                .list_messages(&mailbox, mailbox.uidvalidity.unwrap())
                .await
                .unwrap()
                .len(),
            2
        );
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn qresync_vanished_uids_remove_local_messages() {
        let first_server = spawn_tls(TestServerOptions {
            mailboxes: vec![TestMailbox::new(
                "INBOX",
                "\\HasNoChildren",
                1,
                103,
                Some(7),
            )],
            uids: vec![101, 102],
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (account, _) = accounts(&database, first_server.addr.port(), 993).await;
        let first = sync_one(&service, &account, &first_server).await;
        assert_eq!(first.messages, 2);

        let second_server = spawn_tls(TestServerOptions {
            mailboxes: vec![TestMailbox::new(
                "INBOX",
                "\\HasNoChildren",
                1,
                103,
                Some(8),
            )],
            uids: vec![101, 102],
            vanished: vec![102],
            ..TestServerOptions::default()
        })
        .await;
        let config = UpstreamConnectionConfig {
            host: "localhost".to_string(),
            port: second_server.addr.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("localhost".to_string()),
            allow_plaintext: false,
            connection_timeout: std::time::Duration::from_secs(5),
        };
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![second_server.certificate.clone()])
                .unwrap();
        let credentials = StaticCredentialProvider::new("secret");
        let mut source = connect(&second_server).await;
        let context = AccountSyncContext::new(&service);
        let access = QresyncAccess {
            config: &config,
            username: "user@example.com",
            auth_reference: &account.auth,
            credentials: &credentials,
            tls: &tls,
        };
        let report = sync_account_with_qresync(&mut source, &context, &account, Some(&access))
            .await
            .unwrap();
        assert_eq!(report.deleted, 1);
        let mailbox = inbox(&database, &account).await;
        assert!(database
            .find_message_in_mailbox(&mailbox, 1, 102)
            .await
            .unwrap()
            .is_none());
        assert!(database
            .find_message_in_mailbox(&mailbox, 1, 101)
            .await
            .unwrap()
            .is_some());
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn local_only_mailboxes_are_not_synchronized() {
        let server = spawn_tls(TestServerOptions {
            mailboxes: vec![TestMailbox::new("INBOX", "\\HasNoChildren", 1, 10, Some(1))],
            uids: vec![101],
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (account, _) = accounts(&database, 993, 993).await;

        let created = service
            .create_mailbox(&[account.id], "Queue")
            .await
            .unwrap();
        assert!(created.mailbox.local_only);

        let report = sync_one(&service, &account, &server).await;
        assert_eq!(report.mailboxes, 1);

        let resolved = service
            .resolve_mailbox(&[account.id], "Queue")
            .await
            .unwrap();
        assert!(resolved.mailbox.local_only);
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn fallback_sync_without_condstore_reconciles_flags() {
        let first_server = spawn_tls(TestServerOptions {
            capabilities: "IMAP4rev1".to_string(),
            mailboxes: vec![TestMailbox::new("INBOX", "\\HasNoChildren", 1, 102, None)],
            uids: vec![101],
            flags: "\\Seen".to_string(),
            ..TestServerOptions::default()
        })
        .await;
        let second_server = spawn_tls(TestServerOptions {
            capabilities: "IMAP4rev1".to_string(),
            mailboxes: vec![TestMailbox::new("INBOX", "\\HasNoChildren", 1, 102, None)],
            uids: vec![101],
            flags: "\\Seen \\Flagged".to_string(),
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (account, _) = accounts(&database, 993, 993).await;

        sync_one(&service, &account, &first_server).await;
        let second = sync_one(&service, &account, &second_server).await;
        assert!(second.flags_updated >= 1);

        let mailbox = inbox(&database, &account).await;
        let message = database
            .find_message_in_mailbox(&mailbox, mailbox.uidvalidity.unwrap(), 101)
            .await
            .unwrap()
            .unwrap();
        assert!(message.flags.flagged);
        assert_eq!(
            database
                .load_mailbox_cursor(mailbox.id)
                .await
                .unwrap()
                .highest_modseq,
            None
        );

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn incremental_sync_updates_flags_and_removes_deleted_messages() {
        let first_server = spawn_tls(TestServerOptions {
            uids: vec![101, 102],
            flags: "\\Seen".to_string(),
            ..TestServerOptions::default()
        })
        .await;
        let second_server = spawn_tls(TestServerOptions {
            uids: vec![101],
            flags: "\\Seen \\Flagged".to_string(),
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (account, _) = accounts(&database, 993, 993).await;

        sync_one(&service, &account, &first_server).await;
        let second = sync_one(&service, &account, &second_server).await;
        assert_eq!(second.messages, 0);
        assert_eq!(second.deleted, 1);
        assert!(second.flags_updated >= 1);

        let mailbox = inbox(&database, &account).await;
        let uidvalidity = mailbox.uidvalidity.unwrap();
        let kept = database
            .find_message_in_mailbox(&mailbox, uidvalidity, 101)
            .await
            .unwrap()
            .unwrap();
        assert!(kept.flags.flagged);
        assert!(database
            .find_message_in_mailbox(&mailbox, uidvalidity, 102)
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            database
                .pending_body_downloads(account.id)
                .await
                .unwrap()
                .len(),
            1
        );

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn uidvalidity_change_invalidates_local_generation() {
        let first_server = spawn_tls(TestServerOptions {
            mailboxes: vec![TestMailbox::new(
                "INBOX",
                "\\HasNoChildren",
                1,
                102,
                Some(7),
            )],
            uids: vec![101],
            ..TestServerOptions::default()
        })
        .await;
        let second_server = spawn_tls(TestServerOptions {
            mailboxes: vec![TestMailbox::new(
                "INBOX",
                "\\HasNoChildren",
                2,
                202,
                Some(8),
            )],
            uids: vec![201],
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (account, _) = accounts(&database, 993, 993).await;

        sync_one(&service, &account, &first_server).await;
        let second = sync_one(&service, &account, &second_server).await;
        assert_eq!(second.messages, 1);

        let mailbox = inbox(&database, &account).await;
        assert_eq!(mailbox.uidvalidity, Some(2));
        assert!(database
            .find_message_in_mailbox(&mailbox, 1, 101)
            .await
            .unwrap()
            .is_none());
        assert!(database
            .find_message_in_mailbox(&mailbox, 2, 201)
            .await
            .unwrap()
            .is_some());

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn idle_change_triggers_synchronization() {
        let server = spawn_tls(TestServerOptions {
            idle_events: vec!["* 1 EXISTS".to_string()],
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (account, _) = accounts(&database, 993, 993).await;
        let context = AccountSyncContext::new(&service);
        let source = connect(&server).await;

        let (mut source, outcome, report) = sync_account_on_idle(
            source,
            &context,
            &account,
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(outcome, crate::upstream::IdleOutcome::Changed);
        assert_eq!(report.unwrap().messages, 1);
        assert!(source.capabilities().await.unwrap().idle);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn idle_timeout_leaves_session_usable_for_polling() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (account, _) = accounts(&database, 993, 993).await;
        let context = AccountSyncContext::new(&service);
        let source = connect(&server).await;

        let (mut source, outcome, report) = sync_account_on_idle(
            source,
            &context,
            &account,
            std::time::Duration::from_millis(50),
        )
        .await
        .unwrap();
        assert_eq!(outcome, crate::upstream::IdleOutcome::Timeout);
        assert!(report.is_none());

        let report = sync_account(&mut source, &context, &account).await.unwrap();
        assert_eq!(report.messages, 1);

        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoint_survives_restart_and_resumes_sync() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let dir = TestDir::new();
        let db = database(&dir).await;
        let service = make_service(&db, &dir);
        let (account, _) = accounts(&db, 993, 993).await;
        sync_one(&service, &account, &server).await;

        let mailbox = inbox(&db, &account).await;
        let checkpoint = db.load_mailbox_checkpoint(mailbox.id).await.unwrap();
        assert_eq!(checkpoint.cursor.last_uid_checked, Some(101));
        assert_eq!(checkpoint.cursor.highest_modseq, Some(7));
        assert_eq!(checkpoint.sync_status.as_deref(), Some("idle"));
        assert!(checkpoint.last_successful_sync.is_some());
        assert!(checkpoint.last_attempted_sync.is_some());
        db.close().await.unwrap();

        let reopened = database(&dir).await;
        let reopened_service = make_service(&reopened, &dir);
        let restored = reopened.load_mailbox_checkpoint(mailbox.id).await.unwrap();
        assert_eq!(restored.cursor, checkpoint.cursor);
        let report = sync_one(&reopened_service, &account, &server).await;
        assert_eq!(report.messages, 0);
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn failed_checkpoint_preserves_last_success_and_error() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let dir = TestDir::new();
        let db = database(&dir).await;
        let service = make_service(&db, &dir);
        let (account, _) = accounts(&db, 993, 993).await;
        sync_one(&service, &account, &server).await;

        let mailbox = inbox(&db, &account).await;
        let successful = db.load_mailbox_checkpoint(mailbox.id).await.unwrap();
        db.save_mailbox_cursor(mailbox.id, successful.cursor, "failed", Some("boom"))
            .await
            .unwrap();
        let failed = db.load_mailbox_checkpoint(mailbox.id).await.unwrap();
        assert_eq!(failed.sync_status.as_deref(), Some("failed"));
        assert_eq!(failed.last_error.as_deref(), Some("boom"));
        assert_eq!(failed.last_successful_sync, successful.last_successful_sync);

        db.close().await.unwrap();
    }

    #[tokio::test]
    async fn deletion_after_restart_is_reconciled() {
        let first_server = spawn_tls(TestServerOptions {
            uids: vec![101, 102],
            ..TestServerOptions::default()
        })
        .await;
        let second_server = spawn_tls(TestServerOptions {
            uids: vec![101],
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let db = database(&dir).await;
        let service = make_service(&db, &dir);
        let (account, _) = accounts(&db, 993, 993).await;
        sync_one(&service, &account, &first_server).await;
        let mailbox = inbox(&db, &account).await;
        let uidvalidity = mailbox.uidvalidity.unwrap();
        db.close().await.unwrap();

        let reopened = database(&dir).await;
        let reopened_service = make_service(&reopened, &dir);
        let report = sync_one(&reopened_service, &account, &second_server).await;
        assert_eq!(report.deleted, 1);
        assert_eq!(
            reopened
                .list_message_uids(&mailbox, uidvalidity)
                .await
                .unwrap(),
            vec![101]
        );
        assert!(reopened
            .find_message_in_mailbox(&mailbox, uidvalidity, 102)
            .await
            .unwrap()
            .is_none());
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn recent_bodies_are_queued_and_downloaded_after_restart() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let dir = TestDir::new();
        let db = database(&dir).await;
        let service = make_service(&db, &dir);
        let (account, _) = accounts(&db, 993, 993).await;
        let report = sync_one(&service, &account, &server).await;
        assert_eq!(report.scheduled_downloads, 1);
        assert_eq!(
            db.pending_body_downloads(account.id).await.unwrap().len(),
            1
        );
        let mailbox = inbox(&db, &account).await;
        db.close().await.unwrap();

        let reopened = database(&dir).await;
        let reopened_service = make_service(&reopened, &dir);
        let mut source = connect(&server).await;
        let downloaded = super::super::process_pending_body_downloads(
            &mut source,
            &reopened_service,
            account.id,
            10,
        )
        .await
        .unwrap();
        assert_eq!(downloaded.attempted, 1);
        assert_eq!(downloaded.stored, 1);
        assert_eq!(downloaded.failed, 0);
        assert_eq!(
            server
                .body_fetches
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert!(reopened
            .pending_body_downloads(account.id)
            .await
            .unwrap()
            .is_empty());
        let message = reopened
            .find_message_in_mailbox(&mailbox, mailbox.uidvalidity.unwrap(), 101)
            .await
            .unwrap()
            .unwrap();
        assert!(message.content.is_complete());
        assert!(message.storage_reference.is_some());
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn body_window_excludes_old_messages_by_default() {
        let server = spawn_tls(TestServerOptions {
            internal_date: "15-Dec-2020 12:00:00 +0000".to_string(),
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let db = database(&dir).await;
        let service = make_service(&db, &dir);
        let (account, _) = accounts(&db, 993, 993).await;
        let report = sync_one(&service, &account, &server).await;
        assert_eq!(report.scheduled_downloads, 0);
        assert!(db
            .pending_body_downloads(account.id)
            .await
            .unwrap()
            .is_empty());

        let custom_dir = TestDir::new();
        let custom_db = database(&custom_dir).await;
        let custom_service = make_service(&custom_db, &custom_dir);
        let (custom_account, _) = accounts(&custom_db, 993, 993).await;
        let context = AccountSyncContext::new(&custom_service)
            .with_body_download_window(Some(std::time::Duration::from_secs(3650 * 24 * 60 * 60)));
        let mut source = connect(&server).await;
        let custom = sync_account(&mut source, &context, &custom_account)
            .await
            .unwrap();
        assert_eq!(custom.scheduled_downloads, 1);
        assert_eq!(
            custom_db
                .pending_body_downloads(custom_account.id)
                .await
                .unwrap()
                .len(),
            1
        );
        db.close().await.unwrap();
        custom_db.close().await.unwrap();
    }

    #[tokio::test]
    async fn mailbox_policy_controls_proactive_body_downloads() {
        let dir = TestDir::new();
        let db = database(&dir).await;
        let (account, _) = accounts(&db, 993, 993).await;
        let mailbox = db
            .upsert_mailbox(
                account.id,
                &crate::upstream::RemoteMailbox {
                    remote_name: "Archive".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: Default::default(),
                    uidvalidity: Some(1),
                    uidnext: Some(1),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap();
        let mut config = AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "localhost".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "user@example.com".to_string(),
            },
            auth_reference: "work-credentials".to_string(),
            ..AccountConfig::default()
        };
        config.mailbox_policies = vec![MailboxPolicyConfig {
            name: "Archive".to_string(),
            download_recent_days: Some(1),
            ..Default::default()
        }];
        let registry = PolicyRegistry::from_account_configs(
            &[config],
            &[("work".to_string(), account.id)],
            None,
        )
        .unwrap();
        let service = make_service(&db, &dir).with_policies(Arc::new(registry));
        let context = AccountSyncContext::new(&service);
        let now = 1_000_000_000;

        assert!(!context.should_download_body_for(
            account.id,
            &mailbox,
            Some(now - 2 * 24 * 60 * 60),
            now
        ));
        assert!(context.should_download_body_for(account.id, &mailbox, Some(now - 60), now));
        db.close().await.unwrap();
    }

    #[tokio::test]
    async fn cache_policy_selects_proactive_body_downloads() {
        let dir = TestDir::new();
        let db = database(&dir).await;
        let service = make_service(&db, &dir);
        let now = 1_000_000_000;
        let recent = now - 1;
        let old = now - 91 * 24 * 60 * 60;

        assert!(!AccountSyncContext::new(&service)
            .with_cache_policy(CachePolicy::Lazy)
            .should_download_body(Some(recent), now));
        assert!(AccountSyncContext::new(&service)
            .with_cache_policy(CachePolicy::Background)
            .should_download_body(Some(old), now));
        assert!(AccountSyncContext::new(&service)
            .with_cache_policy(CachePolicy::Full)
            .should_download_body(Some(old), now));
        assert!(AccountSyncContext::new(&service)
            .with_cache_policy(CachePolicy::Recent(std::time::Duration::from_secs(
                3650 * 24 * 60 * 60
            )))
            .should_download_body(Some(old), now));
        assert!(!AccountSyncContext::new(&service)
            .with_cache_policy(CachePolicy::Hybrid(DEFAULT_BODY_DOWNLOAD_WINDOW))
            .should_download_body(Some(old), now));
        assert_eq!(
            CachePolicy::default(),
            CachePolicy::Hybrid(DEFAULT_BODY_DOWNLOAD_WINDOW)
        );

        db.close().await.unwrap();
    }

    #[tokio::test]
    async fn acceptance_two_accounts_sync_and_serve_through_local_imap() {
        let work_server = spawn_tls(TestServerOptions::default()).await;
        let personal_server = spawn_tls(TestServerOptions {
            mailboxes: vec![TestMailbox::new("INBOX", "\\HasNoChildren", 5, 202, Some(9))],
            uids: vec![201],
            header: b"Subject: personal\r\nFrom: Personal <personal@example.com>\r\n\r\n"
                .to_vec(),
            body: b"Subject: personal\r\nFrom: Personal <personal@example.com>\r\n\r\npersonal body\r\n"
                .to_vec(),
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = Arc::new(make_service(&database, &dir));
        let (work, personal) = accounts(
            &database,
            work_server.addr.port(),
            personal_server.addr.port(),
        )
        .await;
        let mut work_source = connect(&work_server).await;
        let mut personal_source = connect(&personal_server).await;
        let context = AccountSyncContext::new(&service);
        sync_account(&mut work_source, &context, &work)
            .await
            .unwrap();
        sync_account(&mut personal_source, &context, &personal)
            .await
            .unwrap();
        crate::upstream::process_pending_body_downloads(&mut work_source, &service, work.id, 10)
            .await
            .unwrap();
        crate::upstream::process_pending_body_downloads(
            &mut personal_source,
            &service,
            personal.id,
            10,
        )
        .await
        .unwrap();
        drop(work_source);
        drop(personal_source);
        drop(work_server);
        drop(personal_server);

        let mut auth = StaticAuthenticator::new();
        auth.add_user("alice", "secret", vec![work.id, personal.id])
            .unwrap();
        let server = bind(
            ServerConfig {
                local_addr: "127.0.0.1:0".parse().unwrap(),
                ..ServerConfig::default()
            },
            service,
            Arc::new(auth),
        )
        .await
        .unwrap();

        let mut first = LocalClient::connect(server.local_addr).await;
        first.line().await;
        let mut second = LocalClient::connect(server.local_addr).await;
        second.line().await;

        let first_login = first.command("A1", "A1 LOGIN alice secret").await;
        assert!(first_login.contains("A1 OK"), "{first_login}");
        let second_login = second.command("B1", "B1 LOGIN alice secret").await;
        assert!(second_login.contains("B1 OK"), "{second_login}");

        let list = first.command("A2", "A2 LIST \"\" \"*\"").await;
        assert!(list.contains("\"work/INBOX\""), "{list}");
        assert!(list.contains("\"personal/INBOX\""), "{list}");

        let work_select = first.command("A3", "A3 SELECT \"work/INBOX\"").await;
        assert!(work_select.contains("[UIDVALIDITY 1]"), "{work_select}");
        let personal_select = second.command("B2", "B2 SELECT \"personal/INBOX\"").await;
        assert!(
            personal_select.contains("[UIDVALIDITY 5]"),
            "{personal_select}"
        );

        let (work_fetch, personal_fetch) = tokio::join!(
            first.command("A4", "A4 UID FETCH 101 (BODY.PEEK[HEADER])"),
            second.command("B3", "B3 UID FETCH 201 (BODY.PEEK[HEADER])"),
        );
        assert!(work_fetch.contains("Subject: test"), "{work_fetch}");
        assert!(
            personal_fetch.contains("Subject: personal"),
            "{personal_fetch}"
        );

        let work_body = first.command("A5", "A5 UID FETCH 101 (BODY[])").await;
        assert!(work_body.contains("body"), "{work_body}");
        let personal_body = second.command("B4", "B4 UID FETCH 201 (BODY[])").await;
        assert!(personal_body.contains("personal body"), "{personal_body}");

        server.shutdown().await.unwrap();
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn one_account_failure_does_not_stop_other_accounts() {
        let good = spawn_tls(TestServerOptions::default()).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bad_port = listener.local_addr().unwrap().port();
        drop(listener);
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (work, personal) = accounts(&database, good.addr.port(), bad_port).await;
        let work_id = work.id;
        let personal_id = personal.id;
        let credentials = StaticCredentialProvider::new("secret");
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![good.certificate.clone()]).unwrap();

        let outcomes =
            sync_configured_accounts(&service, &credentials, &tls, &[work, personal]).await;

        assert_eq!(outcomes.len(), 2);
        let work_outcome = outcomes
            .iter()
            .find(|outcome| outcome.account == work_id)
            .unwrap();
        let personal_outcome = outcomes
            .iter()
            .find(|outcome| outcome.account == personal_id)
            .unwrap();
        assert!(work_outcome.result.is_ok(), "{:?}", work_outcome.result);
        assert!(personal_outcome.result.is_err());
        assert_eq!(database.list_mailboxes(work_id).await.unwrap().len(), 1);
        database.close().await.unwrap();
    }

    #[test]
    fn transient_network_failures_are_retryable_but_auth_failures_are_not() {
        assert!(is_transient_network_error(&Error::Network(
            "Broken pipe (os error 32)".to_string()
        )));
        assert!(is_transient_network_error(&Error::Network(
            "upstream connection lost".to_string()
        )));
        assert!(!is_transient_network_error(&Error::Authentication(
            "upstream rejected the credentials".to_string()
        )));
        assert!(!is_transient_network_error(&Error::Tls(
            "certificate verification failed".to_string()
        )));
        assert!(!is_transient_network_error(&Error::Protocol(
            "upstream rejected the command".to_string()
        )));
    }

    #[tokio::test]
    async fn transient_connection_close_is_retried_with_a_fresh_connection() {
        let server = spawn_tls(TestServerOptions {
            close_after_login_once: true,
            ..TestServerOptions::default()
        })
        .await;
        let dir = TestDir::new();
        let database = database(&dir).await;
        let service = make_service(&database, &dir);
        let (work, _) = accounts(&database, server.addr.port(), server.addr.port()).await;
        let credentials = StaticCredentialProvider::new("secret");
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();

        let outcomes =
            sync_configured_accounts(&service, &credentials, &tls, std::slice::from_ref(&work))
                .await;

        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        assert_eq!(
            database.list_mailboxes(work.id).await.unwrap().len(),
            1,
            "the retry should complete discovery"
        );
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn idle_connection_failure_is_reported() {
        let server = spawn_tls(TestServerOptions {
            close_on_idle: true,
            ..TestServerOptions::default()
        })
        .await;
        let source = connect(&server).await;

        let error = source
            .idle_wait(std::time::Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Network(_)));
    }
}
