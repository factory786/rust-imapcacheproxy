use std::collections::BTreeSet;
use std::fmt;

use crate::error::{Error, Result};

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u64);

        impl $name {
            pub const fn new(value: u64) -> Self {
                Self(value)
            }

            pub const fn get(self) -> u64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

id_type!(AccountId);
id_type!(MailboxId);
id_type!(MessageId);

/// Opaque reference to credential material.
///
/// The reference identifies where a secret is obtained; it never contains the
/// secret itself. This keeps account records safe to persist and log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthReference(String);

impl AuthReference {
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(Error::InvalidData(
                "authentication reference must not be empty".to_string(),
            ));
        }
        if value.chars().any(char::is_control) {
            return Err(Error::InvalidData(
                "authentication reference must not contain control characters".to_string(),
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Transport security for an upstream account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TlsMode {
    /// Upgrade a plain connection with STARTTLS.
    #[default]
    StartTls,
    /// Use TLS from the first byte (typically port 993).
    Implicit,
    /// Unencrypted connection. Requires explicit opt-in in `TlsConfig`.
    Plaintext,
}

/// TLS settings for an upstream account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsConfig {
    pub mode: TlsMode,
    /// Optional SNI/verification name when it differs from the connection host.
    pub server_name: Option<String>,
    /// Required to select `TlsMode::Plaintext`.
    pub allow_plaintext: bool,
}

impl TlsConfig {
    pub fn validate(&self) -> Result<()> {
        if let Some(server_name) = &self.server_name {
            if server_name.trim().is_empty() {
                return Err(Error::InvalidData(
                    "TLS server name must not be empty".to_string(),
                ));
            }
            if server_name.chars().any(char::is_whitespace) {
                return Err(Error::InvalidData(
                    "TLS server name must not contain whitespace".to_string(),
                ));
            }
        }
        if self.mode == TlsMode::Plaintext && !self.allow_plaintext {
            return Err(Error::InvalidData(
                "plaintext upstream connections require allow_plaintext".to_string(),
            ));
        }
        Ok(())
    }
}

/// Runtime status of an upstream account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AccountStatus {
    #[default]
    Unknown,
    Active,
    Disabled,
    AuthenticationFailed,
    Unreachable,
}

impl AccountStatus {
    pub const fn is_usable(self) -> bool {
        matches!(self, AccountStatus::Active)
    }
}

/// A configured upstream account.
///
/// The internal identifier is independent of the upstream username so that
/// credentials and remote naming can change without invalidating local data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    pub name: String,
    pub upstream_host: String,
    pub upstream_port: u16,
    pub username: String,
    pub auth: AuthReference,
    pub tls: TlsConfig,
    pub status: AccountStatus,
}

impl Account {
    pub fn new(
        id: AccountId,
        name: impl Into<String>,
        upstream_host: impl Into<String>,
        upstream_port: u16,
        username: impl Into<String>,
        auth: AuthReference,
        tls: TlsConfig,
    ) -> Result<Self> {
        let account = Self {
            id,
            name: name.into(),
            upstream_host: upstream_host.into(),
            upstream_port,
            username: username.into(),
            auth,
            tls,
            status: AccountStatus::Unknown,
        };
        account.validate()?;
        Ok(account)
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            return Err(Error::InvalidData(
                "account name must not be empty".to_string(),
            ));
        }
        if self.upstream_host.trim().is_empty() {
            return Err(Error::InvalidData(
                "upstream host must not be empty".to_string(),
            ));
        }
        if self.upstream_host.chars().any(char::is_whitespace) {
            return Err(Error::InvalidData(
                "upstream host must not contain whitespace".to_string(),
            ));
        }
        if self.upstream_port == 0 {
            return Err(Error::InvalidData(
                "upstream port must not be zero".to_string(),
            ));
        }
        if self.username.trim().is_empty() {
            return Err(Error::InvalidData(
                "upstream username must not be empty".to_string(),
            ));
        }
        self.tls.validate()
    }
}

/// Stable message identity: `Account + Mailbox + UIDVALIDITY + UID`.
///
/// UIDs are only unique within a mailbox and a UIDVALIDITY epoch. Sequence
/// numbers are transient and are never used as identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageIdentity {
    account: AccountId,
    mailbox: MailboxId,
    uidvalidity: u32,
    uid: u32,
}

impl MessageIdentity {
    pub fn new(account: AccountId, mailbox: MailboxId, uidvalidity: u32, uid: u32) -> Result<Self> {
        if uidvalidity == 0 {
            return Err(Error::InvalidData(
                "UIDVALIDITY must be a non-zero value".to_string(),
            ));
        }
        if uid == 0 {
            return Err(Error::InvalidData(
                "UID must be a non-zero value".to_string(),
            ));
        }
        Ok(Self {
            account,
            mailbox,
            uidvalidity,
            uid,
        })
    }

