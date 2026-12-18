//! Structured command-line interface.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::config::{load_config_file, Config, RetentionConfig, SecurityMode, SyncToken};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SecurityModeArg {
    Tls,
    StartTls,
    Plaintext,
}

impl From<SecurityModeArg> for SecurityMode {
    fn from(value: SecurityModeArg) -> Self {
        match value {
            SecurityModeArg::Tls => SecurityMode::Tls,
            SecurityModeArg::StartTls => SecurityMode::StartTls,
            SecurityModeArg::Plaintext => SecurityMode::Plaintext,
        }
    }
}

/// Configuration shared by server, health, and read-only commands.
#[derive(Args, Debug, Clone)]
pub struct ConfigArgs {
    /// TOML file defining server settings. Account definitions are managed by `account`.
    #[arg(long)]
    pub config_file: Option<PathBuf>,

    /// Path to the metadata database.
    #[arg(long, default_value = "data/imapcacheproxy.db")]
    pub database_path: PathBuf,

    /// Directory for stored message content.
    #[arg(long, default_value = "data/messages")]
    pub storage_path: PathBuf,

    /// Unix-domain control socket path. Defaults to the XDG runtime directory,
    /// then to the database directory.
    #[arg(long)]
    pub control_socket: Option<PathBuf>,

    /// Evict complete message content older than this many days.
    #[arg(long)]
    pub content_retention_days: Option<u64>,

    /// Evict oldest complete content when storage exceeds this many bytes.
    #[arg(long)]
    pub storage_limit_bytes: Option<u64>,

    /// Local vault user to unlock. Defaults to the first user.
    #[arg(long)]
    pub vault_user: Option<String>,
    /// Default logging filter when RUST_LOG is not set.
    #[arg(long, default_value = "info")]
    pub log_level: String,
}

/// Database and server settings used by commands that do not need global retention flags.
#[derive(Args, Debug, Clone)]
pub struct PolicyDatabaseArgs {
    /// TOML file defining server settings.
    #[arg(long)]
    pub config_file: Option<PathBuf>,
    /// Path to the metadata database.
    #[arg(long, default_value = "data/imapcacheproxy.db")]
    pub database_path: PathBuf,
    /// Directory for stored message content.
    #[arg(long, default_value = "data/messages")]
    pub storage_path: PathBuf,
    /// Unix-domain control socket path.
    #[arg(long)]
    pub control_socket: Option<PathBuf>,
    /// Default logging filter when RUST_LOG is not set.
    #[arg(long, default_value = "info")]
    pub log_level: String,
}

impl PolicyDatabaseArgs {
    pub fn load(&self) -> Result<Config> {
        ConfigArgs {
            config_file: self.config_file.clone(),
            database_path: self.database_path.clone(),
            storage_path: self.storage_path.clone(),
            control_socket: self.control_socket.clone(),
            content_retention_days: None,
            storage_limit_bytes: None,
            vault_user: None,
            log_level: self.log_level.clone(),
        }
        .load()
    }
}

#[derive(Args, Debug, Clone)]
pub struct ServerArgs {
    #[command(flatten)]
    pub config: ConfigArgs,

    /// Address for the local IMAP listener.
    #[arg(long, default_value = "127.0.0.1:1143")]
    pub local_addr: SocketAddr,

    /// Allow binding the local listener to a non-loopback address.
    #[arg(long)]
    pub allow_external_listener: bool,

    /// Largest FETCH section that may be buffered in memory.
    #[arg(long, default_value_t = crate::config::DEFAULT_MAX_FETCH_BYTES)]
    pub max_fetch_bytes: u64,

    /// Maximum concurrent FETCH commands across client sessions.
    #[arg(long, default_value_t = crate::config::DEFAULT_MAX_CONCURRENT_FETCHES)]
    pub max_concurrent_fetches: usize,

    /// Interval between background synchronization polls, in seconds.
    #[arg(long, default_value_t = 300)]
    pub polling_interval_seconds: u64,

    /// Interval between full reconciliation passes, in seconds.
    #[arg(long, default_value_t = 86_400)]
    pub full_reconciliation_interval_seconds: u64,

    /// Allow retained cached-only accounts to be served read-only.
    #[arg(long)]
    pub cached_only_serving: bool,

    /// Protected file containing the credential-vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,

    /// File descriptor that supplies the credential-vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,

    /// Prompt on the terminal for the credential-vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,

