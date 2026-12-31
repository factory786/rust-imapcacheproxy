//! Full application configuration loaded from one TOML file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::error::{Error, Result};

use super::accounts_file::{account_config, parse_security, AccountEntry};
use super::settings::{
    Config, GlobalSyncPolicyConfig, RetentionConfig, SmtpConfig, SmtpFallbackConfig,
    SmtpListenerConfig, DEFAULT_SMTP_LISTENER_MAX_MESSAGE_BYTES,
    DEFAULT_SMTP_LISTENER_MAX_RECIPIENTS, DEFAULT_SMTP_LISTENER_RATE_LIMIT,
    DEFAULT_SMTP_MAX_ATTEMPTS, DEFAULT_SMTP_PORT, DEFAULT_SMTP_RETRY_SECONDS,
};

#[derive(Debug, Default, Deserialize)]
struct ConfigFile {
    #[serde(default)]
    local_addr: Option<std::net::SocketAddr>,
    #[serde(default)]
    allow_external_listener: Option<bool>,
    #[serde(default)]
    local_tls_cert: Option<PathBuf>,
    #[serde(default)]
    local_tls_key: Option<PathBuf>,
    #[serde(default)]
    max_fetch_bytes: Option<u64>,
    #[serde(default)]
    max_concurrent_fetches: Option<usize>,
    #[serde(default)]
    polling_interval_seconds: Option<u64>,
    #[serde(default)]
    full_reconciliation_interval_seconds: Option<u64>,
    #[serde(default)]
    reload_interval_seconds: Option<u64>,
    #[serde(default)]
    cached_only_serving: Option<bool>,
    #[serde(default)]
    log_level: Option<String>,
    #[serde(default)]
    secret_memory_ttl_seconds: Option<u64>,
    user: Option<String>,
    data: Option<PathBuf>,
    #[serde(alias = "database-path")]
    database_path: Option<PathBuf>,
    #[serde(alias = "storage-path")]
    storage_path: Option<PathBuf>,
    #[serde(default)]
    content_retention_days: Option<u64>,
    #[serde(default)]
    storage_limit_bytes: Option<u64>,
    #[serde(default)]
    sync_policy: GlobalSyncPolicyEntry,
    #[serde(default)]
    sync_listen: Option<std::net::SocketAddr>,
    #[serde(default)]
    sync_max_literal_bytes: Option<u64>,
    #[serde(default)]
    control_socket: Option<PathBuf>,
    #[serde(default)]
    rpc_socket: Option<PathBuf>,
    #[serde(default)]
    rpc_max_frame_bytes: Option<u64>,
    #[serde(default)]
    smtp_listener: Option<SmtpListenerEntry>,
    #[serde(default)]
    smtp_fallback: Option<SmtpFallbackEntry>,
    #[serde(default)]
    accounts: Vec<AccountEntry>,
}

#[derive(Debug, Deserialize)]
struct SmtpListenerEntry {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    listen: Option<std::net::SocketAddr>,
    #[serde(default = "default_smtp_listener_security")]
    security: String,
    #[serde(default)]
    tls_cert: Option<PathBuf>,
    #[serde(default)]
    tls_key: Option<PathBuf>,
    #[serde(default = "default_smtp_listener_max_message_bytes")]
    max_message_bytes: u64,
    #[serde(default = "default_smtp_listener_max_recipients")]
    max_recipients: usize,
    #[serde(default = "default_smtp_listener_rate_limit")]
    rate_limit_per_minute: u32,
}

#[derive(Debug, Deserialize)]
struct SmtpFallbackEntry {
    #[serde(default)]
    enabled: bool,
    host: String,
    #[serde(default = "default_smtp_port")]
    port: u16,
    #[serde(default = "default_smtp_security")]
    security: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    auth_reference: String,
    from: String,
    #[serde(default)]
    tls_server_name: Option<String>,
    #[serde(default)]
    allow_plaintext: bool,
    #[serde(default = "default_smtp_max_attempts")]
    max_attempts: u32,
    #[serde(default = "default_smtp_retry_seconds")]
    retry_backoff_seconds: u64,
}

fn default_smtp_port() -> u16 {
    DEFAULT_SMTP_PORT
}

