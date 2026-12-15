mod backend;
mod model;

pub use backend::{MailboxBackend, MailboxStatus, MessageContent};
pub use model::{
    Account, AccountId, AccountStatus, AuthReference, ContentAvailability, Envelope, Flags,
    Mailbox, MailboxAttributes, MailboxId, Message, MessageId, MessageIdentity, SyncState,
    SyncStatus, TlsConfig, TlsMode,
};