    /// Dedicated internal synchronization listener. Disabled by default.
    #[arg(long)]
    pub sync_listen: Option<SocketAddr>,

    /// Token for the internal synchronization listener. Falls back to
    /// IMAPCACHEPROXY_SYNC_TOKEN.
    #[arg(long)]
    pub sync_token: Option<String>,

    /// Largest literal accepted by the internal synchronization listener.
    #[arg(long, default_value_t = crate::config::DEFAULT_SYNC_MAX_LITERAL_BYTES)]
    pub sync_max_literal_bytes: u64,

    /// Unix-domain socket for the internal RPC adapter. Disabled by default.
    #[arg(long)]
    pub rpc_socket: Option<PathBuf>,

    /// Token for the internal RPC adapter. Falls back to IMAPCACHEPROXY_RPC_TOKEN.
    #[arg(long)]
    pub rpc_token: Option<String>,

    /// Largest frame accepted by the internal RPC adapter.
    #[arg(long, default_value_t = crate::config::DEFAULT_RPC_MAX_FRAME_BYTES)]
    pub rpc_max_frame_bytes: u64,
}

#[derive(Args, Debug, Clone)]
pub struct HealthArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
}

#[derive(Args, Debug, Clone)]
pub struct ServerStatusArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct OutputArgs {
    /// Print machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum AuthModeArg {
    Now,
    Later,
}

#[derive(Args, Debug, Clone)]
pub struct AccountAddArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Stable local account name.
    pub name: String,
    /// Upstream IMAP host.
    #[arg(long)]
    pub host: String,
    /// Upstream IMAP port.
    #[arg(long, default_value_t = 993)]
    pub port: u16,
    /// Upstream transport security.
    #[arg(long, value_enum, default_value_t = SecurityModeArg::Tls)]
    pub security: SecurityModeArg,
    /// Upstream IMAP username.
    #[arg(long)]
    pub username: String,
    /// Opaque credential reference. Secrets are never stored here.
    #[arg(long, default_value = "default-credentials")]
    pub auth_reference: String,
    /// TLS server name override.
    #[arg(long)]
    pub tls_server_name: Option<String>,
    /// Allow plaintext upstream security.
    #[arg(long)]
    pub allow_plaintext: bool,
    /// Maximum upstream connections.
    #[arg(long, default_value_t = 1)]
    pub connection_limit: u16,
    /// Backoff in seconds after upstream failures.
    #[arg(long, default_value_t = 30)]
    pub backoff_seconds: u64,
    /// Local user allowed to access this account.
    #[arg(long = "local-user")]
    pub local_user: Vec<String>,
    /// Authenticate now or defer until `auth start`.
    #[arg(long, value_enum, default_value_t = AuthModeArg::Later)]
    pub auth: AuthModeArg,
    /// Authentication method used when `--auth now` is given.
    #[arg(long, value_enum, default_value_t = AuthMethodArg::Password)]
    pub auth_method: AuthMethodArg,
    /// Protected file containing the authentication secret.
    #[arg(long)]
    pub secret_file: Option<PathBuf>,
    /// File descriptor that supplies the authentication secret.
    #[arg(long)]
    pub secret_fd: Option<i32>,
    /// Prompt on the terminal for the authentication secret.
    #[arg(long)]
    pub secret_prompt: bool,
    /// Protected PEM file containing the client certificate.
    #[arg(long)]
    pub certificate_file: Option<PathBuf>,
    /// OAuth device authorization endpoint.
    #[arg(long)]
    pub oauth_device_endpoint: Option<String>,
    /// OAuth token endpoint.
    #[arg(long)]
    pub oauth_token_endpoint: Option<String>,
    /// OAuth client identifier.
    #[arg(long)]
    pub oauth_client_id: Option<String>,
    /// OAuth scope.
    #[arg(long)]
    pub oauth_scope: Option<String>,
    /// Protected file containing the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor that supplies the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt on the terminal for the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AccountNameArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local account name.
    pub name: String,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Subcommand, Debug, Clone)]