fn default_smtp_security() -> String {
    "starttls".to_string()
}

fn default_smtp_max_attempts() -> u32 {
    DEFAULT_SMTP_MAX_ATTEMPTS
}

fn default_smtp_retry_seconds() -> u64 {
    DEFAULT_SMTP_RETRY_SECONDS
}

fn default_smtp_listener_security() -> String {
    "plaintext".to_string()
}

fn default_smtp_listener_max_message_bytes() -> u64 {
    DEFAULT_SMTP_LISTENER_MAX_MESSAGE_BYTES
}

fn default_smtp_listener_max_recipients() -> usize {
    DEFAULT_SMTP_LISTENER_MAX_RECIPIENTS
}

fn default_smtp_listener_rate_limit() -> u32 {
    DEFAULT_SMTP_LISTENER_RATE_LIMIT
}

#[derive(Debug, Default, Deserialize)]
struct GlobalSyncPolicyEntry {
    #[serde(default)]
    headers_recent_days: Option<u64>,
    #[serde(default)]
    download_recent_days: Option<u64>,
    #[serde(default)]
    download_on_demand: Option<bool>,
    #[serde(default)]
    interactive_priority: Option<bool>,
    #[serde(default)]
    interactive_max_wait_seconds: Option<u64>,
    #[serde(default)]
    interactive_max_bytes: Option<u64>,
    #[serde(default)]
    interactive_reserve_connections: Option<u16>,
}

fn expand_home(path: PathBuf) -> Result<PathBuf> {
    if let Ok(relative) = path.strip_prefix("~") {
        let home = std::env::home_dir().ok_or_else(|| {
            Error::Config("cannot expand ~/ without a home directory".to_string())
        })?;
        return Ok(home.join(relative));
    }
    Ok(path)
}

/// Load the complete application configuration from a TOML file.
pub fn load_config_file(path: &Path) -> Result<Config> {
    load_config_file_with_paths(path, |database, storage| {
        let defaults = Config::default();
        Ok((
            database.unwrap_or(defaults.database_path),
            storage.unwrap_or(defaults.storage_path),
        ))
    })
}

