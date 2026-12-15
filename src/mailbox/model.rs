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
}