pub enum AuthCommand {
    /// Create the credential vault and set its passphrase.
    Init(AuthInitArgs),
    /// Show credential-vault status without reading secrets.
    Status(AuthStatusArgs),
    /// Verify the vault passphrase without changing server state.
    Verify(AuthVerifyArgs),
    /// List account authentication state without secrets.
    List(AuthListArgs),
    /// Start or update authentication for one account.
    Start(AuthStartArgs),
    /// Unlock a running server's credential vault.
    Unlock(AuthUnlockArgs),
    /// Lock a running server's credential vault.
    Lock(AuthLockArgs),
    /// Revoke one account secret.
    Revoke(AuthRevokeArgs),
    /// Import account secrets from a protected JSON file.
    Import(AuthImportArgs),
    /// Manage local vault users.
    User(AuthUserArgs),
    /// Open the authentication GUI.
    Gui(GuiArgs),
}

#[derive(Args, Debug, Clone)]
pub struct AuthUserArgs {
    #[command(subcommand)]
    pub command: AuthUserCommand,
}

#[derive(Subcommand, Debug, Clone)]
pub enum AuthUserCommand {
    /// Add a local vault user.
    Add(AuthUserAddArgs),
    /// List local vault users without secrets.
    List(AuthUserListArgs),
    /// Remove a local vault user and that user's key wraps.
    Remove(AuthUserRemoveArgs),
    /// Change a local vault user's passphrase.
    Passwd(AuthUserPasswdArgs),
    /// Grant one user access to one account.
    Grant(AuthUserGrantArgs),
    /// Revoke one user's access to one account.
    Revoke(AuthUserRevokeArgs),
}

#[derive(Args, Debug, Clone)]
pub struct AuthUserAddArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local vault username.
    pub name: String,
    /// Protected file containing the new user's passphrase.
    #[arg(long)]
    pub new_passphrase_file: Option<PathBuf>,
    /// File descriptor supplying the new user's passphrase.
    #[arg(long)]
    pub new_passphrase_fd: Option<i32>,
    /// Prompt for the new user's passphrase.
    #[arg(long)]
    pub new_passphrase_prompt: bool,
    /// Protected file containing the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor supplying the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt for the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthUserListArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthUserRemoveArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local vault username.
    pub name: String,
    /// Protected file containing the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor supplying the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt for the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthUserGrantArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local vault username.
    pub name: String,
    /// Local account name.
    pub account: String,
    /// Protected file containing the target user's passphrase.
    #[arg(long)]
    pub user_passphrase_file: Option<PathBuf>,
    /// File descriptor supplying the target user's passphrase.
    #[arg(long)]
    pub user_passphrase_fd: Option<i32>,
    /// Prompt for the target user's passphrase.
    #[arg(long)]
    pub user_passphrase_prompt: bool,
    /// Protected file containing the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor supplying the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt for the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthUserRevokeArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local vault username.
    pub name: String,
    /// Local account name.
    pub account: String,
    /// Protected file containing the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor supplying the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt for the current vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthUserPasswdArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local vault username.
    pub name: String,
    /// Protected file containing the current user passphrase.
    #[arg(long)]
    pub old_passphrase_file: Option<PathBuf>,
    /// File descriptor supplying the current user passphrase.
    #[arg(long)]
    pub old_passphrase_fd: Option<i32>,
    /// Prompt for the current user passphrase.
    #[arg(long)]
    pub old_passphrase_prompt: bool,
    /// Protected file containing the new user passphrase.
    #[arg(long)]
    pub new_passphrase_file: Option<PathBuf>,
    /// File descriptor supplying the new user passphrase.
    #[arg(long)]
    pub new_passphrase_fd: Option<i32>,
    /// Prompt for the new user passphrase.
    #[arg(long)]
    pub new_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum AuthMethodArg {
    Password,
    Oauth,
    ClientCertificate,
    Kerberos,
    Auto,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum AuthFilterArg {
    All,
    Pending,
    Completed,
}

#[derive(Args, Debug, Clone)]
pub struct AuthListArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Filter by authentication state.
    #[arg(long, value_enum, default_value_t = AuthFilterArg::All)]
    pub filter: AuthFilterArg,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthStartArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local account name.
    pub name: String,
    /// Authentication method.
    #[arg(long, value_enum, default_value_t = AuthMethodArg::Password)]
    pub method: AuthMethodArg,
    /// Protected file containing the secret.
    #[arg(long)]
    pub secret_file: Option<PathBuf>,
    /// File descriptor that supplies the secret.
    #[arg(long)]
    pub secret_fd: Option<i32>,
    /// Prompt on the terminal for the secret.
    #[arg(long)]
    pub secret_prompt: bool,
    /// Protected PEM file containing the client certificate.
    #[arg(long)]
    pub certificate_file: Option<PathBuf>,
    /// OAuth device authorization endpoint.
    #[arg(long)]
    pub oauth_device_endpoint: Option<String>,
    /// OAuth token endpoint.
    #[arg(long)]
    pub oauth_token_endpoint: Option<String>,
    /// OAuth client identifier.
    #[arg(long)]
    pub oauth_client_id: Option<String>,
    /// OAuth scope.
    #[arg(long)]
    pub oauth_scope: Option<String>,
    /// Protected file containing the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor that supplies the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt on the terminal for the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthUnlockArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Protected file containing the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor that supplies the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt on the terminal for the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthLockArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthRevokeArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local account name.
    pub name: String,
    /// Secret type to revoke.
    #[arg(long, default_value = "password")]
    pub secret_type: String,
    /// Protected file containing the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor that supplies the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt on the terminal for the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthImportArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Protected JSON file with account, secret_type, and secret entries.
    #[arg(long)]
    pub file: PathBuf,
    /// Protected file containing the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor that supplies the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt on the terminal for the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthInitArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local vault username.
    #[arg(long, default_value = "local")]
    pub username: String,
    /// Protected file containing the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor that supplies the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt on the terminal for the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthStatusArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthVerifyArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Protected file containing the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    /// File descriptor that supplies the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_fd: Option<i32>,
    /// Prompt on the terminal for the vault passphrase.
    #[arg(long)]
    pub vault_passphrase_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AccountCachedOnlyArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local account name.
    pub name: String,
    /// Enable or disable cached-only serving for this account.
    #[arg(long, action = clap::ArgAction::Set, default_value_t = true)]
    pub enabled: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AccountPurgeArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local account name.
    pub name: String,
    /// Confirm permanent deletion.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Debug, Clone)]
pub struct AccountImportArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// TOML file containing account metadata.
    #[arg(long)]
    pub file: PathBuf,
    /// Confirm importing account metadata.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Debug, Clone)]
pub struct AccountExportArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Write TOML metadata to this file instead of stdout.
    #[arg(long)]
    pub file: Option<PathBuf>,
}

