mod backend;
mod model;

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
