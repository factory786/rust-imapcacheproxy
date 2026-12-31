use std::collections::HashSet;
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use mailparse::MailAddr;

use crate::error::{Error, Result};

pub const DEFAULT_LOCAL_ADDR: &str = "127.0.0.1:1143";
pub const DEFAULT_UPSTREAM_PORT: u16 = 993;
pub const DEFAULT_SMTP_PORT: u16 = 587;
pub const DEFAULT_SMTP_MAX_ATTEMPTS: u32 = 10;
pub const DEFAULT_SMTP_RETRY_SECONDS: u64 = 60;
pub const DEFAULT_DATABASE_PATH: &str = "data/imapcacheproxy.db";
pub const DEFAULT_STORAGE_PATH: &str = "data/messages";
pub const DEFAULT_MAX_FETCH_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_MAX_CONCURRENT_FETCHES: usize = 8;
pub const DEFAULT_SYNC_MAX_LITERAL_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_RPC_MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_HEADER_WINDOW_DAYS: u64 = 365;
pub const DEFAULT_DOWNLOAD_WINDOW_DAYS: u64 = 30;
pub const DEFAULT_INTERACTIVE_MAX_WAIT_SECONDS: u64 = 20;
pub const DEFAULT_INTERACTIVE_RESERVE_CONNECTIONS: u16 = 1;
pub const DEFAULT_SMTP_LISTENER_MAX_MESSAGE_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_SMTP_LISTENER_MAX_RECIPIENTS: usize = 100;
pub const DEFAULT_SMTP_LISTENER_RATE_LIMIT: u32 = 60;

/// Policy for moving messages from an upstream mailbox to a local-only mailbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LocalDestinationMovePolicy {
    /// Reject the move.
    #[default]
    Reject,
    /// Copy locally and leave the upstream source unchanged.
    CopyOnly,
    /// Copy locally and queue an upstream delete.
    MoveAfterCopy,
}

impl LocalDestinationMovePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::CopyOnly => "copy_only",
            Self::MoveAfterCopy => "move_after_copy",
        }
    }
}

impl std::str::FromStr for LocalDestinationMovePolicy {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "reject" => Ok(Self::Reject),
            "copy_only" => Ok(Self::CopyOnly),
            "move_after_copy" => Ok(Self::MoveAfterCopy),
            other => Err(Error::Config(format!(
                "invalid local_move_policy {other}; expected reject, copy_only, or move_after_copy"
            ))),
        }
    }
}

/// Account lifecycle state stored in the metadata database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccountLifecycle {
    /// Account exists but authentication has not completed.
    PendingAuth,
    /// Account is synchronized and available to clients.
    #[default]
    Active,
    /// Account is retained for optional read-only cache access.
    CachedOnly,
    /// Account is retained but not served or synchronized.
    Disabled,
}

impl AccountLifecycle {
    /// Only active accounts synchronize with their upstream server.
    pub const fn synchronizes(self) -> bool {
        matches!(self, Self::Active)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PendingAuth => "pending_auth",
            Self::Active => "active",
            Self::CachedOnly => "cached_only",
            Self::Disabled => "disabled",
        }
    }
}

/// Whether the server may proactively ask for an account credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthPromptMode {
    /// Open the GUI prompt when possible, otherwise notify or log.
    #[default]
    Ask,
    /// Never open the GUI prompt; notify or log instead.
    Notify,
    /// Do not prompt or notify; log only.
    Silent,
}

impl AuthPromptMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Notify => "notify",
            Self::Silent => "silent",
        }
    }
}

impl std::str::FromStr for AuthPromptMode {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "ask" => Ok(Self::Ask),
            "notify" => Ok(Self::Notify),
            "silent" => Ok(Self::Silent),
            other => Err(Error::Config(format!("unknown auth prompt mode {other}"))),
        }
    }
}

impl std::str::FromStr for AccountLifecycle {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "pending_auth" => Ok(Self::PendingAuth),
            "active" => Ok(Self::Active),
            "cached_only" => Ok(Self::CachedOnly),
            "disabled" => Ok(Self::Disabled),
            other => Err(Error::Config(format!("unknown account lifecycle {other}"))),
        }
    }
}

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

    pub fn as_str(self) -> &'static str {
        match self {
            SecurityMode::Tls => "implicit",
            SecurityMode::StartTls => "starttls",
            SecurityMode::Plaintext => "plaintext",
        }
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

