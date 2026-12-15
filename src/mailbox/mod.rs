mod backend;
mod model;
mod namespace;

pub use backend::{
    DeleteRequest, ExpungeRequest, FetchItem, FetchRequest, FetchedContent, FetchedMessage,
    FlagUpdate, FlagUpdateMode, MailboxBackend, MailboxSelection, MailboxStatus, MessageContent,
    SearchFilter, SearchQuery, SearchResult, TransferRequest, UidRange,
};
pub use model::{
    Account, AccountId, AccountStatus, AuthReference, ContentAvailability, Envelope, Flags,
    Mailbox, MailboxAttributes, MailboxId, Message, MessageId, MessageIdentity, MessageSection,
    MimePart, MimeStructure, SyncState, SyncStatus, TlsConfig, TlsMode,
};
pub use namespace::{local_mailbox_name, split_local_mailbox_name, NAMESPACE_SEPARATOR};