#[derive(Args, Debug, Clone)]
pub struct GuiArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Loopback address for the web GUI. Use port 0 for an ephemeral port.
    #[arg(long, default_value = "127.0.0.1:0")]
    pub listen: SocketAddr,
    /// Start the native desktop GUI instead of the web GUI.
    #[arg(long)]
    pub native: bool,
}

#[derive(Args, Debug, Clone)]
pub struct AccountListArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct PolicyShowArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct PolicyFileArgs {
    /// TOML file defining the complete application configuration.
    #[arg(long)]
    pub config_file: Option<PathBuf>,
}

impl PolicyFileArgs {
    pub fn source(&self) -> Result<(PathBuf, bool)> {
        let path = self
            .config_file
            .clone()
            .ok_or_else(|| anyhow::anyhow!("policy editing requires --config-file"))?;
        Ok((path, true))
    }
}

#[derive(Args, Debug, Clone)]
pub struct PolicySetArgs {
    #[command(flatten)]
    pub config: PolicyDatabaseArgs,
    /// Account name containing the mailbox.
    #[arg(long)]
    pub account: String,
    /// Mailbox name to override.
    #[arg(long)]
    pub mailbox: String,
    /// Proactive download window in days; 0 means all messages.
    #[arg(long)]
    pub download_recent_days: Option<u64>,
    /// Whether a cache miss may fetch content from upstream.
    #[arg(long)]
    pub download_on_demand: Option<bool>,
    /// Age-based content retention in days; 0 disables retention.
    #[arg(long, id = "policy_content_retention_days")]
    pub content_retention_days: Option<u64>,
    /// Complete-content byte limit for the mailbox; 0 disables it.
    #[arg(long, id = "policy_storage_limit_bytes")]
    pub storage_limit_bytes: Option<u64>,
    /// Confirm updating the account record.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Debug, Clone)]
pub struct PolicyUnsetArgs {
    #[command(flatten)]
    pub config: PolicyDatabaseArgs,
    /// Account name containing the mailbox.
    #[arg(long)]
    pub account: String,
    /// Mailbox name whose override is removed.
    #[arg(long)]
    pub mailbox: String,
    /// Confirm updating the account record.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Debug, Clone)]
pub struct PolicyValidateArgs {
    #[command(flatten)]
    pub file: PolicyFileArgs,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct SyncStatusArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct OutboxListArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Restrict output to one configured account.
    #[arg(long)]
    pub account: Option<String>,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct OutboxShowArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Outbox row identifier.
    #[arg(long)]
    pub id: i64,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct CacheStatsArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Subcommand, Debug)]
pub enum ServerCommand {
    /// Start the local IMAP service.
    Run(Box<ServerArgs>),
    /// Report daemon liveness through the control socket.
    Status(ServerStatusArgs),
    /// Print a health report and exit.
    Health(HealthArgs),
    /// Validate configuration without opening listeners.
    CheckConfig(HealthArgs),
}

#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    /// Print the resolved configuration with secrets omitted.
    Show(HealthArgs),
    /// Validate the resolved configuration.
    Validate(HealthArgs),
}