/// SMTP submission settings for one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub security: SecurityMode,
    pub username: String,
    /// Empty means use the account's IMAP credential reference.
    pub auth_reference: String,
    /// Envelope sender used when the message has no usable From header.
    pub from: String,
    pub tls_server_name: Option<String>,
    pub allow_plaintext: bool,
    pub max_attempts: u32,
    pub retry_backoff: Duration,
}

impl Default for SmtpConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: DEFAULT_SMTP_PORT,
            security: SecurityMode::StartTls,
            username: String::new(),
            auth_reference: String::new(),
            from: String::new(),
            tls_server_name: None,
            allow_plaintext: false,
            max_attempts: DEFAULT_SMTP_MAX_ATTEMPTS,
            retry_backoff: Duration::from_secs(DEFAULT_SMTP_RETRY_SECONDS),
        }
    }
}

impl SmtpConfig {
    pub fn validate(&self, account_name: &str) -> Result<()> {
        self.validate_named(&format!("account {account_name}"))
    }

    pub fn validate_named(&self, label: &str) -> Result<()> {
        if self.host.trim().is_empty() {
            return Err(Error::Config(format!(
                "{label} SMTP host must not be empty"
            )));
        }
        if self.host.chars().any(char::is_whitespace) {
            return Err(Error::Config(format!(
                "{label} SMTP host must not contain whitespace"
            )));
        }
        if self.port == 0 {
            return Err(Error::Config(format!("{label} SMTP port must not be zero")));
        }
        parse_smtp_mailbox(&self.from)
            .map_err(|_| Error::Config(format!("{label} SMTP from must be a valid address")))?;
        if self.security == SecurityMode::Plaintext && !self.allow_plaintext {
            return Err(Error::Config(format!(
                "{label} SMTP uses plaintext without allow_plaintext"
            )));
        }
        if self.max_attempts == 0 {
            return Err(Error::Config(format!(
                "{label} SMTP max_attempts must be greater than zero"
            )));
        }
        if self.retry_backoff.is_zero() {
            return Err(Error::Config(format!(
                "{label} SMTP retry_backoff must be greater than zero"
            )));
        }
        Ok(())
    }
}

/// Global SMTP submission listener settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpListenerConfig {
    pub enabled: bool,
    pub listen: Option<SocketAddr>,
    pub security: SecurityMode,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub max_message_bytes: u64,
    pub max_recipients: usize,
    pub rate_limit_per_minute: u32,
}

impl Default for SmtpListenerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: None,
            security: SecurityMode::Plaintext,
            tls_cert: None,
            tls_key: None,
            max_message_bytes: DEFAULT_SMTP_LISTENER_MAX_MESSAGE_BYTES,
            max_recipients: DEFAULT_SMTP_LISTENER_MAX_RECIPIENTS,
            rate_limit_per_minute: DEFAULT_SMTP_LISTENER_RATE_LIMIT,
        }
    }
}

impl SmtpListenerConfig {
    pub fn validate(&self) -> Result<()> {
        if self.tls_cert.is_some() != self.tls_key.is_some() {
            return Err(Error::Config(
                "smtp_listener tls_cert and tls_key must be configured together".to_string(),
            ));
        }
        if self.max_message_bytes == 0 {
            return Err(Error::Config(
                "smtp_listener max_message_bytes must be greater than zero".to_string(),
            ));
        }
        if self.max_recipients == 0 {
            return Err(Error::Config(
                "smtp_listener max_recipients must be greater than zero".to_string(),
            ));
        }
        if self.rate_limit_per_minute == 0 {
            return Err(Error::Config(
                "smtp_listener rate_limit_per_minute must be greater than zero".to_string(),
            ));
        }
        if !self.enabled {
            return Ok(());
        }
        let listen = self.listen.ok_or_else(|| {
            Error::Config("smtp_listener listen is required when enabled".to_string())
        })?;
        if !listen.ip().is_loopback() {
            return Err(Error::Config(format!(
                "smtp_listener {listen} must bind to a loopback address"
            )));
        }
        if self.security != SecurityMode::Plaintext && self.tls_cert.is_none() {
            return Err(Error::Config(
                "smtp_listener TLS mode requires tls_cert and tls_key".to_string(),
            ));
        }
        Ok(())
    }
}

/// Optional global SMTP profile used when no account identity matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpFallbackConfig {
    pub enabled: bool,
    pub smtp: SmtpConfig,
}

impl SmtpFallbackConfig {
    pub fn validate(&self) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.smtp.validate_named("global SMTP fallback")?;
        if !self.smtp.username.trim().is_empty() && self.smtp.auth_reference.trim().is_empty() {
            return Err(Error::Config(
                "global SMTP fallback requires auth_reference when username is set".to_string(),
            ));
        }
        Ok(())
    }
}

