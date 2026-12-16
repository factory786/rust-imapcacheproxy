use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::error::{Error, Result};

use super::settings::{
    AccountConfig, AccountRetentionConfig, MailboxPolicyConfig, SecurityMode, SyncPolicyConfig,
    UpstreamConfig, DEFAULT_UPSTREAM_PORT,
};

#[derive(Debug, Deserialize)]
struct AccountsFile {
    accounts: Vec<AccountEntry>,
}

#[derive(Debug, Deserialize)]
struct AccountEntry {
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
    local_users: Vec<String>,
    #[serde(default)]
    sync_policy: SyncPolicyEntry,
    #[serde(default)]
    retention: RetentionEntry,
    #[serde(default)]
    mailboxes: Vec<MailboxPolicyEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct SyncPolicyEntry {
    download_recent_days: Option<u64>,
    #[serde(default)]
    download_on_demand: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct RetentionEntry {
    content_retention_days: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct MailboxPolicyEntry {
    name: String,
    download_recent_days: Option<u64>,
    download_on_demand: Option<bool>,
    content_retention_days: Option<u64>,
}

fn default_port() -> u16 {
    DEFAULT_UPSTREAM_PORT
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

/// Load upstream accounts from a TOML file.
pub fn load_accounts_file(path: &Path) -> Result<Vec<AccountConfig>> {
    let contents = std::fs::read_to_string(path).map_err(|error| {
        Error::Config(format!("read accounts file {}: {error}", path.display()))
    })?;
    let file: AccountsFile = toml::from_str(&contents).map_err(|error| {
        Error::Config(format!("parse accounts file {}: {error}", path.display()))
    })?;
    if file.accounts.is_empty() {
        return Err(Error::Config(
            "accounts file must define at least one account".to_string(),
        ));
    }

    file.accounts
        .into_iter()
        .map(|entry| {
            Ok(AccountConfig {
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
                local_users: entry.local_users,
                sync_policy: SyncPolicyConfig {
                    download_recent_days: entry.sync_policy.download_recent_days,
                    download_on_demand: entry.sync_policy.download_on_demand.unwrap_or(true),
                },
                retention: AccountRetentionConfig {
                    content_retention_days: entry.retention.content_retention_days,
                },
                mailbox_policies: entry
                    .mailboxes
                    .into_iter()
                    .map(|mailbox| MailboxPolicyConfig {
                        name: mailbox.name,
                        download_recent_days: mailbox.download_recent_days,
                        download_on_demand: mailbox.download_on_demand,
                        content_retention_days: mailbox.content_retention_days,
                    })
                    .collect(),
            })
        })
        .collect()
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
local_users = ["alice"]
[accounts.sync_policy]
download_recent_days = 30
download_on_demand = true

[[accounts]]
name = "personal"
host = "imap.personal.example"
security = "starttls"
username = "alice@personal.example"
auth_reference = "personal-credentials"
local_users = ["alice", "bob"]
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
        assert_eq!(accounts[1].local_users, vec!["alice", "bob"]);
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
        assert!(!accounts[0].sync_policy.download_on_demand);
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
}
