mod filesystem;

pub use filesystem::FilesystemMessageStore;

use crate::error::{Error, Result};
use crate::mailbox::MessageId;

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

/// Persistent storage for complete RFC 5322 messages.
pub trait MessageStore: Send + Sync {
    /// Atomically publish message content and return its reference.
    ///
    /// A failed or interrupted write must not be observable as complete
    /// content.
    fn store(&self, id: MessageId, content: &[u8]) -> Result<StorageReference>;

    /// Load content, or `None` when the reference is not present.
    fn load(&self, reference: &StorageReference) -> Result<Option<Vec<u8>>>;

    /// Remove content. Removing absent content is not an error.
    fn remove(&self, reference: &StorageReference) -> Result<()>;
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