/// Parse a single mailbox from a header value, removing a display name.
pub fn parse_smtp_mailbox(value: &str) -> Result<String> {
    let addresses = mailparse::addrparse(value)
        .map_err(|_| Error::Config("invalid SMTP address".to_string()))?;
    if addresses
        .iter()
        .any(|address| matches!(address, MailAddr::Group(_)))
    {
        return Err(Error::Config(
            "SMTP address must not contain a group".to_string(),
        ));
    }
    let mut mailboxes = addresses.iter().filter_map(|address| match address {
        MailAddr::Single(single) => Some(single.addr.clone()),
        MailAddr::Group(_) => None,
    });
    let mailbox = mailboxes
        .next()
        .ok_or_else(|| Error::Config("SMTP address must contain one mailbox".to_string()))?;
    if mailboxes.next().is_some() {
        return Err(Error::Config(
            "SMTP address must contain exactly one mailbox".to_string(),
        ));
    }
    normalize_smtp_address(&mailbox)
}

/// Normalize one raw SMTP mailbox for exact, case-insensitive matching.
pub fn normalize_smtp_address(value: &str) -> Result<String> {
    let address = value
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    if address.is_empty()
        || address.chars().any(|character| {
            character.is_whitespace() || character.is_control() || matches!(character, '<' | '>')
        })
    {
        return Err(Error::Config("invalid SMTP address".to_string()));
    }
    let (local, domain) = address
        .rsplit_once('@')
        .ok_or_else(|| Error::Config("SMTP address must contain @".to_string()))?;
    if local.is_empty() || domain.is_empty() {
        return Err(Error::Config("invalid SMTP address".to_string()));
    }
    Ok(format!(
        "{}@{}",
        local.to_ascii_lowercase(),
        domain.to_ascii_lowercase()
    ))
}

fn smtp_profile_loops_to_listener(smtp: &SmtpConfig, listen: SocketAddr) -> bool {
    if smtp.port != listen.port() {
        return false;
    }
    let host = smtp
        .host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        return address == listen.ip();
    }
    host.eq_ignore_ascii_case("localhost") && listen.ip().is_loopback()
}

/// Reject duplicate account SMTP identities before the listener starts.
pub fn validate_smtp_identities(accounts: &[AccountConfig]) -> Result<()> {
    let mut identities = HashSet::new();
    for account in accounts {
        let Some(smtp) = &account.smtp else {
            continue;
        };
        let identity = parse_smtp_mailbox(&smtp.from)?;
        if !identities.insert(identity.clone()) {
            return Err(Error::Config(format!(
                "duplicate account SMTP identity: {identity}"
            )));
        }
    }
    Ok(())
}

/// Global synchronization policy defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalSyncPolicyConfig {
    /// Raw-header window in days; `0` means all messages.
    pub headers_recent_days: Option<u64>,
    /// Complete-body window in days; `0` means all messages.
    pub download_recent_days: Option<u64>,
    pub download_on_demand: bool,
    pub interactive_priority: bool,
    pub interactive_max_wait_seconds: u64,
    pub interactive_max_bytes: u64,
    pub interactive_reserve_connections: u16,
}

impl Default for GlobalSyncPolicyConfig {
    fn default() -> Self {
        Self {
            headers_recent_days: None,
            download_recent_days: None,
            download_on_demand: true,
            interactive_priority: true,
            interactive_max_wait_seconds: DEFAULT_INTERACTIVE_MAX_WAIT_SECONDS,
            interactive_max_bytes: 0,
            interactive_reserve_connections: DEFAULT_INTERACTIVE_RESERVE_CONNECTIONS,
        }
    }
}

/// Per-account synchronization policy overrides.
///
/// `None` inherits the corresponding global default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncPolicyConfig {
    pub headers_recent_days: Option<u64>,
    pub download_recent_days: Option<u64>,
    pub download_on_demand: Option<bool>,
    pub interactive_priority: Option<bool>,
    pub interactive_max_wait_seconds: Option<u64>,
    pub interactive_max_bytes: Option<u64>,
    pub interactive_reserve_connections: Option<u16>,
}

impl SyncPolicyConfig {
    pub fn validate(&self, account_name: &str, connection_limit: u16) -> Result<()> {
        if self.interactive_max_wait_seconds == Some(0) {
            return Err(Error::Config(format!(
                "account {account_name} interactive_max_wait_seconds must be greater than zero"
            )));
        }
        if let Some(reserve) = self.interactive_reserve_connections {
            if reserve > connection_limit {
                return Err(Error::Config(format!(
                    "account {account_name} interactive_reserve_connections must not exceed connection_limit"
                )));
            }
        }
        Ok(())
    }
}

