//! Transport-neutral DTOs and request/response types for internal adapters.

use serde::{Deserialize, Serialize};

use crate::database::{
    MailboxOperation, MailboxSyncCheckpoint, MailboxSyncCursor, PendingBodyDownload,
};
use crate::error::Error;
use crate::mailbox::{
    Account, ContentAvailability, Envelope, Flags, Mailbox, MailboxAttributes, Message, MessageId,
    MimePart, MimeStructure,
};
use crate::upstream::{RemoteMailbox, RemoteMessageMetadata};

pub const SYNC_CAPABILITY: &str = "X-IMAPCACHE-SYNC";
pub const SYNC_VERSION: u32 = 1;

/// A request envelope. `request_id` makes retried mutations idempotent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncRequestEnvelope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(flatten)]
    pub request: SyncRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum SyncRequest {
    Version,
    Accounts,
    Mailboxes {
        account: u64,
    },
    MailboxUpsert {
        account: u64,
        mailbox: Box<SyncMailboxUpsert>,
    },
    SyncStart {
        mailbox: u64,
    },
    SyncComplete {
        mailbox: u64,
        uidnext: Option<u32>,
        highest_modseq: Option<u64>,
    },
    SyncFail {
        mailbox: u64,
        error: String,
    },
    Cursor {
        mailbox: u64,
    },
    CursorSet {
        mailbox: u64,
        cursor: SyncCursor,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    CursorReset {
        mailbox: u64,
    },
    MessageUpsert {
        mailbox: u64,
        message: Box<SyncMessageMetadata>,
    },
    MessageDelete {
        mailbox: u64,
        uidvalidity: u32,
        uid: u32,
    },
    FlagsApply {
        mailbox: u64,
        uidvalidity: u32,
        uid: u32,
        flags: Flags,
    },
    EventsRead {
        consumer: String,
        mailbox: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_sequence: Option<u64>,
        #[serde(default = "default_event_limit")]
        limit: u32,
    },
    EventAck {
        consumer: String,
        event: i64,
    },
    EventCheckpointReset {
        consumer: String,
        mailbox: u64,
    },
    EventAppend {
        account: u64,
        mailbox: u64,
        event_type: String,
        payload: serde_json::Value,
    },
    BodyPending {
        account: u64,
    },
    BodyComplete {
        id: i64,
    },
    BodyFail {
        id: i64,
        error: String,
    },
    OpsPending {
        account: u64,
    },
    OpsComplete {
        id: i64,
    },
    OpsRetry {
        id: i64,
        error: String,
    },
    OpsConflict {
        id: i64,
        error: String,
    },
    OpsFail {
        id: i64,
        error: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SyncResponse {
    Version {
        version: u32,
        capability: String,
    },
    Accounts {
        accounts: Vec<SyncAccount>,
    },
    Mailboxes {
        mailboxes: Vec<SyncMailbox>,
    },
    Mailbox {
        mailbox: SyncMailbox,
    },
    Cursor {
        checkpoint: SyncCheckpoint,
    },
    Message {
        message: SyncMessage,
    },
    Deleted {
        message: Option<SyncMessage>,
    },
    FlagsApplied {
        changed: bool,
    },
    Events {
        events: Vec<SyncEvent>,
        checkpoint: u64,
    },
    EventAck {
        sequence: u64,
    },
    Event {
        event: SyncEvent,
    },
    BodyPending {
        downloads: Vec<SyncBodyDownload>,
    },
    Operations {
        operations: Vec<SyncMailboxOperation>,
    },
    Ok,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "result", rename_all = "kebab-case")]
pub enum SyncOutcome {
    Ok {
        response: Box<SyncResponse>,
    },
    Error {
        kind: SyncErrorKind,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SyncErrorKind {
    Invalid,
    Conflict,
    Retryable,
    NotFound,
    Unavailable,
    Storage,
    Authentication,
    Unsupported,
    Internal,
}

impl SyncErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "INVALID",
            Self::Conflict => "CONFLICT",
            Self::Retryable => "RETRYABLE",
            Self::NotFound => "NOTFOUND",
            Self::Unavailable => "UNAVAILABLE",
            Self::Storage => "STORAGE",
            Self::Authentication => "AUTHENTICATION",
            Self::Unsupported => "UNSUPPORTED",
            Self::Internal => "INTERNAL",
        }
    }
}

impl From<&Error> for SyncErrorKind {
    fn from(error: &Error) -> Self {
        match error {
            Error::Config(_) | Error::InvalidData(_) | Error::Protocol(_) => Self::Invalid,
            Error::NotFound(_) => Self::NotFound,
            Error::Conflict(_) => Self::Conflict,
            Error::Unavailable(_) | Error::Network(_) | Error::Tls(_) => Self::Retryable,
            Error::Storage(_) | Error::Database(_) => Self::Storage,
            Error::Authentication(_) => Self::Authentication,
            Error::Unsupported(_) => Self::Unsupported,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncAccount {
    pub id: u64,
    pub name: String,
    pub upstream_host: String,
    pub upstream_port: u16,
    pub username: String,
    pub auth_reference: String,
    pub tls_mode: String,
    pub tls_server_name: Option<String>,
    pub allow_plaintext: bool,
    pub status: String,
}

impl From<Account> for SyncAccount {
    fn from(account: Account) -> Self {
        Self {
            id: account.id.get(),
            name: account.name,
            upstream_host: account.upstream_host,
            upstream_port: account.upstream_port,
            username: account.username,
            auth_reference: account.auth.as_str().to_string(),
            tls_mode: tls_mode_name(account.tls.mode).to_string(),
            tls_server_name: account.tls.server_name,
            allow_plaintext: account.tls.allow_plaintext,
            status: account_status_name(account.status).to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncMailbox {
    pub id: u64,
    pub account: u64,
    pub remote_name: String,
    pub delimiter: Option<String>,
    pub attributes: MailboxAttributes,
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highest_modseq: Option<u64>,
    pub local_only: bool,
    pub sync_status: String,
    pub last_successful_sync: Option<i64>,
    pub last_attempted_sync: Option<i64>,
    pub last_error: Option<String>,
}

impl From<Mailbox> for SyncMailbox {
    fn from(mailbox: Mailbox) -> Self {
        Self {
            id: mailbox.id.get(),
            account: mailbox.account.get(),
            remote_name: mailbox.remote_name,
            delimiter: mailbox.delimiter,
            attributes: mailbox.attributes,
            uidvalidity: mailbox.uidvalidity,
            uidnext: mailbox.uidnext,
            highest_modseq: mailbox.highest_modseq,
            local_only: mailbox.local_only,
            sync_status: sync_status_name(mailbox.sync_state.status).to_string(),
            last_successful_sync: mailbox.sync_state.last_successful,
            last_attempted_sync: mailbox.sync_state.last_attempted,
            last_error: mailbox.sync_state.last_error,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncMailboxUpsert {
    pub remote_name: String,
    #[serde(default)]
    pub delimiter: Option<String>,
    #[serde(default)]
    pub attributes: MailboxAttributes,
    #[serde(default)]
    pub uidvalidity: Option<u32>,
    #[serde(default)]
    pub uidnext: Option<u32>,
    #[serde(default)]
    pub highest_modseq: Option<u64>,
}

impl SyncMailboxUpsert {
    pub fn into_remote(self) -> RemoteMailbox {
        RemoteMailbox {
            remote_name: self.remote_name,
            delimiter: self.delimiter,
            attributes: self.attributes,
            uidvalidity: self.uidvalidity,
            uidnext: self.uidnext,
            highest_modseq: self.highest_modseq,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncMessageMetadata {
    pub uid: u32,
    #[serde(default)]
    pub flags: Flags,
    #[serde(default)]
    pub internal_date: Option<i64>,
    pub size: u64,
    #[serde(default)]
    pub envelope: Option<Envelope>,
    #[serde(default)]
    pub headers: Option<String>,
    #[serde(default)]
    pub mime: Option<MimePart>,
}

impl SyncMessageMetadata {
    pub fn into_remote(self) -> crate::error::Result<RemoteMessageMetadata> {
        let mime = match self.mime {
            Some(root) => Some(MimeStructure::new(root)?),
            None => None,
        };
        Ok(RemoteMessageMetadata {
            uid: self.uid,
            flags: self.flags,
            internal_date: self.internal_date,
            size: self.size,
            envelope: self.envelope,
            headers: self.headers,
            mime,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncMessage {
    pub id: u64,
    pub account: u64,
    pub mailbox: u64,
    pub uidvalidity: u32,
    pub uid: u32,
    pub message_id: Option<String>,
    pub internal_date: Option<i64>,
    pub size: u64,
    pub flags: Flags,
    pub envelope: Option<Envelope>,
    pub headers: Option<String>,
    pub mime: Option<MimePart>,
    pub content_state: String,
}

impl From<Message> for SyncMessage {
    fn from(message: Message) -> Self {
        Self {
            id: message.id.get(),
            account: message.identity.account().get(),
            mailbox: message.identity.mailbox().get(),
            uidvalidity: message.identity.uidvalidity(),
            uid: message.identity.uid(),
            message_id: message.message_id,
            internal_date: message.internal_date,
            size: message.size,
            flags: message.flags,
            envelope: message.envelope,
            headers: message.headers,
            mime: message.mime.as_ref().map(|mime| mime.root().clone()),
            content_state: content_state_name(message.content).to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncCursor {
    pub last_uid_checked: Option<u32>,
    pub highest_modseq: Option<u64>,
}

impl From<MailboxSyncCursor> for SyncCursor {
    fn from(cursor: MailboxSyncCursor) -> Self {
        Self {
            last_uid_checked: cursor.last_uid_checked,
            highest_modseq: cursor.highest_modseq,
        }
    }
}

impl From<SyncCursor> for MailboxSyncCursor {
    fn from(cursor: SyncCursor) -> Self {
        Self {
            last_uid_checked: cursor.last_uid_checked,
            highest_modseq: cursor.highest_modseq,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncCheckpoint {
    pub cursor: SyncCursor,
    pub last_successful_sync: Option<i64>,
    pub last_attempted_sync: Option<i64>,
    pub sync_status: Option<String>,
    pub last_error: Option<String>,
}

impl From<MailboxSyncCheckpoint> for SyncCheckpoint {
    fn from(checkpoint: MailboxSyncCheckpoint) -> Self {
        Self {
            cursor: checkpoint.cursor.into(),
            last_successful_sync: checkpoint.last_successful_sync,
            last_attempted_sync: checkpoint.last_attempted_sync,
            sync_status: checkpoint.sync_status,
            last_error: checkpoint.last_error,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncEvent {
    pub id: i64,
    pub account: u64,
    pub mailbox: u64,
    pub sequence: u64,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub created_at: i64,
}

impl From<crate::database::SyncEvent> for SyncEvent {
    fn from(event: crate::database::SyncEvent) -> Self {
        Self {
            id: event.id,
            account: event.account.get(),
            mailbox: event.mailbox.get(),
            sequence: event.sequence,
            event_type: event.event_type,
            payload: event.payload,
            created_at: event.created_at,
        }
    }
}

fn default_event_limit() -> u32 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncBodyDownload {
    pub id: i64,
    pub account: u64,
    pub mailbox: u64,
    pub message: u64,
}

impl From<PendingBodyDownload> for SyncBodyDownload {
    fn from(download: PendingBodyDownload) -> Self {
        Self {
            id: download.id,
            account: download.account.get(),
            mailbox: download.mailbox.get(),
            message: download.message.get(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncMailboxOperation {
    pub id: i64,
    pub account: u64,
    pub mailbox: u64,
    pub message: Option<u64>,
    pub operation_type: String,
    pub data: serde_json::Value,
    pub status: String,
    pub retry_count: i32,
    pub last_error: Option<String>,
}

impl From<MailboxOperation> for SyncMailboxOperation {
    fn from(operation: MailboxOperation) -> Self {
        Self {
            id: operation.id,
            account: operation.account.get(),
            mailbox: operation.mailbox.get(),
            message: operation.message.map(MessageId::get),
            operation_type: operation.operation_type,
            data: operation.data,
            status: operation.status,
            retry_count: operation.retry_count,
            last_error: operation.last_error,
        }
    }
}

fn tls_mode_name(mode: crate::mailbox::TlsMode) -> &'static str {
    match mode {
        crate::mailbox::TlsMode::StartTls => "starttls",
        crate::mailbox::TlsMode::Implicit => "implicit",
        crate::mailbox::TlsMode::Plaintext => "plaintext",
    }
}

fn account_status_name(status: crate::mailbox::AccountStatus) -> &'static str {
    match status {
        crate::mailbox::AccountStatus::Unknown => "unknown",
        crate::mailbox::AccountStatus::Active => "active",
        crate::mailbox::AccountStatus::Disabled => "disabled",
        crate::mailbox::AccountStatus::AuthenticationFailed => "authentication-failed",
        crate::mailbox::AccountStatus::Unreachable => "unreachable",
    }
}

fn sync_status_name(status: crate::mailbox::SyncStatus) -> &'static str {
    match status {
        crate::mailbox::SyncStatus::NeverSynced => "never-synced",
        crate::mailbox::SyncStatus::Idle => "idle",
        crate::mailbox::SyncStatus::InProgress => "in-progress",
        crate::mailbox::SyncStatus::Failed => "failed",
    }
}

fn content_state_name(state: ContentAvailability) -> &'static str {
    match state {
        ContentAvailability::MetadataAvailable => "metadata",
        ContentAvailability::HeadersAvailable => "headers",
        ContentAvailability::CompleteMessageAvailable => "complete",
        ContentAvailability::DownloadPending => "download-pending",
        ContentAvailability::DownloadInProgress => "download-in-progress",
        ContentAvailability::DownloadFailed => "download-failed",
        ContentAvailability::ContentEvicted => "content-evicted",
    }
}