#[derive(Subcommand, Debug)]
pub enum AccountCommand {
    /// Add an account definition.
    Add(Box<AccountAddArgs>),
    /// List stored accounts.
    List(AccountListArgs),
    /// Show one account.
    Show(AccountNameArgs),
    /// Disable an account without deleting its cache.
    Disable(AccountNameArgs),
    /// Enable a retained account.
    Enable(AccountNameArgs),
    /// Retain an account as cached-only.
    Remove(AccountNameArgs),
    /// Set the cached-only serving opt-in for an account.
    CachedOnly(AccountCachedOnlyArgs),
    /// Permanently delete an account and its cache.
    Purge(AccountPurgeArgs),
    /// Import account metadata from TOML.
    Import(AccountImportArgs),
    /// Export account metadata to TOML.
    Export(AccountExportArgs),
    /// Open the account-management GUI.
    Gui(GuiArgs),
}

#[derive(Subcommand, Debug)]
pub enum PolicyCommand {
    /// Show effective account and mailbox policy.
    Show(PolicyShowArgs),
    /// Set or create a mailbox policy override.
    Set(PolicySetArgs),
    /// Remove a mailbox policy override.
    Unset(PolicyUnsetArgs),
    /// Validate a configuration file without writing.
    Validate(PolicyValidateArgs),
}

#[derive(Subcommand, Debug)]
pub enum SyncCommand {
    /// Show synchronization status.
    Status(SyncStatusArgs),
}

#[derive(Subcommand, Debug)]
pub enum OutboxCommand {
    /// List Outbox messages.
    List(OutboxListArgs),
    /// Show one Outbox message.
    Show(OutboxShowArgs),
}

#[derive(Subcommand, Debug)]
pub enum CacheCommand {
    /// Show message storage statistics.
    Stats(CacheStatsArgs),
}

#[derive(Subcommand, Debug)]
pub enum InternalCommand {
    /// Start the service with the internal synchronization listener enabled.
    Sync(ServerArgs),
    /// Start the service with the internal RPC listener enabled.
    Rpc(ServerArgs),
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Local IMAP server operations.
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },
    /// Configuration operations.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Account operations.
    Account {
        #[command(subcommand)]
        command: AccountCommand,
    },
    /// Mailbox policy operations.
    Policy {
        #[command(subcommand)]
        command: PolicyCommand,
    },
    /// Synchronization operations.
    Sync {
        #[command(subcommand)]
        command: SyncCommand,
    },
    /// Outbox operations.
    Outbox {
        #[command(subcommand)]
        command: OutboxCommand,
    },
    /// Cache and storage operations.
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
    /// Credential vault operations.
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
    /// Internal control-plane listeners.
    Internal {
        #[command(subcommand)]
        command: InternalCommand,
    },
}

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "Persistent, synchronization-based local IMAP mailbox cache"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Compatibility alias for `server health`.
    #[arg(long)]
    pub health: bool,

    #[command(flatten)]
    pub legacy: ServerArgs,
}