impl GlobalSyncPolicyConfig {
    pub fn validate(&self) -> Result<()> {
        if self.interactive_max_wait_seconds == 0 {
            return Err(Error::Config(
                "interactive_max_wait_seconds must be greater than zero".to_string(),
            ));
        }
        Ok(())
    }
}

/// Per-account retention defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountRetentionConfig {
    /// `0` disables retention for the account; `None` inherits the global setting.
    pub content_retention_days: Option<u64>,
}

/// Per-mailbox overrides. `None` inherits the account setting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailboxPolicyConfig {
    pub name: String,
    pub headers_recent_days: Option<u64>,
    pub download_recent_days: Option<u64>,
    pub download_on_demand: Option<bool>,
    pub interactive_priority: Option<bool>,
    pub interactive_max_wait_seconds: Option<u64>,
    pub interactive_max_bytes: Option<u64>,
    /// `0` disables retention for this mailbox.
    pub content_retention_days: Option<u64>,
    /// Complete-content byte limit for this mailbox. Zero disables it.
    pub storage_limit_bytes: Option<u64>,
}

/// One independently configured upstream account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountConfig {
    /// Immutable account identity. Empty means generate one when stored.
    pub uuid: String,
    /// Stored lifecycle state.
    pub lifecycle: AccountLifecycle,
    /// Stable local account name used in the mailbox namespace.
    pub name: String,
    pub upstream: UpstreamConfig,
    /// Opaque reference to credential material; never a secret.
    pub auth_reference: String,
    pub tls_server_name: Option<String>,
    pub allow_plaintext: bool,
    pub connection_limit: u16,
    pub backoff: Duration,
    /// Whether a cached-only account may be served.
    pub cached_only_serving: bool,
    /// Whether the server may proactively prompt for this account credential.
    pub auth_prompt: AuthPromptMode,
    pub sync_policy: SyncPolicyConfig,
    /// Policy for moving messages to a local-only mailbox.
    pub local_move_policy: LocalDestinationMovePolicy,
    pub retention: AccountRetentionConfig,
    pub mailbox_policies: Vec<MailboxPolicyConfig>,
    pub smtp: Option<SmtpConfig>,
}

impl Default for AccountConfig {
    fn default() -> Self {
        Self {
            uuid: String::new(),
            lifecycle: AccountLifecycle::default(),
            name: String::new(),
            upstream: UpstreamConfig::default(),
            auth_reference: String::new(),
            tls_server_name: None,
            allow_plaintext: false,
            connection_limit: 1,
            backoff: Duration::from_secs(30),
            cached_only_serving: false,
            auth_prompt: AuthPromptMode::default(),
            sync_policy: SyncPolicyConfig::default(),
            local_move_policy: LocalDestinationMovePolicy::default(),
            retention: AccountRetentionConfig::default(),
            mailbox_policies: Vec::new(),
            smtp: None,
        }
    }
}

impl AccountConfig {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            return Err(Error::Config("account name must not be empty".to_string()));
        }
        if !self.uuid.is_empty() && self.uuid.chars().any(char::is_whitespace) {
            return Err(Error::Config(
                "account uuid must not contain whitespace".to_string(),
            ));
        }
        if self.name.chars().any(|character| {
            character.is_whitespace() || character == '/' || character.is_control()
        }) {
            return Err(Error::Config(
                "account name must not contain whitespace, '/' or control characters".to_string(),
            ));
        }
        validate_upstream(&self.upstream)?;
        if let Some(smtp) = &self.smtp {
            smtp.validate(&self.name)?;
        }

        if self.auth_reference.trim().is_empty() {
            return Err(Error::Config(
                "account auth_reference must not be empty".to_string(),
            ));
        }
        if self.upstream.security == SecurityMode::Plaintext && !self.allow_plaintext {
            return Err(Error::Config(format!(
                "account {} uses plaintext upstream security without allow_plaintext",
                self.name
            )));
        }
        if let Some(server_name) = &self.tls_server_name {
            if server_name.trim().is_empty() {
                return Err(Error::Config(
                    "tls_server_name must not be blank".to_string(),
                ));
            }
        }
        if self.connection_limit == 0 {
            return Err(Error::Config(
                "connection_limit must be greater than zero".to_string(),
            ));
        }
        self.sync_policy
            .validate(&self.name, self.connection_limit)?;
        if self.backoff.is_zero() {
            return Err(Error::Config(
                "backoff must be greater than zero".to_string(),
            ));
        }
        let mut policy_names = HashSet::new();
        for mailbox in &self.mailbox_policies {
            if mailbox.name.trim().is_empty() {
                return Err(Error::Config(
                    "mailbox policy name must not be empty".to_string(),
                ));
            }
            let key = if mailbox.name.eq_ignore_ascii_case("INBOX") {
                "INBOX".to_string()
            } else {
                mailbox.name.clone()
            };
            if !policy_names.insert(key) {
                return Err(Error::Config(format!(
                    "duplicate mailbox policy for {}",
                    mailbox.name
                )));
            }
        }

        Ok(())
    }
}

