use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use crate::error::{Error, Result};

pub const DEFAULT_LOCAL_ADDR: &str = "127.0.0.1:1143";
pub const DEFAULT_UPSTREAM_PORT: u16 = 993;
pub const DEFAULT_DATABASE_PATH: &str = "data/imapcacheproxy.db";
pub const DEFAULT_STORAGE_PATH: &str = "data/messages";

/// Transport security used for the upstream IMAP connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityMode {
    /// Implicit TLS from the first byte (typically port 993).
    Tls,
    /// Plain connection upgraded with STARTTLS.
    StartTls,
    /// Unencrypted connection. Must be selected explicitly.
    Plaintext,
}

impl SecurityMode {
    pub fn is_encrypted(self) -> bool {
        matches!(self, SecurityMode::Tls | SecurityMode::StartTls)
    }
}

/// Upstream account connection settings.
///
/// Credential material is deliberately not part of this structure. Credential
/// storage is a separate security boundary and has not been decided yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamConfig {
    pub host: String,
    pub port: u16,
    pub security: SecurityMode,
    pub username: String,
}

impl Default for UpstreamConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: DEFAULT_UPSTREAM_PORT,
            security: SecurityMode::Tls,
            username: String::new(),
        }
    }
}

/// Retention and eviction settings. Disabled by default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetentionConfig {
    /// Evict complete message content older than this duration.
    pub content_retention: Option<Duration>,
    /// Evict oldest complete content when total storage exceeds this limit.
    pub storage_limit_bytes: Option<u64>,
}

/// Application configuration with documented defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub local_addr: SocketAddr,
    /// Required to bind the local listener to a non-loopback address.
    pub allow_external_listener: bool,
    pub upstream: UpstreamConfig,
    pub database_path: PathBuf,
    pub storage_path: PathBuf,
    pub retention: RetentionConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            local_addr: DEFAULT_LOCAL_ADDR
                .parse()
                .expect("DEFAULT_LOCAL_ADDR is a valid socket address"),
            allow_external_listener: false,
            upstream: UpstreamConfig::default(),
            database_path: PathBuf::from(DEFAULT_DATABASE_PATH),
            storage_path: PathBuf::from(DEFAULT_STORAGE_PATH),
            retention: RetentionConfig::default(),
        }
    }
}

impl Config {
    /// Validate the configuration, rejecting unsafe or incomplete settings.
    ///
    /// Validation is explicit so that unsafe defaults can never be applied
    /// silently.
    pub fn validate(&self) -> Result<()> {
        if !self.allow_external_listener && !self.local_addr.ip().is_loopback() {
            return Err(Error::Config(format!(
                "local listener {} is not a loopback address; set allow_external_listener to permit external exposure",
                self.local_addr
            )));
        }

        if self.upstream.host.trim().is_empty() {
            return Err(Error::Config("upstream host must not be empty".to_string()));
        }

        if self.upstream.host.chars().any(char::is_whitespace) {
            return Err(Error::Config(
                "upstream host must not contain whitespace".to_string(),
            ));
        }

        if self.upstream.port == 0 {
            return Err(Error::Config("upstream port must not be zero".to_string()));
        }

        if self.upstream.username.trim().is_empty() {
            return Err(Error::Config(
                "upstream username must not be empty".to_string(),
            ));
        }

        if self.database_path.as_os_str().is_empty() {
            return Err(Error::Config("database path must not be empty".to_string()));
        }

        if self.storage_path.as_os_str().is_empty() {
            return Err(Error::Config("storage path must not be empty".to_string()));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_config() -> Config {
        Config {
            upstream: UpstreamConfig {
                host: "imap.example.com".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "user@example.com".to_string(),
            },
            ..Config::default()
        }
    }

    #[test]
    fn defaults_bind_loopback_on_imap_port() {
        let config = Config::default();
        assert_eq!(config.local_addr.to_string(), DEFAULT_LOCAL_ADDR);
        assert!(config.local_addr.ip().is_loopback());
        assert_eq!(config.upstream.security, SecurityMode::Tls);
        assert!(!config.allow_external_listener);
    }

    #[test]
    fn retention_defaults_to_disabled() {
        let config = Config::default();
        assert_eq!(config.retention.content_retention, None);
        assert_eq!(config.retention.storage_limit_bytes, None);
    }

    #[test]
    fn valid_config_passes_validation() {
        assert_eq!(valid_config().validate(), Ok(()));
    }

    #[test]
    fn default_config_is_incomplete_until_upstream_is_set() {
        let err = Config::default().validate().unwrap_err();
        assert!(matches!(err, Error::Config(message) if message.contains("upstream host")));
    }

    #[test]
    fn external_listener_is_rejected_by_default() {
        let mut config = valid_config();
        config.local_addr = "0.0.0.0:1143".parse().unwrap();
        let err = config.validate().unwrap_err();
        assert!(matches!(err, Error::Config(message) if message.contains("loopback")));
    }

    #[test]
    fn external_listener_is_allowed_when_explicit() {
        let mut config = valid_config();
        config.local_addr = "0.0.0.0:1143".parse().unwrap();
        config.allow_external_listener = true;
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn zero_upstream_port_is_rejected() {
        let mut config = valid_config();
        config.upstream.port = 0;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("port")
        ));
    }

    #[test]
    fn blank_username_is_rejected() {
        let mut config = valid_config();
        config.upstream.username = "   ".to_string();
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("username")
        ));
    }

    #[test]
    fn host_with_whitespace_is_rejected() {
        let mut config = valid_config();
        config.upstream.host = "imap example.com".to_string();
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("whitespace")
        ));
    }

    #[test]
    fn empty_storage_path_is_rejected() {
        let mut config = valid_config();
        config.storage_path = PathBuf::new();
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("storage path")
        ));
    }

    #[test]
    fn security_modes_report_encryption() {
        assert!(SecurityMode::Tls.is_encrypted());
        assert!(SecurityMode::StartTls.is_encrypted());
        assert!(!SecurityMode::Plaintext.is_encrypted());
    }
}