impl ConfigArgs {
    pub fn into_config(&self) -> Result<Config> {
        Ok(Config {
            local_addr: "127.0.0.1:1143".parse()?,
            allow_external_listener: false,
            local_tls_cert: None,
            local_tls_key: None,
            accounts: Vec::new(),
            database_path: self.database_path.clone(),
            storage_path: self.storage_path.clone(),
            control_socket: self.control_socket.clone(),
            retention: RetentionConfig {
                content_retention: self
                    .content_retention_days
                    .filter(|days| *days > 0)
                    .map(|days| Duration::from_secs(days.saturating_mul(86_400))),
                storage_limit_bytes: self.storage_limit_bytes,
            },
            max_fetch_bytes: crate::config::DEFAULT_MAX_FETCH_BYTES,
            max_concurrent_fetches: crate::config::DEFAULT_MAX_CONCURRENT_FETCHES,
            polling_interval: Duration::from_secs(300),
            full_reconciliation_interval: Duration::from_secs(86_400),
            reload_source: None,
            reload_source_is_config: false,
            cached_only_serving: false,
            vault_passphrase_file: None,
            vault_passphrase_fd: None,
            vault_passphrase_prompt: false,
            vault_username: self.vault_user.clone(),
            reload_interval: Duration::from_secs(30),
            log_level: self.log_level.clone(),
            sync_listen: None,
            sync_token: None,
            sync_max_literal_bytes: crate::config::DEFAULT_SYNC_MAX_LITERAL_BYTES,
            rpc_socket: None,
            rpc_token: None,
            rpc_max_frame_bytes: crate::config::DEFAULT_RPC_MAX_FRAME_BYTES,
        })
    }

    pub fn load(&self) -> Result<Config> {
        let config = match &self.config_file {
            Some(path) => load_config_file(path).context("invalid configuration")?,
            None => self.into_config().context("invalid configuration")?,
        };
        config.validate().context("invalid configuration")?;
        Ok(config)
    }
}

impl ServerArgs {
    pub fn into_config(&self) -> Result<Config> {
        let mut config = self.config.into_config()?;
        config.local_addr = self.local_addr;
        config.allow_external_listener = self.allow_external_listener;
        config.max_fetch_bytes = self.max_fetch_bytes;
        config.max_concurrent_fetches = self.max_concurrent_fetches;
        config.polling_interval = Duration::from_secs(self.polling_interval_seconds);
        config.full_reconciliation_interval =
            Duration::from_secs(self.full_reconciliation_interval_seconds);
        config.cached_only_serving = self.cached_only_serving;
        config.vault_passphrase_file = self.vault_passphrase_file.clone();
        config.vault_passphrase_fd = self.vault_passphrase_fd;
        config.vault_passphrase_prompt = self.vault_passphrase_prompt;
        if let Some(path) = &self.config.config_file {
            config.reload_source = Some(path.clone());
            config.reload_source_is_config = true;
        }
        config.sync_listen = self.sync_listen;
        config.sync_token = self
            .sync_token
            .clone()
            .or_else(|| std::env::var("IMAPCACHEPROXY_SYNC_TOKEN").ok())
            .map(SyncToken::new)
            .transpose()?;
        config.sync_max_literal_bytes = self.sync_max_literal_bytes;
        config.rpc_socket = self.rpc_socket.clone();
        config.rpc_token = self
            .rpc_token
            .clone()
            .or_else(|| std::env::var("IMAPCACHEPROXY_RPC_TOKEN").ok())
            .map(SyncToken::new)
            .transpose()?;
        config.rpc_max_frame_bytes = self.rpc_max_frame_bytes;
        Ok(config)
    }

    pub fn load(&self) -> Result<Config> {
        let config = match &self.config.config_file {
            Some(path) => load_config_file(path).context("invalid configuration")?,
            None => self.into_config().context("invalid configuration")?,
        };
        config.validate().context("invalid configuration")?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_health() {
        let cli = Cli::try_parse_from(["imapcacheproxy", "server", "health"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Server {
                command: ServerCommand::Health(_)
            })
        ));
    }