fn validate_upstream(upstream: &UpstreamConfig) -> Result<()> {
    if upstream.host.trim().is_empty() {
        return Err(Error::Config("upstream host must not be empty".to_string()));
    }
    if upstream.host.chars().any(char::is_whitespace) {
        return Err(Error::Config(
            "upstream host must not contain whitespace".to_string(),
        ));
    }
    if upstream.port == 0 {
        return Err(Error::Config("upstream port must not be zero".to_string()));
    }
    if upstream.username.trim().is_empty() {
        return Err(Error::Config(
            "upstream username must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// Retention and eviction settings. Disabled by default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetentionConfig {
    /// Evict complete message content older than this duration.
    pub content_retention: Option<Duration>,
    /// Evict oldest complete content when total storage exceeds this limit.
    pub storage_limit_bytes: Option<u64>,
}

/// Secret token for the internal synchronization control plane.
#[derive(Clone, PartialEq, Eq)]
pub struct SyncToken(String);

impl SyncToken {
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(Error::Config("sync token must not be empty".to_string()));
        }
        if value.chars().any(char::is_control) {
            return Err(Error::Config(
                "sync token must not contain control characters".to_string(),
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SyncToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SyncToken(<redacted>)")
    }
}

/// Application configuration with documented defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub local_addr: SocketAddr,
    /// Required to bind the local listener to a non-loopback address.
    pub allow_external_listener: bool,
    /// PEM certificate chain for the local IMAP listener.
    pub local_tls_cert: Option<PathBuf>,
    /// PEM private key for the local IMAP listener.
    pub local_tls_key: Option<PathBuf>,
    /// Optional inbound SMTP submission listener.
    pub smtp_listener: SmtpListenerConfig,
    /// Optional global SMTP fallback profile.
    pub smtp_fallback: Option<SmtpFallbackConfig>,
    pub accounts: Vec<AccountConfig>,
    pub local_user: Option<String>,
    pub database_path: PathBuf,
    pub storage_path: PathBuf,
    pub sync_policy: GlobalSyncPolicyConfig,
    pub retention: RetentionConfig,
    /// Largest section that may be buffered for one FETCH item.
    pub max_fetch_bytes: u64,
    /// Maximum concurrent FETCH commands across client sessions.
    pub max_concurrent_fetches: usize,
    /// Interval between background synchronization polls.
    pub polling_interval: Duration,
    /// Interval between full reconciliation passes.
    pub full_reconciliation_interval: Duration,
    /// Configuration file watched for policy reloads.
    pub reload_source: Option<PathBuf>,
    /// Whether `reload_source` is a full configuration file rather than an accounts file.
    pub reload_source_is_config: bool,
    /// Global permission to serve retained accounts whose lifecycle is `cached_only`.
    pub cached_only_serving: bool,
    /// Interval between configuration file checks.
    pub reload_interval: Duration,
    /// Default logging filter when `RUST_LOG` is not set.
    pub log_level: String,
    /// How long a submitted upstream password stays sealed in process memory.
    /// Zero disables retention.
    pub secret_memory_ttl: Duration,
    /// Optional dedicated internal synchronization listener.
    pub sync_listen: Option<SocketAddr>,
    /// Token required by the internal synchronization listener.
    pub sync_token: Option<SyncToken>,
    /// Largest literal accepted by the internal synchronization listener.
    pub sync_max_literal_bytes: u64,
    /// Optional Unix-domain control socket for runtime account management.
    pub control_socket: Option<PathBuf>,
    /// Optional Unix-domain socket for the internal RPC adapter.
    pub rpc_socket: Option<PathBuf>,
    /// Token required by the internal RPC adapter.
    pub rpc_token: Option<SyncToken>,
    /// Largest RPC frame accepted by the internal RPC adapter.
    pub rpc_max_frame_bytes: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            local_addr: DEFAULT_LOCAL_ADDR
                .parse()
                .expect("DEFAULT_LOCAL_ADDR is a valid socket address"),
            allow_external_listener: false,
            local_tls_cert: None,
            local_tls_key: None,
            smtp_listener: SmtpListenerConfig::default(),
            smtp_fallback: None,
            accounts: Vec::new(),
            local_user: None,
            database_path: PathBuf::from(DEFAULT_DATABASE_PATH),
            storage_path: PathBuf::from(DEFAULT_STORAGE_PATH),
            sync_policy: GlobalSyncPolicyConfig::default(),
            retention: RetentionConfig::default(),
            max_fetch_bytes: DEFAULT_MAX_FETCH_BYTES,
            max_concurrent_fetches: DEFAULT_MAX_CONCURRENT_FETCHES,
            polling_interval: Duration::from_secs(5 * 60),
            full_reconciliation_interval: Duration::from_secs(24 * 60 * 60),
            reload_source: None,
            reload_source_is_config: false,
            cached_only_serving: false,
            reload_interval: Duration::from_secs(30),
            log_level: "info".to_string(),
            secret_memory_ttl: Duration::ZERO,
            sync_listen: None,
            sync_token: None,
            sync_max_literal_bytes: DEFAULT_SYNC_MAX_LITERAL_BYTES,
            control_socket: None,
            rpc_socket: None,
            rpc_token: None,
            rpc_max_frame_bytes: DEFAULT_RPC_MAX_FRAME_BYTES,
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

        if self.local_tls_cert.is_some() != self.local_tls_key.is_some() {
            return Err(Error::Config(
                "local_tls_cert and local_tls_key must be configured together".to_string(),
            ));
        }
        self.smtp_listener.validate()?;
        if let Some(fallback) = &self.smtp_fallback {
            fallback.validate()?;
        }
        if self.smtp_listener.enabled {
            if let Some(listen) = self.smtp_listener.listen {
                for account in &self.accounts {
                    if let Some(smtp) = &account.smtp {
                        if smtp_profile_loops_to_listener(smtp, listen) {
                            return Err(Error::Config(format!(
                                "account {} SMTP profile would loop back to the submission listener",
                                account.name
                            )));
                        }
                    }
                }
                if self.smtp_fallback.as_ref().is_some_and(|fallback| {
                    fallback.enabled && smtp_profile_loops_to_listener(&fallback.smtp, listen)
                }) {
                    return Err(Error::Config(
                        "global SMTP fallback would loop back to the submission listener"
                            .to_string(),
                    ));
                }
            }
        }
        self.sync_policy.validate()?;
        if self.max_fetch_bytes == 0 {
            return Err(Error::Config(
                "max_fetch_bytes must be greater than zero".to_string(),
            ));
        }
        if self.max_concurrent_fetches == 0 {
            return Err(Error::Config(
                "max_concurrent_fetches must be greater than zero".to_string(),
            ));
        }
        if self.polling_interval.is_zero() {
            return Err(Error::Config(
                "polling_interval must be greater than zero".to_string(),
            ));
        }
        if self.full_reconciliation_interval.is_zero() {
            return Err(Error::Config(
                "full_reconciliation_interval must be greater than zero".to_string(),
            ));
        }
        if self.log_level.trim().is_empty() {
            return Err(Error::Config("log_level must not be empty".to_string()));
        }
        if let Some(socket) = &self.control_socket {
            if socket.as_os_str().is_empty() {
                return Err(Error::Config(
                    "control_socket must not be empty".to_string(),
                ));
            }
        }
        if let Some(socket) = &self.rpc_socket {
            if socket.as_os_str().is_empty() {
                return Err(Error::Config("rpc_socket must not be empty".to_string()));
            }
            if self.rpc_token.is_none() {
                return Err(Error::Config(
                    "rpc_socket requires an rpc token".to_string(),
                ));
            }
            if self.rpc_max_frame_bytes == 0 {
                return Err(Error::Config(
                    "rpc_max_frame_bytes must be greater than zero".to_string(),
                ));
            }
        }
        if let Some(listen) = self.sync_listen {
            if !listen.ip().is_loopback() {
                return Err(Error::Config(format!(
                    "sync listener {listen} must bind to a loopback address"
                )));
            }
            if listen == self.local_addr {
                return Err(Error::Config(
                    "sync listener must not reuse the client-facing listener address".to_string(),
                ));
            }
            if self.sync_token.is_none() {
                return Err(Error::Config(
                    "sync listener requires a sync token".to_string(),
                ));
            }
            if self.sync_max_literal_bytes == 0 {
                return Err(Error::Config(
                    "sync_max_literal_bytes must be greater than zero".to_string(),
                ));
            }
        }

        let mut names = HashSet::new();
        for account in &self.accounts {
            account.validate()?;
            if !names.insert(account.name.to_ascii_lowercase()) {
                return Err(Error::Config(format!(
                    "duplicate account name: {}",
                    account.name
                )));
            }
        }
        validate_smtp_identities(&self.accounts)?;

        if self
            .local_user
            .as_ref()
            .is_some_and(|user| user.trim().is_empty())
        {
            return Err(Error::Config("local user must not be empty".to_string()));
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

    fn valid_account() -> AccountConfig {
        AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.com".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "user@example.com".to_string(),
            },
            auth_reference: "work-credentials".to_string(),
            ..AccountConfig::default()
        }
    }

    fn valid_config() -> Config {
        Config {
            accounts: vec![valid_account()],
            ..Config::default()
        }
    }

    #[test]
    fn defaults_bind_loopback_on_imap_port() {
        let config = Config::default();
        assert_eq!(config.local_addr.to_string(), DEFAULT_LOCAL_ADDR);
        assert!(config.local_addr.ip().is_loopback());
        assert!(config.accounts.is_empty());
        assert_eq!(
            AccountConfig::default().upstream.security,
            SecurityMode::Tls
        );
        assert!(!config.allow_external_listener);
    }

    #[test]
    fn only_active_accounts_synchronize() {
        assert!(AccountLifecycle::Active.synchronizes());
        assert!(!AccountLifecycle::PendingAuth.synchronizes());
        assert!(!AccountLifecycle::CachedOnly.synchronizes());
        assert!(!AccountLifecycle::Disabled.synchronizes());
    }

    #[test]
    fn fetch_limits_have_explicit_defaults() {
        let config = Config::default();
        assert_eq!(config.max_fetch_bytes, DEFAULT_MAX_FETCH_BYTES);
        assert_eq!(
            config.max_concurrent_fetches,
            DEFAULT_MAX_CONCURRENT_FETCHES
        );
    }

    #[test]
    fn synchronization_and_logging_defaults_are_explicit() {
        let config = Config::default();
        assert_eq!(config.polling_interval, Duration::from_secs(300));
        assert_eq!(
            config.full_reconciliation_interval,
            Duration::from_secs(86_400)
        );
        assert_eq!(config.log_level, "info");
    }

    #[test]
    fn zero_sync_intervals_and_blank_log_level_are_rejected() {
        let mut config = valid_config();
        config.polling_interval = Duration::ZERO;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("polling_interval")
        ));

        let mut config = valid_config();
        config.full_reconciliation_interval = Duration::ZERO;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("full_reconciliation_interval")
        ));

        let mut config = valid_config();
        config.log_level = "  ".to_string();
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("log_level")
        ));
    }

    #[test]
    fn zero_fetch_limits_are_rejected() {
        let mut config = valid_config();
        config.max_fetch_bytes = 0;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("max_fetch_bytes")
        ));

        let mut config = valid_config();
        config.max_concurrent_fetches = 0;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("max_concurrent_fetches")
        ));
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
    fn sync_listener_requires_loopback_and_token() {
        let mut config = valid_config();
        config.sync_listen = Some("0.0.0.0:1144".parse().unwrap());
        config.sync_token = Some(SyncToken::new("secret").unwrap());
        assert!(config.validate().is_err());

        config.sync_listen = Some("127.0.0.1:1144".parse().unwrap());
        config.sync_token = None;
        assert!(config.validate().is_err());

        config.sync_token = Some(SyncToken::new("secret").unwrap());
        config.sync_listen = Some(config.local_addr);
        assert!(config.validate().is_err());

        config.sync_listen = Some("127.0.0.1:1144".parse().unwrap());
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn rpc_socket_requires_token_and_frame_limit() {
        let mut config = valid_config();
        config.rpc_socket = Some(std::path::PathBuf::from("/tmp/imapcacheproxy-rpc.sock"));
        assert!(config.validate().is_err());
        config.rpc_token = Some(SyncToken::new("rpc-secret").unwrap());
        config.rpc_max_frame_bytes = 0;
        assert!(config.validate().is_err());
        config.rpc_max_frame_bytes = 1024;
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn sync_token_debug_is_redacted() {
        let token = SyncToken::new("super-secret-token").unwrap();
        let debug = format!("{token:?}");
        assert!(!debug.contains("super-secret-token"));
        assert!(debug.contains("redacted"));
    }

    #[test]
    fn duplicate_mailbox_policies_are_rejected() {
        let mut config = valid_config();
        config.accounts[0].mailbox_policies = vec![
            MailboxPolicyConfig {
                name: "INBOX".to_string(),
                ..Default::default()
            },
            MailboxPolicyConfig {
                name: "inbox".to_string(),
                ..Default::default()
            },
        ];
        let err = config.validate().unwrap_err();
        assert!(
            matches!(err, Error::Config(message) if message.contains("duplicate mailbox policy"))
        );
    }

    #[test]
    fn zero_download_window_means_all_bodies() {
        let mut config = valid_config();
        config.accounts[0].sync_policy.download_recent_days = Some(0);
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn default_config_allows_zero_accounts() {
        assert_eq!(Config::default().validate(), Ok(()));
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
        config.accounts[0].upstream.port = 0;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("port")
        ));
    }

    #[test]
    fn blank_username_is_rejected() {
        let mut config = valid_config();
        config.accounts[0].upstream.username = "   ".to_string();
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("username")
        ));
    }

    #[test]
    fn host_with_whitespace_is_rejected() {
        let mut config = valid_config();
        config.accounts[0].upstream.host = "imap example.com".to_string();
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
    fn duplicate_account_names_are_rejected() {
        let mut config = valid_config();
        let mut duplicate = valid_account();
        duplicate.name = "WORK".to_string();
        config.accounts.push(duplicate);
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("duplicate account name")
        ));
    }

    #[test]
    fn account_names_cannot_contain_namespace_separator() {
        let mut config = valid_config();
        config.accounts[0].name = "work/archive".to_string();
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("account name")
        ));
    }

    #[test]
    fn incomplete_account_is_rejected() {
        let mut config = valid_config();
        config.accounts[0].auth_reference.clear();
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("auth_reference")
        ));
    }

    #[test]
    fn plaintext_requires_explicit_opt_in() {
        let mut config = valid_config();
        config.accounts[0].upstream.security = SecurityMode::Plaintext;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("allow_plaintext")
        ));
        config.accounts[0].allow_plaintext = true;
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn security_modes_report_encryption() {
        assert!(SecurityMode::Tls.is_encrypted());
        assert!(SecurityMode::StartTls.is_encrypted());
        assert!(!SecurityMode::Plaintext.is_encrypted());
    }

    #[test]
    fn parses_and_normalizes_smtp_identity() {
        assert_eq!(
            parse_smtp_mailbox("Alice <Alice@Example.COM>").unwrap(),
            "alice@example.com"
        );
        assert!(parse_smtp_mailbox("Alice <a@example.com>, Bob <b@example.com>").is_err());
        assert!(parse_smtp_mailbox("group: a@example.com, b@example.com;").is_err());
        assert!(normalize_smtp_address("<A@Example.COM>").is_ok());
        assert!(normalize_smtp_address("not-an-address").is_err());
    }

    #[test]
    fn smtp_profile_cannot_loop_to_the_listener() {
        let mut account = valid_account();
        account.smtp = Some(SmtpConfig {
            host: "127.0.0.1".to_string(),
            port: 2525,
            from: "alice@example.com".to_string(),
            ..SmtpConfig::default()
        });
        let config = Config {
            smtp_listener: SmtpListenerConfig {
                enabled: true,
                listen: Some("127.0.0.1:2525".parse().unwrap()),
                ..SmtpListenerConfig::default()
            },
            accounts: vec![account],
            ..Config::default()
        };
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("loop back")
        ));
    }

    #[test]
    fn global_fallback_requires_auth_reference_with_username() {
        let config = Config {
            smtp_fallback: Some(SmtpFallbackConfig {
                enabled: true,
                smtp: SmtpConfig {
                    host: "smtp.example.com".to_string(),
                    username: "fallback@example.com".to_string(),
                    from: "fallback@example.com".to_string(),
                    ..SmtpConfig::default()
                },
            }),
            ..Config::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn duplicate_smtp_identities_are_rejected() {
        let mut first = valid_account();
        first.smtp = Some(SmtpConfig {
            host: "smtp.example.com".to_string(),
            from: "alice@example.com".to_string(),
            ..SmtpConfig::default()
        });
        let mut second = valid_account();
        second.name = "second".to_string();
        second.smtp = Some(SmtpConfig {
            host: "smtp.example.com".to_string(),
            from: "Alice <ALICE@example.com>".to_string(),
            ..SmtpConfig::default()
        });
        let config = Config {
            accounts: vec![first, second],
            ..Config::default()
        };
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config(message) if message.contains("duplicate account SMTP identity")
        ));
    }
}
