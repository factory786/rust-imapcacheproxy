use std::fmt;

/// Project-owned error type used across subsystem boundaries.
///
/// Variants are intentionally coarse at this stage. They exist so callers can
/// distinguish invalid input, missing data, unavailable content, and storage
/// failures without depending on a specific dependency's error type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Invalid configuration detected during startup validation.
    Config(String),
    /// A domain value failed validation.
    InvalidData(String),
    /// The requested record does not exist.
    NotFound(String),
    /// The record exists but the requested content is not available locally.
    Unavailable(String),
    /// A persistent storage operation failed.
    Storage(String),
    /// A metadata database operation failed.
    Database(String),
    /// The requested operation is not supported by this implementation.
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Config(message) => write!(f, "configuration error: {message}"),
            Error::InvalidData(message) => write!(f, "invalid data: {message}"),
            Error::NotFound(message) => write!(f, "not found: {message}"),
            Error::Unavailable(message) => write!(f, "unavailable: {message}"),
            Error::Storage(message) => write!(f, "storage error: {message}"),
            Error::Database(message) => write!(f, "database error: {message}"),
            Error::Unsupported(message) => write!(f, "unsupported: {message}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_error_reports_context() {
        let error = Error::Unsupported("MIME section".to_string());
        assert!(error.to_string().contains("unsupported"));
        assert!(error.to_string().contains("MIME section"));
    }
}
