//! Read-only boundary between the synchronization engine and an upstream IMAP
//! source.
//!
//! The interface is deliberately independent of any IMAP client library. A
//! concrete implementation is selected in Milestone 4.

pub mod client;
pub mod connection;
pub mod credentials;
pub mod discovery;
pub mod fetch;
pub mod limiter;
pub mod qresync;
pub mod retry;
pub mod scheduler;
pub mod session_pool;
pub mod sync;
pub mod tls;

#[cfg(test)]
pub(crate) mod test_server;

use crate::error::Result;
use crate::mailbox::{AccountId, Envelope, Flags, MailboxAttributes, MailboxId, MimeStructure};

pub use client::{ImapUpstream, DEFAULT_MAX_MESSAGE_SIZE_BYTES};
pub use connection::{connect, ImapClient, UpstreamConnectionConfig};
pub use credentials::{
    environment_key, CredentialProvider, EnvironmentCredentialProvider, PromptCredentialProvider,
    UpstreamCredential,
};
pub use discovery::{discover_and_persist_mailboxes, DiscoveryConflict, DiscoveryReport};
pub use fetch::{
    fetch_and_store_message, get_or_fetch_message_content,
    get_or_fetch_message_content_coordinated, load_cached_content, process_pending_body_downloads,
    BodyDownloadReport, ContentFetchCoordinator, FetchReport, RetrievedContent,
};
pub use limiter::ConnectionLimiter;
pub use qresync::{select_qresync, QresyncRequest, QresyncSelection};
pub use retry::{retry_operation, RetryPolicy};
pub use scheduler::{SchedulerConfig, SyncJob, SyncJobKind, SyncScheduler};
pub use session_pool::{AccountEndpointConfig, ConnectionSlot, SessionLease, SessionPool};
pub use sync::{
    is_transient_network_error, sync_account, sync_account_on_idle, sync_configured_accounts,
    sync_configured_accounts_with_limiter, sync_configured_accounts_with_pool,
    sync_configured_accounts_with_scheduler, sync_demanded_mailbox,
    sync_demanded_mailbox_with_pool, AccountSyncContext, AccountSyncOutcome, AccountSyncReport,
    CachePolicy, DEFAULT_BODY_DOWNLOAD_WINDOW, DEFAULT_CONNECTION_TIMEOUT,
    DEFAULT_METADATA_BATCH_SIZE,
};
pub use tls::TlsConnectorFactory;

/// Capabilities reported by an upstream IMAP server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpstreamCapabilities {
    pub condstore: bool,
    pub qresync: bool,
    pub idle: bool,
    pub move_support: bool,
    pub uidplus: bool,
    pub starttls: bool,
    pub login_disabled: bool,
    pub xoauth2: bool,
    pub oauthbearer: bool,
}

/// Result of waiting for an upstream IDLE change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleOutcome {
    Changed,
    Timeout,
    ManualInterrupt,
}

/// UID state reported when a mailbox is selected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpstreamMailboxStatus {
    pub exists: u32,
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highest_modseq: Option<u64>,
}

/// A mailbox discovered on the upstream server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMailbox {
    pub remote_name: String,
    /// Hierarchy delimiter reported by LIST; `None` means a flat namespace.
    pub delimiter: Option<String>,
    pub attributes: MailboxAttributes,
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highest_modseq: Option<u64>,
}

/// Flags retrieved for a remote message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFlagUpdate {
    pub uid: u32,
    pub flags: Flags,
}

/// Metadata retrieved for a remote message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMessageMetadata {
    pub uid: u32,
    pub flags: Flags,
    pub internal_date: Option<i64>,
    pub size: u64,
    pub envelope: Option<Envelope>,
    pub headers: Option<String>,
    pub mime: Option<MimeStructure>,
}

/// Complete content retrieved for a remote message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMessageContent {
    pub uid: u32,
    pub content: Vec<u8>,
}

/// Read-only upstream IMAP source used by the synchronization engine.
pub trait UpstreamSource: Send + Sync {
    /// Discover the server's capabilities.
    fn capabilities(&self) -> Result<UpstreamCapabilities>;

    /// List the mailboxes visible to an account.
    fn list_mailboxes(&self, account: AccountId) -> Result<Vec<RemoteMailbox>>;

    /// Fetch metadata for a set of UIDs in one mailbox.
    fn fetch_metadata(
        &self,
        mailbox: MailboxId,
        uids: &[u32],
    ) -> Result<Vec<RemoteMessageMetadata>>;

    /// Fetch the complete raw content of one message.
    fn fetch_content(&self, mailbox: MailboxId, uid: u32) -> Result<RemoteMessageContent>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubSource;

    impl UpstreamSource for StubSource {
        fn capabilities(&self) -> Result<UpstreamCapabilities> {
            Ok(UpstreamCapabilities::default())
        }

        fn list_mailboxes(&self, _account: AccountId) -> Result<Vec<RemoteMailbox>> {
            Ok(Vec::new())
        }

        fn fetch_metadata(
            &self,
            _mailbox: MailboxId,
            _uids: &[u32],
        ) -> Result<Vec<RemoteMessageMetadata>> {
            Ok(Vec::new())
        }

        fn fetch_content(&self, _mailbox: MailboxId, uid: u32) -> Result<RemoteMessageContent> {
            Ok(RemoteMessageContent {
                uid,
                content: Vec::new(),
            })
        }
    }

    #[test]
    fn upstream_capabilities_default_to_disabled() {
        let capabilities = UpstreamCapabilities::default();
        assert!(!capabilities.condstore);
        assert!(!capabilities.qresync);
        assert!(!capabilities.idle);
        assert!(!capabilities.move_support);
        assert!(!capabilities.uidplus);
        assert!(!capabilities.starttls);
        assert!(!capabilities.login_disabled);
        assert!(!capabilities.xoauth2);
        assert!(!capabilities.oauthbearer);
    }

    #[test]
    fn upstream_source_is_object_safe() {
        let source: Box<dyn UpstreamSource> = Box::new(StubSource);
        assert!(source.list_mailboxes(AccountId::new(1)).unwrap().is_empty());
        assert!(!source.capabilities().unwrap().qresync);
    }
}