    pub const fn account(self) -> AccountId {
        self.account
    }

    pub const fn mailbox(self) -> MailboxId {
        self.mailbox
    }

    pub const fn uidvalidity(self) -> u32 {
        self.uidvalidity
    }

    pub const fn uid(self) -> u32 {
        self.uid
    }
}

impl fmt::Display for MessageIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "account={} mailbox={} uidvalidity={} uid={}",
            self.account, self.mailbox, self.uidvalidity, self.uid
        )
    }
}

/// Whether message content is available locally.
///
/// This state describes local cache availability only. It must never be used to
/// infer that a message does not exist upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentAvailability {
    /// Message metadata is known; no header or body content is cached.
    MetadataAvailable,
    /// Headers are cached but the complete message is not.
    HeadersAvailable,
    /// The complete message is cached.
    CompleteMessageAvailable,
    /// A download has been scheduled but not started.
    DownloadPending,
    /// A download is currently running.
    DownloadInProgress,
    /// The most recent download attempt failed.
    DownloadFailed,
    /// Cached content was removed by retention policy.
    ContentEvicted,
}

impl ContentAvailability {
    pub const fn is_complete(self) -> bool {
        matches!(self, ContentAvailability::CompleteMessageAvailable)
    }

    pub const fn has_headers(self) -> bool {
        matches!(
            self,
            ContentAvailability::HeadersAvailable | ContentAvailability::CompleteMessageAvailable
        )
    }

    pub const fn is_download_in_flight(self) -> bool {
        matches!(
            self,
            ContentAvailability::DownloadPending | ContentAvailability::DownloadInProgress
        )
    }

    /// True when the state was reached by eviction rather than by never
    /// downloading the content.
    pub const fn is_evicted(self) -> bool {
        matches!(self, ContentAvailability::ContentEvicted)
    }
}

/// IMAP system flags plus arbitrary keywords.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flags {
    pub seen: bool,
    pub answered: bool,
    pub flagged: bool,
    pub deleted: bool,
    pub draft: bool,
    pub recent: bool,
    pub keywords: BTreeSet<String>,
}

impl Flags {
    pub fn is_empty(&self) -> bool {
        !self.seen
            && !self.answered
            && !self.flagged
            && !self.deleted
            && !self.draft
            && !self.recent
            && self.keywords.is_empty()
    }
}

/// Mailbox attributes reported by the upstream server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MailboxAttributes {
    pub no_select: bool,
    pub marked: bool,
    pub has_children: bool,
    pub has_no_children: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SyncStatus {
    #[default]
    NeverSynced,
    Idle,
    InProgress,
    Failed,
}

/// Persisted synchronization checkpoint for a mailbox.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncState {
    /// Unix timestamp of the last successful synchronization.
    pub last_successful: Option<i64>,
    /// Unix timestamp of the last attempted synchronization.
    pub last_attempted: Option<i64>,
    pub status: SyncStatus,
    pub last_error: Option<String>,
}

/// A remote mailbox represented locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mailbox {
    pub id: MailboxId,
    pub account: AccountId,
    pub remote_name: String,
    pub attributes: MailboxAttributes,
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highest_modseq: Option<u64>,
    pub sync_state: SyncState,
}

/// Message envelope, mirroring the IMAP ENVELOPE fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Envelope {
    pub date: Option<String>,
    pub subject: Option<String>,
    pub from: Vec<String>,
    pub sender: Vec<String>,
    pub reply_to: Vec<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub in_reply_to: Option<String>,
    pub message_id: Option<String>,
}

