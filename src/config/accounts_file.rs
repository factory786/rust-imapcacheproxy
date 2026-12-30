use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::error::{Error, Result};

use super::settings::{
    AccountConfig, AccountRetentionConfig, MailboxPolicyConfig, SecurityMode, SmtpConfig,
    SyncPolicyConfig, UpstreamConfig, DEFAULT_SMTP_MAX_ATTEMPTS, DEFAULT_SMTP_PORT,
    DEFAULT_SMTP_RETRY_SECONDS, DEFAULT_UPSTREAM_PORT,
};

#[derive(Debug, Deserialize)]
struct AccountsFile {
    #[serde(default = "default_version")]
    version: u32,
    accounts: Vec<AccountEntry>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AccountEntry {
    #[serde(default)]
    uuid: String,
    #[serde(default)]
    lifecycle: Option<String>,
    name: String,
    host: String,
    #[serde(default = "default_port")]
    port: u16,
    #[serde(default = "default_security")]
    security: String,
    username: String,
    auth_reference: String,
    #[serde(default)]
    tls_server_name: Option<String>,
    #[serde(default)]
    allow_plaintext: bool,
    #[serde(default = "default_connection_limit")]
    connection_limit: u16,
    #[serde(default = "default_backoff_seconds")]
    backoff_seconds: u64,
    #[serde(default)]
    cached_only_serving: bool,
    #[serde(default = "default_auth_prompt")]
    auth_prompt: String,
    #[serde(default)]
    sync_policy: SyncPolicyEntry,
    #[serde(default)]
    local_move_policy: Option<String>,
    #[serde(default)]
    retention: RetentionEntry,
    #[serde(default)]
    mailboxes: Vec<MailboxPolicyEntry>,
    #[serde(default)]
    smtp: Option<SmtpEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct SyncPolicyEntry {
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

#[derive(Debug, Default, Deserialize)]
struct RetentionEntry {
    content_retention_days: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct SmtpEntry {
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

#[derive(Debug, Default, Deserialize)]
struct MailboxPolicyEntry {
    name: String,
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
    content_retention_days: Option<u64>,
    #[serde(default)]
    storage_limit_bytes: Option<u64>,
}

fn default_version() -> u32 {
    1
}

fn default_port() -> u16 {
    DEFAULT_UPSTREAM_PORT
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

fn default_security() -> String {
    "tls".to_string()
}

fn default_connection_limit() -> u16 {
    1
}

fn default_backoff_seconds() -> u64 {
    30
}

fn default_auth_prompt() -> String {
    "ask".to_string()
}

/// Load upstream accounts from a TOML file.
pub fn load_accounts_file(path: &Path) -> Result<Vec<AccountConfig>> {
    let contents = std::fs::read_to_string(path).map_err(|error| {
        Error::Config(format!("read accounts file {}: {error}", path.display()))
    })?;
    let file: AccountsFile = toml::from_str(&contents).map_err(|error| {
        Error::Config(format!("parse accounts file {}: {error}", path.display()))
    })?;
    if file.version != 1 {
        return Err(Error::Config(format!(
            "unsupported accounts file version {}; expected 1",
            file.version
        )));
    }
    if file.accounts.is_empty() {
        return Err(Error::Config(
            "accounts file must define at least one account".to_string(),
        ));
    }

    file.accounts.into_iter().map(account_config).collect()
}

pub(super) fn account_config(entry: AccountEntry) -> Result<AccountConfig> {
    Ok(AccountConfig {
        uuid: entry.uuid,
        lifecycle: entry.lifecycle.as_deref().unwrap_or("active").parse()?,
        name: entry.name,
        upstream: UpstreamConfig {
            host: entry.host,
            port: entry.port,
            security: parse_security(&entry.security)?,
            username: entry.username,
        },
        auth_reference: entry.auth_reference,
        tls_server_name: entry.tls_server_name,
        allow_plaintext: entry.allow_plaintext,
        connection_limit: entry.connection_limit,
        backoff: Duration::from_secs(entry.backoff_seconds),
        cached_only_serving: entry.cached_only_serving,
        auth_prompt: entry.auth_prompt.parse()?,
        sync_policy: SyncPolicyConfig {
            headers_recent_days: entry.sync_policy.headers_recent_days,
            download_recent_days: entry.sync_policy.download_recent_days,
            download_on_demand: entry.sync_policy.download_on_demand,
            interactive_priority: entry.sync_policy.interactive_priority,
            interactive_max_wait_seconds: entry.sync_policy.interactive_max_wait_seconds,
            interactive_max_bytes: entry.sync_policy.interactive_max_bytes,
            interactive_reserve_connections: entry.sync_policy.interactive_reserve_connections,
        },
        local_move_policy: entry
            .local_move_policy
            .as_deref()
            .unwrap_or("reject")
            .parse()?,
        retention: AccountRetentionConfig {
            content_retention_days: entry.retention.content_retention_days,
        },
        mailbox_policies: entry
            .mailboxes
            .into_iter()
            .map(|mailbox| MailboxPolicyConfig {
                name: mailbox.name,
                headers_recent_days: mailbox.headers_recent_days,
                download_recent_days: mailbox.download_recent_days,
                download_on_demand: mailbox.download_on_demand,
                interactive_priority: mailbox.interactive_priority,
                interactive_max_wait_seconds: mailbox.interactive_max_wait_seconds,
                interactive_max_bytes: mailbox.interactive_max_bytes,
                content_retention_days: mailbox.content_retention_days,
                storage_limit_bytes: mailbox.storage_limit_bytes.filter(|limit| *limit > 0),
            })
            .collect(),
        smtp: entry
            .smtp
            .map(|smtp| {
                Ok::<SmtpConfig, Error>(SmtpConfig {
                    host: smtp.host,
                    port: smtp.port,
                    security: parse_security(&smtp.security)?,
                    username: smtp.username,
                    auth_reference: smtp.auth_reference,
                    from: smtp.from,
                    tls_server_name: smtp.tls_server_name,
                    allow_plaintext: smtp.allow_plaintext,
                    max_attempts: smtp.max_attempts,
                    retry_backoff: Duration::from_secs(smtp.retry_backoff_seconds),
                })
            })
            .transpose()?,
    })
}

fn parse_security(value: &str) -> Result<SecurityMode> {
    match value.to_ascii_lowercase().as_str() {
        "tls" | "implicit" => Ok(SecurityMode::Tls),
        "starttls" | "start_tls" => Ok(SecurityMode::StartTls),
        "plaintext" | "none" => Ok(SecurityMode::Plaintext),
        other => Err(Error::Config(format!(
            "unknown account security mode: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::config::AccountLifecycle;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_file(contents: &str) -> std::path::PathBuf {
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-accounts-{}-{}.toml",
            std::process::id(),
            nonce
        ));
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn loads_multiple_accounts() {
        let path = temp_file(
            r#"
[[accounts]]
name = "work"
host = "imap.work.example"
port = 993
security = "tls"
username = "alice@work.example"
auth_reference = "work-credentials"
connection_limit = 2
backoff_seconds = 15
[accounts.sync_policy]
download_recent_days = 30
download_on_demand = true

[[accounts]]
name = "personal"
host = "imap.personal.example"
security = "starttls"
username = "alice@personal.example"
auth_reference = "personal-credentials"
"#,
        );
        let accounts = load_accounts_file(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].name, "work");
        assert_eq!(accounts[0].connection_limit, 2);
        assert_eq!(accounts[0].backoff, Duration::from_secs(15));
        assert_eq!(accounts[0].sync_policy.download_recent_days, Some(30));
        assert_eq!(accounts[1].upstream.security, SecurityMode::StartTls);
    }

    #[test]
    fn loads_smtp_submission_settings() {
        let path = temp_file(
            r#"
[[accounts]]
name = "work"
host = "imap.work.example"
username = "alice@work.example"
auth_reference = "work-credentials"

[accounts.smtp]
host = "smtp.work.example"
port = 587
security = "starttls"
username = "alice@work.example"
from = "alice@work.example"
max_attempts = 4
retry_backoff_seconds = 15
"#,
        );
        let accounts = load_accounts_file(&path).unwrap();
        let smtp = accounts[0].smtp.as_ref().unwrap();
        assert_eq!(smtp.host, "smtp.work.example");
        assert_eq!(smtp.port, 587);
        assert_eq!(smtp.security, SecurityMode::StartTls);
        assert_eq!(smtp.max_attempts, 4);
        assert_eq!(smtp.retry_backoff, Duration::from_secs(15));
        assert!(accounts[0].validate().is_ok());
        fs::remove_file(path).ok();
    }

    #[test]
    fn loads_mailbox_policies_and_retention() {
        let path = temp_file(
            r#"
[[accounts]]
name = "work"
host = "imap.work.example"
username = "alice@work.example"
auth_reference = "work-credentials"

[accounts.sync_policy]
download_recent_days = 30
download_on_demand = false

[accounts.retention]
content_retention_days = 90

[[accounts.mailboxes]]
name = "Archive"
download_recent_days = 365
download_on_demand = true
content_retention_days = 0

[[accounts.mailboxes]]
name = "INBOX"
download_recent_days = 7
"#,
        );
        let accounts = load_accounts_file(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(accounts[0].sync_policy.download_recent_days, Some(30));
        assert_eq!(accounts[0].sync_policy.download_on_demand, Some(false));
        assert_eq!(accounts[0].retention.content_retention_days, Some(90));
        assert_eq!(accounts[0].mailbox_policies.len(), 2);
        assert_eq!(accounts[0].mailbox_policies[0].name, "Archive");
        assert_eq!(
            accounts[0].mailbox_policies[0].download_recent_days,
            Some(365)
        );
        assert_eq!(
            accounts[0].mailbox_policies[0].download_on_demand,
            Some(true)
        );
        assert_eq!(
            accounts[0].mailbox_policies[0].content_retention_days,
            Some(0)
        );
        assert_eq!(accounts[0].mailbox_policies[1].name, "INBOX");
    }

    #[test]
    fn rejects_unknown_security_mode() {
        let path = temp_file(
            r#"
[[accounts]]
name = "work"
host = "imap.work.example"
security = "ssl3"
username = "alice"
auth_reference = "work-credentials"
"#,
        );
        let error = load_accounts_file(&path).unwrap_err();
        fs::remove_file(path).unwrap();
        assert!(matches!(error, Error::Config(message) if message.contains("security")));
    }

    #[test]
    fn rejects_empty_accounts_file() {
        let path = temp_file("accounts = []\n");
        let error = load_accounts_file(&path).unwrap_err();
        fs::remove_file(path).unwrap();
        assert!(
            matches!(error, Error::Config(message) if message.contains("at least one account"))
        );
    }
    #[test]
    fn parses_local_destination_move_policy() {
        let path = temp_file(
            r#"
[[accounts]]
name = "work"
host = "imap.work.example"
username = "alice@work.example"
auth_reference = "work-credentials"
local_move_policy = "move_after_copy"
"#,
        );
        let accounts = load_accounts_file(&path).unwrap();
        assert_eq!(
            accounts[0].local_move_policy,
            crate::config::LocalDestinationMovePolicy::MoveAfterCopy
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_invalid_local_destination_move_policy() {
        let path = temp_file(
            r#"
[[accounts]]
name = "work"
host = "imap.work.example"
username = "alice@work.example"
auth_reference = "work-credentials"
local_move_policy = "delete_everything"
"#,
        );
        let error = load_accounts_file(&path).unwrap_err();
        fs::remove_file(path).unwrap();
        assert!(error.to_string().contains("invalid local_move_policy"));
    }

    #[test]
    fn rejects_unsupported_file_versions_and_keeps_uuid() {
        let path = temp_file(
            r#"
version = 2
[[accounts]]
name = "work"
host = "imap.work.example"
username = "alice@work.example"
auth_reference = "work-credentials"
"#,
        );
        let error = load_accounts_file(&path).unwrap_err().to_string();
        assert!(error.contains("unsupported accounts file version 2"));
        fs::remove_file(path).ok();

        let path = temp_file(
            r#"
version = 1
[[accounts]]
uuid = "abc123"
name = "work"
host = "imap.work.example"
username = "alice@work.example"
auth_reference = "work-credentials"
lifecycle = "cached_only"
"#,
        );
        let accounts = load_accounts_file(&path).unwrap();
        assert_eq!(accounts[0].uuid, "abc123");
        assert_eq!(accounts[0].lifecycle, AccountLifecycle::CachedOnly);
        fs::remove_file(path).ok();
    }
}
