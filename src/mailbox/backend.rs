use crate::error::Result;

use super::model::{AccountId, Mailbox, MailboxId, Message};

/// Aggregate counters for a selected mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxStatus {
    pub messages: u32,
    pub recent: u32,
    pub unseen: u32,
    pub uidnext: u32,
    pub uidvalidity: u32,
    pub highest_modseq: Option<u64>,
}

/// Result of a content request.
///
/// `NotCached` means the message is known but its content is not available
/// locally. It is deliberately distinct from "message does not exist", so a
/// cache miss is never reported as a missing message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageContent {
    Available(Vec<u8>),
    NotCached,
}

/// Protocol-independent mailbox API.
///
/// This is the boundary shared by the client-facing IMAP adapter and the
/// upstream synchronization engine. It is intentionally synchronous at this
/// stage; the async execution model will be decided when a front-facing IMAP
/// server is selected.
pub trait MailboxBackend: Send + Sync {
    /// List the mailboxes known for an account.
    fn list_mailboxes(&self, account: AccountId) -> Result<Vec<Mailbox>>;

    /// Return mailbox counters from local state.
    fn mailbox_status(&self, mailbox: MailboxId) -> Result<MailboxStatus>;

    /// Return metadata for a message, or `None` when it is not known locally.
    fn message_metadata(&self, mailbox: MailboxId, uid: u32) -> Result<Option<Message>>;

    /// Return message content, or `NotCached` when the message is known but its
    /// content is not stored locally.
    fn message_content(&self, mailbox: MailboxId, uid: u32) -> Result<MessageContent>;
}
