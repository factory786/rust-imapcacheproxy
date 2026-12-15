use std::collections::BTreeSet;

use crate::error::{Error, Result};

use super::model::{AccountId, Flags, Mailbox, MailboxId, Message, MessageSection};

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

/// Result of opening a mailbox for a client session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxSelection {
    pub mailbox: Mailbox,
    pub read_only: bool,
}

/// Inclusive UID range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UidRange {
    pub start: u32,
    pub end: u32,
}

impl UidRange {
    pub fn new(start: u32, end: u32) -> Result<Self> {
        if start == 0 || end == 0 {
            return Err(Error::InvalidData(
                "UID range bounds must be non-zero".to_string(),
            ));
        }
        if start > end {
            return Err(Error::InvalidData(format!(
                "UID range start {start} exceeds end {end}"
            )));
        }
        Ok(Self { start, end })
    }

    pub const fn contains(self, uid: u32) -> bool {
        uid >= self.start && uid <= self.end
    }
}

/// Project-owned search filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchFilter {
    All,
    Unseen,
    Seen,
    Flagged,
    Deleted,
    Draft,
    Answered,
    Recent,
    From(String),
    To(String),
    Cc(String),
    Subject(String),
    Body(String),
    Header { name: String, value: String },
    Since(i64),
    Before(i64),
    On(i64),
    Larger(u64),
    Smaller(u64),
    Keyword(String),
    Unkeyword(String),
}

/// Project-owned search request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub filters: Vec<SearchFilter>,
    pub uid_range: Option<UidRange>,
}

impl SearchQuery {
    pub fn new(filters: Vec<SearchFilter>, uid_range: Option<UidRange>) -> Result<Self> {
        let query = Self { filters, uid_range };
        query.validate()?;
        Ok(query)
    }

    pub fn validate(&self) -> Result<()> {
        if self.filters.is_empty() {
            return Err(Error::InvalidData(
                "search query must contain at least one filter".to_string(),
            ));
        }
        for filter in &self.filters {
            match filter {
                SearchFilter::From(value)
                | SearchFilter::To(value)
                | SearchFilter::Cc(value)
                | SearchFilter::Subject(value)
                | SearchFilter::Body(value)
                | SearchFilter::Keyword(value)
                | SearchFilter::Unkeyword(value) => validate_search_text("search text", value)?,
                SearchFilter::Header { name, value } => {
                    validate_search_text("header name", name)?;
                    validate_search_text("header value", value)?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn validate_search_text(label: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(Error::InvalidData(format!("{label} must not be empty")));
    }
    Ok(())
}

/// UIDs matching a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub mailbox: MailboxId,
    pub uidvalidity: u32,
    pub uids: Vec<u32>,
    /// False when locally missing headers or body text could change the result.
    pub complete: bool,
}

/// A requested FETCH item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchItem {
    Metadata,
    Flags,
    Headers,
    Content,
    Section(MessageSection),
}

/// A FETCH request scoped to one mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    pub uids: Vec<u32>,
    pub items: Vec<FetchItem>,
}

impl FetchRequest {
    pub fn new(uids: Vec<u32>, items: Vec<FetchItem>) -> Result<Self> {
        validate_uids(&uids)?;
        if items.is_empty() {
            return Err(Error::InvalidData(
                "fetch request must contain at least one item".to_string(),
            ));
        }
        Ok(Self { uids, items })
    }
}

/// A fetched content section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedContent {
    pub section: MessageSection,
    pub content: MessageContent,
}

/// A fetched message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedMessage {
    pub uid: u32,
    pub metadata: Option<Message>,
    pub content: Vec<FetchedContent>,
}

/// How a flag update is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagUpdateMode {
    Add,
    Remove,
    Replace,
}

/// A flag update request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagUpdate {
    pub uids: Vec<u32>,
    pub mode: FlagUpdateMode,
    pub flags: Flags,
}

impl FlagUpdate {
    pub fn new(uids: Vec<u32>, mode: FlagUpdateMode, flags: Flags) -> Result<Self> {
        validate_uids(&uids)?;
        if mode != FlagUpdateMode::Replace && flags.is_empty() {
            return Err(Error::InvalidData(
                "add/remove flag updates must contain at least one flag".to_string(),
            ));
        }
        Ok(Self { uids, mode, flags })
    }
}

/// Copy or move request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferRequest {
    pub source: MailboxId,
    pub destination: MailboxId,
    pub uids: Vec<u32>,
}

impl TransferRequest {
    pub fn new(source: MailboxId, destination: MailboxId, uids: Vec<u32>) -> Result<Self> {
        validate_uids(&uids)?;
        Ok(Self {
            source,
            destination,
            uids,
        })
    }
}

/// Delete request: marks messages `\Deleted` and optionally expunges them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteRequest {
    pub mailbox: MailboxId,
    pub uids: Vec<u32>,
    pub expunge: bool,
}

impl DeleteRequest {
    pub fn new(mailbox: MailboxId, uids: Vec<u32>, expunge: bool) -> Result<Self> {
        validate_uids(&uids)?;
        Ok(Self {
            mailbox,
            uids,
            expunge,
        })
    }
}

/// Expunge request. `None` means all messages marked `\Deleted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpungeRequest {
    pub mailbox: MailboxId,
    pub uids: Option<Vec<u32>>,
}

impl ExpungeRequest {
    pub fn new(mailbox: MailboxId, uids: Option<Vec<u32>>) -> Result<Self> {
        if let Some(uids) = &uids {
            validate_uids(uids)?;
        }
        Ok(Self { mailbox, uids })
    }
}

