mod eviction;
mod filesystem;
mod publish;
mod recovery;
mod usage;

pub use eviction::{
    evict_content, evict_content_with_policies, EvictionCandidate, EvictionIndex, EvictionReport,
    RetentionPolicy,
};
pub use filesystem::FilesystemMessageStore;
pub use publish::{publish_message, ContentStateWriter};
pub use recovery::{
    recover_storage, ContentIndex, MessageContentRecord, RecoveryReport, COMPLETE_CONTENT_STATE,
    CONTENT_EVICTED_STATE, HEADERS_AVAILABLE_CONTENT_STATE, METADATA_ONLY_CONTENT_STATE,
};
pub use usage::{measure_storage, StorageUsageReport, UsageSnapshotStore};

use std::io::Read;

use crate::error::{Error, Result};
use crate::mailbox::{MessageId, MessageSection};

/// Opaque, path-safe reference to stored message content.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StorageReference(String);

impl StorageReference {
    /// Build a reference, rejecting values that could escape the storage root.
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.is_empty() {
            return Err(Error::InvalidData(
                "storage reference must not be empty".to_string(),
            ));
        }
        if value == "." || value == ".." {
            return Err(Error::InvalidData(
                "storage reference must not be a path traversal segment".to_string(),
            ));
        }
        if value.contains(['/', '\\', '\0']) {
            return Err(Error::InvalidData(
                "storage reference must not contain path separators or NUL".to_string(),
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Result of reading a stored message section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredContent {
    /// Content is stored and available.
    Available(Vec<u8>),
    /// The reference is known but content is not stored.
    NotCached,
    /// The storage implementation cannot serve this section.
    Unsupported(MessageSection),
}

/// Whether complete message content is present for a reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredContentStatus {
    Complete,
    Missing,
}

/// A streamed section and the exact number of bytes it yields.
pub struct SectionStream {
    pub reader: Box<dyn Read + Send>,
    pub length: u64,
}

/// Persistent storage for RFC 5322 messages.
pub trait MessageStore: Send + Sync {
    /// Atomically publish message content and return its reference.
    ///
    /// A failed or interrupted write must not be observable as complete
    /// content.
    fn store(&self, id: MessageId, content: &[u8]) -> Result<StorageReference>;

    /// Load complete content, or `None` when the reference is not present.
    fn load(&self, reference: &StorageReference) -> Result<Option<Vec<u8>>>;

    /// Open complete content as a streaming reader, or `None` when the
    /// reference is not present.
    fn open(&self, reference: &StorageReference) -> Result<Option<Box<dyn Read + Send>>>;

    /// Open a section as a streaming reader with its exact length.
    ///
    /// The default implementation declines streaming. Callers then use
    /// `read_section`, which may buffer the section.
    fn open_section(
        &self,
        _reference: &StorageReference,
        _section: &MessageSection,
    ) -> Result<Option<SectionStream>> {
        Ok(None)
    }

    /// List stored content references.
    fn list_references(&self) -> Result<Vec<StorageReference>> {
        Err(Error::Unsupported(
            "list stored content references".to_string(),
        ))
    }

    /// Remove temporary files left by interrupted writes.
    fn cleanup_temporary_files(&self) -> Result<usize> {
        Ok(0)
    }

    /// Report the size of stored content, or `None` when it is absent.
    fn content_size(&self, reference: &StorageReference) -> Result<Option<u64>> {
        Ok(self.load(reference)?.map(|content| content.len() as u64))
    }

    /// Read a byte range from complete content.
    ///
    /// Returns `None` when the reference is not present. Ranges past the end
    /// return fewer bytes, including an empty vector.
    fn read_range(
        &self,
        reference: &StorageReference,
        offset: u64,
        length: usize,
    ) -> Result<Option<Vec<u8>>> {
        let Some(content) = self.load(reference)? else {
            return Ok(None);
        };
        let start = offset.min(content.len() as u64) as usize;
        let end = start.saturating_add(length).min(content.len());
        Ok(Some(content[start..end].to_vec()))
    }

    /// Remove content. Removing absent content is not an error.
    fn remove(&self, reference: &StorageReference) -> Result<()>;

    /// Read a requested section.
    ///
    /// Implementations may return `Unsupported` for sections they cannot
    /// serve. They must not fabricate content.
    fn read_section(
        &self,
        reference: &StorageReference,
        section: &MessageSection,
    ) -> Result<StoredContent> {
        match section {
            MessageSection::Full => match self.load(reference)? {
                Some(bytes) => Ok(StoredContent::Available(bytes)),
                None => Ok(StoredContent::NotCached),
            },
            _ => Ok(StoredContent::Unsupported(section.clone())),
        }
    }

    /// Report whether complete content is present.
    fn content_status(&self, reference: &StorageReference) -> Result<StoredContentStatus> {
        match self.load(reference)? {
            Some(_) => Ok(StoredContentStatus::Complete),
            None => Ok(StoredContentStatus::Missing),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_reference_rejects_traversal() {
        assert!(StorageReference::new("..").is_err());
        assert!(StorageReference::new("a/b").is_err());
        assert!(StorageReference::new("a\\b").is_err());
        assert!(StorageReference::new("").is_err());
        assert!(StorageReference::new("a\0b").is_err());
    }

    #[test]
    fn storage_reference_accepts_plain_file_name() {
        let reference = StorageReference::new("42.eml").unwrap();
        assert_eq!(reference.as_str(), "42.eml");
    }
}