pub(crate) fn load_config_file_with_paths(
    path: &Path,
    resolve_paths: impl FnOnce(Option<PathBuf>, Option<PathBuf>) -> Result<(PathBuf, PathBuf)>,
) -> Result<Config> {
    let contents = std::fs::read_to_string(path).map_err(|error| {
        Error::Config(format!(
            "read configuration file {}: {error}",
            path.display()
        ))
    })?;
    let file: ConfigFile = toml::from_str(&contents).map_err(|error| {
        let location = error
            .span()
            .map(|span| format!(" near byte {}", span.start))
            .unwrap_or_default();
        Error::Config(format!(
            "invalid TOML in configuration file {}{location}",
            path.display()
        ))
    })?;
    let defaults = Config::default();
    let database_path = file
        .database_path
        .or_else(|| file.data.as_ref().map(|dir| dir.join("imapcacheproxy.db")));
    let storage_path = file
        .storage_path
        .or_else(|| file.data.as_ref().map(|dir| dir.join("messages")));
    let (database_path, storage_path) = resolve_paths(database_path, storage_path)?;
    let database_path = expand_home(database_path)?;
    let storage_path = expand_home(storage_path)?;
    let accounts = file
        .accounts
        .into_iter()
        .map(account_config)
        .collect::<Result<Vec<_>>>()?;
    let smtp_listener = match file.smtp_listener {
        Some(entry) => SmtpListenerConfig {
            enabled: entry.enabled,
            listen: entry.listen,
            security: parse_security(&entry.security)?,
            tls_cert: entry.tls_cert.map(expand_home).transpose()?,
            tls_key: entry.tls_key.map(expand_home).transpose()?,
            max_message_bytes: entry.max_message_bytes,
            max_recipients: entry.max_recipients,
            rate_limit_per_minute: entry.rate_limit_per_minute,
        },
        None => SmtpListenerConfig::default(),
    };
    let smtp_fallback = file
        .smtp_fallback
        .map(|entry| {
            Ok::<SmtpFallbackConfig, Error>(SmtpFallbackConfig {
                enabled: entry.enabled,
                smtp: SmtpConfig {
                    host: entry.host,
                    port: entry.port,
                    security: parse_security(&entry.security)?,
                    username: entry.username,
                    auth_reference: entry.auth_reference,
                    from: entry.from,
                    tls_server_name: entry.tls_server_name,
                    allow_plaintext: entry.allow_plaintext,
                    max_attempts: entry.max_attempts,
                    retry_backoff: Duration::from_secs(entry.retry_backoff_seconds),
                },
            })
        })
        .transpose()?;
    Ok(Config {
        local_addr: file.local_addr.unwrap_or(defaults.local_addr),
        allow_external_listener: file
            .allow_external_listener
            .unwrap_or(defaults.allow_external_listener),
        local_tls_cert: file.local_tls_cert.map(expand_home).transpose()?,
        local_tls_key: file.local_tls_key.map(expand_home).transpose()?,
        smtp_listener,
        smtp_fallback,
        accounts,
        local_user: file.user,
        database_path,
        storage_path,
        sync_policy: GlobalSyncPolicyConfig {
            headers_recent_days: file.sync_policy.headers_recent_days,
            download_recent_days: file.sync_policy.download_recent_days,
            download_on_demand: file.sync_policy.download_on_demand.unwrap_or(true),
            interactive_priority: file.sync_policy.interactive_priority.unwrap_or(true),
            interactive_max_wait_seconds: file
                .sync_policy
                .interactive_max_wait_seconds
                .unwrap_or(defaults.sync_policy.interactive_max_wait_seconds),
            interactive_max_bytes: file.sync_policy.interactive_max_bytes.unwrap_or(0),
            interactive_reserve_connections: file
                .sync_policy
                .interactive_reserve_connections
                .unwrap_or(defaults.sync_policy.interactive_reserve_connections),
        },
        retention: RetentionConfig {
            content_retention: file
                .content_retention_days
                .filter(|days| *days > 0)
                .map(|days| Duration::from_secs(days.saturating_mul(86_400))),
            storage_limit_bytes: file.storage_limit_bytes,
        },
        max_fetch_bytes: file.max_fetch_bytes.unwrap_or(defaults.max_fetch_bytes),
        max_concurrent_fetches: file
            .max_concurrent_fetches
            .unwrap_or(defaults.max_concurrent_fetches),
        polling_interval: file
            .polling_interval_seconds
            .map(Duration::from_secs)
            .unwrap_or(defaults.polling_interval),
        full_reconciliation_interval: file
            .full_reconciliation_interval_seconds
            .map(Duration::from_secs)
            .unwrap_or(defaults.full_reconciliation_interval),
        reload_source: Some(path.to_path_buf()),
        reload_source_is_config: true,
        cached_only_serving: file
            .cached_only_serving
            .unwrap_or(defaults.cached_only_serving),
        reload_interval: file
            .reload_interval_seconds
            .map(Duration::from_secs)
            .unwrap_or(defaults.reload_interval)
            .max(Duration::from_secs(1)),
        log_level: file.log_level.unwrap_or(defaults.log_level),
        secret_memory_ttl: file
            .secret_memory_ttl_seconds
            .map(Duration::from_secs)
            .unwrap_or(defaults.secret_memory_ttl),
        sync_listen: file.sync_listen,
        sync_token: None,
        sync_max_literal_bytes: file
            .sync_max_literal_bytes
            .unwrap_or(defaults.sync_max_literal_bytes),
        control_socket: file.control_socket.map(expand_home).transpose()?,
        rpc_socket: file.rpc_socket.map(expand_home).transpose()?,
        rpc_token: None,
        rpc_max_frame_bytes: file
            .rpc_max_frame_bytes
            .unwrap_or(defaults.rpc_max_frame_bytes),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::config::SecurityMode;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_file(contents: &str) -> PathBuf {
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-config-{}-{}.toml",
            std::process::id(),
            nonce
        ));
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn loads_global_settings_and_accounts_from_one_file() {
        let path = temp_file(
            r#"
local_addr = "127.0.0.1:1144"
local_tls_cert = "certs/local.pem"
local_tls_key = "certs/local-key.pem"
max_fetch_bytes = 1048576
max_concurrent_fetches = 4
polling_interval_seconds = 60
full_reconciliation_interval_seconds = 7200
log_level = "debug"
database_path = "data/test.db"
storage_path = "data/test-messages"
content_retention_days = 30
storage_limit_bytes = 4096
secret_memory_ttl_seconds = 3600

[[accounts]]
name = "work"
host = "imap.work.example"
username = "alice@work.example"
auth_reference = "work-credentials"
"#,
        );
        let config = load_config_file(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(config.local_addr.to_string(), "127.0.0.1:1144");
        assert_eq!(
            config.local_tls_cert,
            Some(PathBuf::from("certs/local.pem"))
        );
        assert_eq!(
            config.local_tls_key,
            Some(PathBuf::from("certs/local-key.pem"))
        );
        assert_eq!(config.max_fetch_bytes, 1_048_576);
        assert_eq!(config.max_concurrent_fetches, 4);
        assert_eq!(config.polling_interval, Duration::from_secs(60));
        assert_eq!(
            config.full_reconciliation_interval,
            Duration::from_secs(7200)
        );
        assert_eq!(config.log_level, "debug");
        assert_eq!(config.secret_memory_ttl, Duration::from_secs(3600));
        assert_eq!(config.accounts.len(), 1);
        assert_eq!(config.accounts[0].name, "work");
        assert_eq!(
            config.retention.content_retention,
            Some(Duration::from_secs(30 * 86_400))
        );
        assert_eq!(config.retention.storage_limit_bytes, Some(4096));
    }

    #[test]
    fn omitted_settings_use_documented_defaults() {
        let path = temp_file(
            r#"
[[accounts]]
name = "work"
host = "imap.work.example"
username = "alice@work.example"
auth_reference = "work-credentials"
"#,
        );
        let config = load_config_file(&path).unwrap();
        fs::remove_file(path).unwrap();
        let defaults = Config::default();
        assert_eq!(config.local_addr, defaults.local_addr);
        assert_eq!(config.polling_interval, defaults.polling_interval);
        assert_eq!(
            config.full_reconciliation_interval,
            defaults.full_reconciliation_interval
        );
        assert_eq!(config.log_level, defaults.log_level);
        assert_eq!(config.secret_memory_ttl, Duration::ZERO);
    }
    #[test]
    fn local_tls_requires_both_certificate_and_key() {
        let config = Config {
            local_tls_cert: Some(PathBuf::from("cert.pem")),
            ..Config::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn loads_smtp_listener_and_global_fallback() {
        let path = temp_file(
            r#"
[smtp_listener]
enabled = true
listen = "127.0.0.1:2525"
security = "plaintext"
max_message_bytes = 1024
max_recipients = 5
rate_limit_per_minute = 10

[smtp_fallback]
enabled = true
host = "smtp.fallback.example"
port = 587
security = "starttls"
username = "fallback@example.com"
auth_reference = "FALLBACK_PASSWORD"
from = "Fallback <Fallback@Example.COM>"
"#,
        );
        let config = load_config_file(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert!(config.smtp_listener.enabled);
        assert_eq!(
            config.smtp_listener.listen,
            Some("127.0.0.1:2525".parse().unwrap())
        );
        assert_eq!(config.smtp_listener.max_recipients, 5);
        let fallback = config.smtp_fallback.unwrap();
        assert!(fallback.enabled);
        assert_eq!(fallback.smtp.host, "smtp.fallback.example");
        assert_eq!(fallback.smtp.auth_reference, "FALLBACK_PASSWORD");
    }

    #[test]
    fn rejects_non_loopback_smtp_listener() {
        let config = Config {
            smtp_listener: SmtpListenerConfig {
                enabled: true,
                listen: Some("0.0.0.0:2525".parse().unwrap()),
                ..SmtpListenerConfig::default()
            },
            ..Config::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_tls_listener_without_certificate() {
        let config = Config {
            smtp_listener: SmtpListenerConfig {
                enabled: true,
                listen: Some("127.0.0.1:2525".parse().unwrap()),
                security: SecurityMode::Tls,
                ..SmtpListenerConfig::default()
            },
            ..Config::default()
        };
        assert!(config.validate().is_err());
    }
}
