mod api;
mod model;
mod namespace;

pub use api::{FlagUpdate, FlagUpdateMode, SearchFilter, SearchQuery, SearchResult, UidRange};
pub use model::{
    Account, AccountId, AccountStatus, AuthReference, ContentAvailability, Envelope, Flags,
    Mailbox, MailboxAttributes, MailboxId, Message, MessageId, MessageIdentity, MessageSection,
    MimePart, MimeStructure, SpecialUse, SyncState, SyncStatus, TlsConfig, TlsMode,
};
pub use namespace::{
    local_mailbox_name, local_mailbox_segment, remote_mailbox_name, split_local_mailbox_name,
    NAMESPACE_SEPARATOR,
};
