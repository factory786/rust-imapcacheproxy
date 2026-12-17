use std::collections::BTreeSet;

use crate::error::{Error, Result};

use super::model::{Flags, MailboxId};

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
    fn flag_update_requires_flags_for_add_and_remove() {
        assert!(FlagUpdate::new(vec![1], FlagUpdateMode::Add, Flags::default()).is_err());
        assert!(FlagUpdate::new(vec![1], FlagUpdateMode::Remove, Flags::default()).is_err());
        assert!(FlagUpdate::new(vec![1], FlagUpdateMode::Replace, Flags::default()).is_ok());

        let flags = Flags {
            seen: true,
            ..Flags::default()
        };
        assert!(FlagUpdate::new(vec![1], FlagUpdateMode::Add, flags).is_ok());
        assert!(FlagUpdate::new(vec![0], FlagUpdateMode::Replace, Flags::default()).is_err());
        assert!(FlagUpdate::new(vec![1, 1], FlagUpdateMode::Replace, Flags::default()).is_err());
    }
}