fn validate_uids(uids: &[u32]) -> Result<()> {
    if uids.is_empty() {
        return Err(Error::InvalidData("UID list must not be empty".to_string()));
    }
    if uids.contains(&0) {
        return Err(Error::InvalidData("UID must not be zero".to_string()));
    }
    let unique: BTreeSet<u32> = uids.iter().copied().collect();
    if unique.len() != uids.len() {
        return Err(Error::InvalidData(
            "UID list must not contain duplicates".to_string(),
        ));
    }
    Ok(())
}

/// Protocol-independent mailbox API.
///
/// This is the boundary shared by the client-facing IMAP adapter and the
/// upstream synchronization engine. It is intentionally synchronous at this
/// stage; the async execution model will be decided when the front-facing IMAP
/// session layer is implemented.
pub trait MailboxBackend: Send + Sync {
    /// List the mailboxes known for an account.
    fn list_mailboxes(&self, account: AccountId) -> Result<Vec<Mailbox>>;

    /// Return mailbox counters from local state.
    fn mailbox_status(&self, mailbox: MailboxId) -> Result<MailboxStatus>;

    /// Open a mailbox for a client session.
    fn open_mailbox(&self, mailbox: MailboxId, read_only: bool) -> Result<MailboxSelection>;

    /// Search messages using project-owned criteria.
    fn search_messages(&self, mailbox: MailboxId, query: &SearchQuery) -> Result<SearchResult>;

    /// Return metadata for a message, or `None` when it is not known locally.
    fn message_metadata(&self, mailbox: MailboxId, uid: u32) -> Result<Option<Message>>;

    /// Fetch metadata and/or content for a set of UIDs.
    fn fetch_messages(
        &self,
        mailbox: MailboxId,
        request: &FetchRequest,
    ) -> Result<Vec<FetchedMessage>>;

    /// Return message content, or `NotCached` when the message is known but its
    /// content is not stored locally.
    fn message_content(&self, mailbox: MailboxId, uid: u32) -> Result<MessageContent>;

    /// Apply a flag update.
    fn update_flags(&self, mailbox: MailboxId, update: &FlagUpdate) -> Result<()>;

    /// Copy messages to another mailbox.
    fn copy_messages(&self, request: &TransferRequest) -> Result<()>;

    /// Move messages to another mailbox.
    fn move_messages(&self, request: &TransferRequest) -> Result<()>;

    /// Mark messages as deleted and optionally expunge them.
    fn delete_messages(&self, request: &DeleteRequest) -> Result<()>;

    /// Expunge messages, returning the UIDs that were removed.
    fn expunge_messages(&self, request: &ExpungeRequest) -> Result<Vec<u32>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_range_validates_and_contains() {
        let range = UidRange::new(2, 5).unwrap();
        assert!(range.contains(2));
        assert!(range.contains(5));
        assert!(!range.contains(1));
        assert!(!range.contains(6));
        assert!(UidRange::new(0, 5).is_err());
        assert!(UidRange::new(5, 2).is_err());
    }

    #[test]
    fn search_query_rejects_empty_filters_and_blank_text() {
        assert!(SearchQuery::new(Vec::new(), None).is_err());
        assert!(SearchQuery::new(vec![SearchFilter::From("  ".into())], None).is_err());
        assert!(SearchQuery::new(
            vec![SearchFilter::Header {
                name: String::new(),
                value: "x".into()
            }],
            None
        )
        .is_err());
        assert!(SearchQuery::new(vec![SearchFilter::All], None).is_ok());
    }

    #[test]
    fn fetch_request_rejects_empty_zero_and_duplicate_uids() {
        assert!(FetchRequest::new(Vec::new(), vec![FetchItem::Metadata]).is_err());
        assert!(FetchRequest::new(vec![0], vec![FetchItem::Metadata]).is_err());
        assert!(FetchRequest::new(vec![1, 1], vec![FetchItem::Metadata]).is_err());
        assert!(FetchRequest::new(vec![1], Vec::new()).is_err());
        assert!(FetchRequest::new(vec![1], vec![FetchItem::Metadata]).is_ok());
    }

    #[test]
    fn flag_update_requires_flags_for_add_and_remove() {
        assert!(FlagUpdate::new(vec![1], FlagUpdateMode::Add, Flags::default()).is_err());
        assert!(FlagUpdate::new(vec![1], FlagUpdateMode::Remove, Flags::default()).is_err());
        assert!(FlagUpdate::new(vec![1], FlagUpdateMode::Replace, Flags::default()).is_ok());

        let flags = Flags {
            seen: true,
            ..Flags::default()
        };
        assert!(FlagUpdate::new(vec![1], FlagUpdateMode::Add, flags).is_ok());
    }

    #[test]
    fn transfer_and_delete_requests_reject_empty_uids() {
        let mailbox = MailboxId::new(1);
        assert!(TransferRequest::new(mailbox, MailboxId::new(2), Vec::new()).is_err());
        assert!(DeleteRequest::new(mailbox, Vec::new(), true).is_err());
        assert!(ExpungeRequest::new(mailbox, Some(Vec::new())).is_err());
        assert!(ExpungeRequest::new(mailbox, None).is_ok());
    }

    #[test]
    fn message_section_validates_mime_part_ids() {
        assert!(MessageSection::mime_part("1.2").is_ok());
        assert!(MessageSection::mime_part("").is_err());
        assert!(MessageSection::mime_part("1..2").is_err());
        assert_eq!(MessageSection::Full, MessageSection::Full);
    }
}