/// A message known to the local mailbox.
///
/// Metadata and content are separate concerns: a message may be known and
/// listed while its body is not cached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub identity: MessageIdentity,
    pub message_id: Option<String>,
    /// Unix timestamp derived from the IMAP INTERNALDATE.
    pub internal_date: Option<i64>,
    pub size: u64,
    pub flags: Flags,
    pub envelope: Option<Envelope>,
    /// Raw header block, when cached.
    pub headers: Option<String>,
    pub content: ContentAvailability,
    /// Opaque storage reference, when content is cached.
    pub storage_reference: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(uidvalidity: u32, uid: u32) -> Result<MessageIdentity> {
        MessageIdentity::new(AccountId::new(1), MailboxId::new(2), uidvalidity, uid)
    }

    #[test]
    fn identity_requires_non_zero_uidvalidity_and_uid() {
        assert!(identity(0, 1).is_err());
        assert!(identity(1, 0).is_err());
        assert!(identity(1, 1).is_ok());
    }

    #[test]
    fn identity_is_scoped_by_account_mailbox_and_epoch() {
        let base = identity(10, 5).unwrap();
        assert_eq!(base.uid(), 5);
        assert_eq!(base.uidvalidity(), 10);
        assert_ne!(
            base,
            MessageIdentity::new(AccountId::new(1), MailboxId::new(2), 11, 5).unwrap()
        );
        assert_ne!(
            base,
            MessageIdentity::new(AccountId::new(9), MailboxId::new(2), 10, 5).unwrap()
        );
        assert_ne!(
            base,
            MessageIdentity::new(AccountId::new(1), MailboxId::new(3), 10, 5).unwrap()
        );
    }

    #[test]
    fn identity_display_includes_all_components() {
        let text = identity(10, 5).unwrap().to_string();
        assert!(text.contains("uidvalidity=10"));
        assert!(text.contains("uid=5"));
    }

    #[test]
    fn content_availability_predicates() {
        assert!(ContentAvailability::CompleteMessageAvailable.is_complete());
        assert!(ContentAvailability::CompleteMessageAvailable.has_headers());
        assert!(ContentAvailability::HeadersAvailable.has_headers());
        assert!(!ContentAvailability::HeadersAvailable.is_complete());
        assert!(ContentAvailability::DownloadPending.is_download_in_flight());
        assert!(ContentAvailability::DownloadInProgress.is_download_in_flight());
        assert!(ContentAvailability::ContentEvicted.is_evicted());
        assert!(!ContentAvailability::MetadataAvailable.has_headers());
        assert!(!ContentAvailability::DownloadFailed.is_complete());
    }

    #[test]
    fn metadata_only_message_has_no_content() {
        let message = Message {
            id: MessageId::new(1),
            identity: identity(10, 5).unwrap(),
            message_id: Some("<abc@example.com>".to_string()),
            internal_date: Some(1_700_000_000),
            size: 1234,
            flags: Flags::default(),
            envelope: None,
            headers: None,
            content: ContentAvailability::MetadataAvailable,
            storage_reference: None,
        };
        assert!(!message.content.has_headers());
        assert!(message.storage_reference.is_none());
    }

    #[test]
    fn default_flags_are_empty() {
        let flags = Flags::default();
        assert!(flags.is_empty());
        assert!(!flags.seen);
    }

    #[test]
    fn keyword_flags_are_not_empty() {
        let mut flags = Flags::default();
        flags.keywords.insert("$Forwarded".to_string());
        assert!(!flags.is_empty());
    }

    #[test]
    fn default_sync_state_is_never_synced() {
        let state = SyncState::default();
        assert_eq!(state.status, SyncStatus::NeverSynced);
        assert!(state.last_successful.is_none());
    }

    #[test]
    fn auth_reference_rejects_empty_or_control_values() {
        assert!(AuthReference::new("").is_err());
        assert!(AuthReference::new("   ").is_err());
        assert!(AuthReference::new("keyring\nentry").is_err());
        assert_eq!(
            AuthReference::new("keyring:imap").unwrap().as_str(),
            "keyring:imap"
        );
    }

    #[test]
    fn tls_config_rejects_plaintext_without_opt_in() {
        let config = TlsConfig {
            mode: TlsMode::Plaintext,
            ..TlsConfig::default()
        };
        assert!(config.validate().is_err());

        let config = TlsConfig {
            mode: TlsMode::Plaintext,
            allow_plaintext: true,
            ..TlsConfig::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn tls_config_rejects_blank_server_name() {
        let config = TlsConfig {
            server_name: Some("  ".to_string()),
            ..TlsConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn account_status_defaults_to_unknown() {
        assert_eq!(AccountStatus::default(), AccountStatus::Unknown);
        assert!(!AccountStatus::default().is_usable());
        assert!(AccountStatus::Active.is_usable());
    }

    #[test]
    fn account_new_validates_connection_fields() {
        let auth = AuthReference::new("keyring:imap").unwrap();
        let tls = TlsConfig::default();

        assert!(Account::new(
            AccountId::new(1),
            "",
            "imap.example.com",
            993,
            "user",
            auth.clone(),
            tls.clone()
        )
        .is_err());
        assert!(Account::new(
            AccountId::new(1),
            "primary",
            "",
            993,
            "user",
            auth.clone(),
            tls.clone()
        )
        .is_err());
        assert!(Account::new(
            AccountId::new(1),
            "primary",
            "imap example.com",
            993,
            "user",
            auth.clone(),
            tls.clone()
        )
        .is_err());
        assert!(Account::new(
            AccountId::new(1),
            "primary",
            "imap.example.com",
            0,
            "user",
            auth.clone(),
            tls.clone()
        )
        .is_err());
        assert!(Account::new(
            AccountId::new(1),
            "primary",
            "imap.example.com",
            993,
            "",
            auth.clone(),
            tls.clone()
        )
        .is_err());

        let account = Account::new(
            AccountId::new(1),
            "primary",
            "imap.example.com",
            993,
            "user",
            auth,
            tls,
        )
        .unwrap();
        assert_eq!(account.id, AccountId::new(1));
        assert_eq!(account.status, AccountStatus::Unknown);
    }
}