    #[test]
    fn parses_nested_policy_show_with_json() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "show",
            "--config-file",
            "config.toml",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Policy {
                command: PolicyCommand::Show(args),
            }) => {
                assert!(args.output.json);
                assert_eq!(
                    args.config.config_file.unwrap(),
                    PathBuf::from("config.toml")
                );
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn legacy_health_alias_parses() {
        let cli = Cli::try_parse_from(["imapcacheproxy", "--health"]).unwrap();
        assert!(cli.health);
        assert!(cli.command.is_none());
    }

    #[test]
    fn parses_outbox_list_for_one_account() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "outbox",
            "list",
            "--account",
            "work",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Outbox {
                command: OutboxCommand::List(args),
            }) => {
                assert_eq!(args.account.as_deref(), Some("work"));
                assert!(args.output.json);
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn rejects_unknown_subcommand() {
        assert!(Cli::try_parse_from(["imapcacheproxy", "nonsense"]).is_err());
    }

    #[test]
    fn server_run_accepts_server_flags() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "server",
            "run",
            "--database-path",
            "data/test.db",
            "--storage-path",
            "data/test-messages",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Server {
                command: ServerCommand::Run(args),
            }) => {
                assert_eq!(args.config.database_path, PathBuf::from("data/test.db"));
                assert_eq!(
                    args.config.storage_path,
                    PathBuf::from("data/test-messages")
                );
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn rejects_removed_upstream_account_flags() {
        assert!(Cli::try_parse_from([
            "imapcacheproxy",
            "server",
            "run",
            "--upstream-host",
            "imap.example.test",
        ])
        .is_err());
    }
    #[test]
    fn parses_policy_set_and_unset() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "set",
            "--config-file",
            "config.toml",
            "--account",
            "work",
            "--mailbox",
            "INBOX",
            "--download-recent-days",
            "7",
            "--download-on-demand",
            "false",
            "--content-retention-days",
            "90",
            "--storage-limit-bytes",
            "4096",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Policy {
                command: PolicyCommand::Set(args),
            }) => {
                assert_eq!(args.account, "work");
                assert_eq!(args.mailbox, "INBOX");
                assert_eq!(args.download_recent_days, Some(7));
                assert_eq!(args.download_on_demand, Some(false));
                assert_eq!(args.content_retention_days, Some(90));
                assert_eq!(args.storage_limit_bytes, Some(4096));
                assert!(args.yes);
            }
            _ => panic!("unexpected command"),
        }

        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "unset",
            "--config-file",
            "config.toml",
            "--account",
            "work",
            "--mailbox",
            "INBOX",
            "--yes",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Policy {
                command: PolicyCommand::Unset(_)
            })
        ));
    }

    #[test]
    fn parses_account_add_and_lifecycle_commands() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "account",
            "add",
            "work",
            "--host",
            "imap.example.test",
            "--username",
            "alice",
            "--auth",
            "now",
            "--local-user",
            "alice",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Account {
                command: AccountCommand::Add(args),
            }) => {
                assert_eq!(args.name, "work");
                assert_eq!(args.host, "imap.example.test");
                assert_eq!(args.username, "alice");
                assert!(matches!(args.auth, AuthModeArg::Now));
                assert_eq!(args.local_user, vec!["alice".to_string()]);
            }
            _ => panic!("unexpected command"),
        }

        let cli = Cli::try_parse_from(["imapcacheproxy", "account", "disable", "work"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Account {
                command: AccountCommand::Disable(_)
            })
        ));
    }

    #[test]
    fn parses_account_import_export_and_purge() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "account",
            "import",
            "--file",
            "accounts.toml",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Account {
                command: AccountCommand::Import(args),
            }) => {
                assert_eq!(args.file, PathBuf::from("accounts.toml"));
                assert!(args.yes);
            }
            _ => panic!("unexpected command"),
        }

        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "account",
            "export",
            "--file",
            "export.toml",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Account {
                command: AccountCommand::Export(args),
            }) => assert_eq!(args.file, Some(PathBuf::from("export.toml"))),
            _ => panic!("unexpected command"),
        }

        let cli =
            Cli::try_parse_from(["imapcacheproxy", "account", "purge", "work", "--yes"]).unwrap();
        match cli.command {
            Some(Command::Account {
                command: AccountCommand::Purge(args),
            }) => {
                assert_eq!(args.name, "work");
                assert!(args.yes);
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_account_and_auth_gui_commands() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "account",
            "gui",
            "--listen",
            "127.0.0.1:9000",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Account {
                command: AccountCommand::Gui(args),
            }) => {
                assert_eq!(args.listen, "127.0.0.1:9000".parse().unwrap());
                assert!(!args.native);
            }
            _ => panic!("unexpected command"),
        }

        let cli = Cli::try_parse_from(["imapcacheproxy", "auth", "gui", "--native"]).unwrap();
        match cli.command {
            Some(Command::Auth {
                command: AuthCommand::Gui(args),
            }) => assert!(args.native),
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_server_status() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "server",
            "status",
            "--control-socket",
            "control.sock",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Server {
                command: ServerCommand::Status(args),
            }) => {
                assert_eq!(
                    args.config.control_socket,
                    Some(PathBuf::from("control.sock"))
                );
                assert!(args.output.json);
            }
            _ => panic!("unexpected command"),
        }
    }
}
