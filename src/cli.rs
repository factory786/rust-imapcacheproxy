//! Structured command-line interface.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::config::{
    load_config_file_with_paths, parse_set_arguments, parse_show_arguments, parse_unset_arguments,
    Config, PolicyOption, PolicyShowTarget, PolicyTarget, PolicyValue, SecurityMode, SyncToken,
};
use crate::error::Error;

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

    /// Directory containing imapcacheproxy.db and messages; individual path flags override it.
    #[arg(long, value_name = "DIR")]
    pub data: Option<PathBuf>,
    /// Path to the metadata database.
    #[arg(long)]
    pub database_path: Option<PathBuf>,

    /// Directory for stored message content.
    #[arg(long)]
    pub storage_path: Option<PathBuf>,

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

    /// Default logging filter when RUST_LOG is not set.
    #[arg(long)]
    pub log_level: Option<String>,
}

/// Database and server settings used by commands that do not need global retention flags.
#[derive(Args, Debug, Clone)]
pub struct PolicyDatabaseArgs {
    /// TOML file defining server settings.
    #[arg(long)]
    pub config_file: Option<PathBuf>,
    /// Directory containing imapcacheproxy.db and messages; individual path flags override it.
    #[arg(long, value_name = "DIR")]
    pub data: Option<PathBuf>,
    /// Path to the metadata database.
    #[arg(long)]
    pub database_path: Option<PathBuf>,
    /// Directory for stored message content.
    #[arg(long)]
    pub storage_path: Option<PathBuf>,
    /// Unix-domain control socket path.
    #[arg(long)]
    pub control_socket: Option<PathBuf>,
    /// Default logging filter when RUST_LOG is not set.
    #[arg(long)]
    pub log_level: Option<String>,
}

impl PolicyDatabaseArgs {
    pub fn config_path(&self) -> Result<PathBuf> {
        match &self.config_file {
            Some(path) => Ok(path.clone()),
            None => default_user_config(std::env::home_dir().as_deref())?
                .context("no configuration file found; pass --config-file"),
        }
    }

    pub fn load(&self) -> Result<Config> {
        ConfigArgs {
            config_file: self.config_file.clone(),
            data: self.data.clone(),
            database_path: self.database_path.clone(),
            storage_path: self.storage_path.clone(),
            control_socket: self.control_socket.clone(),
            content_retention_days: None,
            storage_limit_bytes: None,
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
    #[arg(long)]
    pub local_addr: Option<SocketAddr>,

    /// Allow binding the local listener to a non-loopback address.
    #[arg(long)]
    pub allow_external_listener: bool,

    /// Largest FETCH section that may be buffered in memory.
    #[arg(long)]
    pub max_fetch_bytes: Option<u64>,

    /// Maximum concurrent FETCH commands across client sessions.
    #[arg(long)]
    pub max_concurrent_fetches: Option<usize>,

    /// Interval between background synchronization polls, in seconds.
    #[arg(long)]
    pub polling_interval_seconds: Option<u64>,

    /// Interval between full reconciliation passes, in seconds.
    #[arg(long)]
    pub full_reconciliation_interval_seconds: Option<u64>,

    /// Allow retained cached-only accounts to be served read-only.
    #[arg(long)]
    pub cached_only_serving: bool,

    /// Dedicated internal synchronization listener. Disabled by default.
    #[arg(long)]
    pub sync_listen: Option<SocketAddr>,

    /// Token for the internal synchronization listener. Falls back to
    /// IMAPCACHEPROXY_SYNC_TOKEN.
    #[arg(long)]
    pub sync_token: Option<String>,

    /// Largest literal accepted by the internal synchronization listener.
    #[arg(long)]
    pub sync_max_literal_bytes: Option<u64>,

    /// Unix-domain socket for the internal RPC adapter. Disabled by default.
    #[arg(long)]
    pub rpc_socket: Option<PathBuf>,

    /// Token for the internal RPC adapter. Falls back to IMAPCACHEPROXY_RPC_TOKEN.
    #[arg(long)]
    pub rpc_token: Option<String>,

    /// Largest frame accepted by the internal RPC adapter.
    #[arg(long)]
    pub rpc_max_frame_bytes: Option<u64>,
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
    /// Authenticate through a running server or defer until `auth start`.
    #[arg(long, value_enum, default_value_t = AuthModeArg::Later)]
    pub auth: AuthModeArg,
    /// Proactive authentication prompt policy.
    #[arg(long, value_enum, default_value_t = AuthPromptModeArg::Ask)]
    pub auth_prompt: AuthPromptModeArg,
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
    /// Save a password in the system Secret Service after successful login.
    #[arg(long)]
    pub save_password: bool,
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
    /// Show runtime authentication state without secrets.
    Status(AuthStatusArgs),
    /// List account authentication state without secrets.
    List(AuthListArgs),
    /// Start or update authentication for one account.
    Start(AuthStartArgs),
    /// Revoke one account's runtime credential.
    Revoke(AuthRevokeArgs),
    /// Save a verified password in the system keyring.
    SavePassword(AuthSavePasswordArgs),
    /// Open the authentication GUI.
    Gui(GuiArgs),
    /// Open a one-shot native authentication prompt.
    Prompt(AuthPromptArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum AuthPromptModeArg {
    Ask,
    Notify,
    Silent,
}

impl AuthPromptModeArg {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Notify => "notify",
            Self::Silent => "silent",
        }
    }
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
pub struct AuthPromptArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local account name.
    pub name: String,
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
    /// Save a password in the system Secret Service after successful login
    /// without asking.
    #[arg(long, conflicts_with = "no_save_password")]
    pub save_password: bool,
    /// Never save the password and never offer to save it.
    #[arg(long)]
    pub no_save_password: bool,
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
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthSavePasswordArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local account name.
    pub name: String,
    /// Protected file containing the secret.
    #[arg(long)]
    pub secret_file: Option<PathBuf>,
    /// File descriptor that supplies the secret.
    #[arg(long)]
    pub secret_fd: Option<i32>,
    /// Prompt on the terminal for the secret.
    #[arg(long)]
    pub secret_prompt: bool,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
pub struct AuthRevokeArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local account name.
    pub name: String,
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
pub struct AccountAuthPromptArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Local account name.
    pub name: String,
    /// Prompt when authentication is required.
    #[arg(long, value_enum)]
    pub mode: AuthPromptModeArg,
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

const CONFIG_OPTION_HELP: &str = r#"Configuration options (global config file only):
  OPTION                                  VALUE            DESCRIPTION
  local-addr                              IP:PORT          Local IMAP listener address
  allow-external-listener                 true/false       Permit a non-loopback listener
  max-fetch-bytes                         BYTES            Largest FETCH section buffered
  max-concurrent-fetches                  COUNT            Concurrent FETCH limit
  polling-interval-seconds                SECONDS          Background poll interval
  full-reconciliation-interval-seconds    SECONDS          Full reconciliation interval
  reload-interval-seconds                 SECONDS          Configuration reload check interval
  cached-only-serving                     true/false       Serve retained cached-only accounts
  log-level                               FILTER           Default log filter
  control-socket                          PATH             Unix control socket path
  secret-ttl                              SECONDS          Retain submitted passwords in encrypted memory; 0 = disabled

Examples:
  imapcacheproxy config set polling-interval-seconds 120 --yes
  imapcacheproxy config set log-level debug --yes
  imapcacheproxy config set secret-ttl 3600 --yes
  imapcacheproxy config unset polling-interval-seconds --yes

Run `imapcacheproxy config show` to see effective values. Most settings apply
after restart; `secret-ttl` reloads the running server immediately.
"#;

#[derive(Args, Debug, Clone)]
pub struct PolicyShowArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Account, mailbox, and option to show: `ACCOUNT`, `ACCOUNT MAILBOX`, or
    /// `ACCOUNT MAILBOX OPTION`.
    #[arg(value_name = "ARG", num_args = 0..)]
    pub arguments: Vec<String>,
    #[command(flatten)]
    pub output: OutputArgs,
}

impl PolicyShowArgs {
    pub fn parse_target(&self) -> Result<PolicyShowTarget> {
        Ok(parse_show_arguments(&self.arguments)?)
    }
}

#[derive(Args, Debug, Clone)]
pub struct PolicyFileArgs {
    /// TOML file defining the complete application configuration.
    #[arg(long)]
    pub config_file: Option<PathBuf>,
}

impl PolicyFileArgs {
    pub fn source(&self) -> Result<(PathBuf, bool)> {
        let path = match &self.config_file {
            Some(path) => path.clone(),
            None => default_user_config(std::env::home_dir().as_deref())?
                .context("no configuration file found; pass --config-file")?,
        };
        Ok((path, true))
    }
}

const POLICY_OPTION_HELP: &str = r#"Policy options (use hyphens, not underscores):
  OPTION                            SCOPE                     DESCRIPTION
  connection-limit                  account                   Maximum upstream connections (0-65535)
  interactive-reserve-connections   global, account           Connections kept free for interactive work
  headers-recent-days               global, account, mailbox  Days of raw headers to prefetch
  download-recent-days              global, account, mailbox  Days of complete bodies to prefetch
  download-on-demand                global, account, mailbox  Fetch a missing body on client demand (true/false)
  interactive-priority              global, account, mailbox  Let interactive fetches preempt background sync (true/false)
  interactive-max-wait-seconds      global, account, mailbox  Maximum seconds an interactive fetch waits
  interactive-max-bytes             global, account, mailbox  Largest interactive body; 0 = unlimited
  content-retention-days            global, account, mailbox  Evict content older than this many days; 0 = disabled
  storage-limit-bytes               global, mailbox           Evict oldest content above this size; 0 = unlimited

Scopes:
  -g OPTION VALUE                  Update global defaults in the configuration file
  ACCOUNT -a OPTION VALUE          Update the account and all its mailboxes
  ACCOUNT MAILBOX OPTION VALUE     Update one mailbox override

For `policy unset`, omit VALUE.

Examples:
  imapcacheproxy policy set -g headers-recent-days 365 --yes
  imapcacheproxy policy set work -a download-recent-days 14 --yes
  imapcacheproxy policy set work INBOX download-on-demand false --yes
  imapcacheproxy policy unset work INBOX storage-limit-bytes --yes
"#;

#[derive(Args, Debug, Clone)]
#[command(after_help = POLICY_OPTION_HELP)]
pub struct PolicySetArgs {
    #[command(flatten)]
    pub config: PolicyDatabaseArgs,
    /// Update global defaults in the configuration file.
    #[arg(short = 'g', long = "global")]
    pub global: bool,
    /// Apply the option to the account and all its mailboxes.
    #[arg(short = 'a', long = "all-mailboxes")]
    pub all_mailboxes: bool,
    /// Scope, option, and value: `-g OPTION VALUE`,
    /// `ACCOUNT -a OPTION VALUE`, or `ACCOUNT MAILBOX OPTION VALUE`.
    #[arg(value_name = "ARG", num_args = 1..)]
    pub arguments: Vec<String>,
    /// Confirm the policy change.
    #[arg(short = 'y', long)]
    pub yes: bool,
}

impl PolicySetArgs {
    pub fn parse_target(&self) -> Result<(PolicyTarget, PolicyOption, PolicyValue)> {
        Ok(parse_set_arguments(
            self.global,
            self.all_mailboxes,
            &self.arguments,
        )?)
    }
}

#[derive(Args, Debug, Clone)]
#[command(after_help = POLICY_OPTION_HELP)]
pub struct PolicyUnsetArgs {
    #[command(flatten)]
    pub config: PolicyDatabaseArgs,
    /// Update global defaults in the configuration file.
    #[arg(short = 'g', long = "global")]
    pub global: bool,
    /// Remove the override for the account and all its mailboxes.
    #[arg(short = 'a', long = "all-mailboxes")]
    pub all_mailboxes: bool,
    /// Scope and option: `-g OPTION`, `ACCOUNT -a OPTION`, or
    /// `ACCOUNT MAILBOX OPTION`.
    #[arg(value_name = "ARG", num_args = 1..)]
    pub arguments: Vec<String>,
    /// Confirm the policy change.
    #[arg(short = 'y', long)]
    pub yes: bool,
}

impl PolicyUnsetArgs {
    pub fn parse_target(&self) -> Result<(PolicyTarget, PolicyOption)> {
        Ok(parse_unset_arguments(
            self.global,
            self.all_mailboxes,
            &self.arguments,
        )?)
    }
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
pub struct SyncRunArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Restrict the manual synchronization to one configured account.
    #[arg(long)]
    pub account: Option<String>,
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
    /// Send one desktop notification and report whether the backend accepted it.
    NotifyTest(HealthArgs),
}

#[derive(Args, Debug, Clone)]
#[command(after_help = CONFIG_OPTION_HELP)]
pub struct ConfigShowArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
    /// Show one configuration option instead of the full configuration.
    #[arg(value_name = "OPTION")]
    pub option: Option<String>,
    #[command(flatten)]
    pub output: OutputArgs,
}

#[derive(Args, Debug, Clone)]
#[command(after_help = CONFIG_OPTION_HELP)]
pub struct ConfigSetArgs {
    #[command(flatten)]
    pub file: PolicyFileArgs,
    /// Configuration option to set.
    #[arg(value_name = "OPTION")]
    pub option: String,
    /// New value for the option.
    #[arg(value_name = "VALUE")]
    pub value: String,
    /// Confirm the configuration change.
    #[arg(short = 'y', long)]
    pub yes: bool,
}

#[derive(Args, Debug, Clone)]
#[command(after_help = CONFIG_OPTION_HELP)]
pub struct ConfigUnsetArgs {
    #[command(flatten)]
    pub file: PolicyFileArgs,
    /// Configuration option to remove.
    #[arg(value_name = "OPTION")]
    pub option: String,
    /// Confirm the configuration change.
    #[arg(short = 'y', long)]
    pub yes: bool,
}

#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    /// Show the resolved configuration with secrets omitted.
    Show(ConfigShowArgs),
    /// Set one global configuration option in the configuration file.
    Set(ConfigSetArgs),
    /// Remove one global configuration option so its default applies.
    Unset(ConfigUnsetArgs),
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
    /// Set the proactive authentication prompt policy.
    AuthPrompt(AccountAuthPromptArgs),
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
    /// Set one global, account, or mailbox policy option.
    Set(PolicySetArgs),
    /// Remove one global, account, or mailbox policy option.
    Unset(PolicyUnsetArgs),
    /// Validate a configuration file without writing.
    Validate(PolicyValidateArgs),
}

#[derive(Subcommand, Debug)]
pub enum SyncCommand {
    /// Show synchronization status.
    Status(SyncStatusArgs),
    /// Queue an immediate synchronization pass.
    Run(SyncRunArgs),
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
    /// Upstream authentication operations.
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

fn default_user_config(home: Option<&Path>) -> Result<Option<PathBuf>> {
    let Some(home) = home else { return Ok(None) };
    let path = home.join(".config/imapcacheproxy/config.toml");
    let exists = path
        .try_exists()
        .with_context(|| format!("check configuration file {}", path.display()))?;
    Ok(exists.then_some(path))
}

fn resolve_data_paths(
    database: Option<PathBuf>,
    storage: Option<PathBuf>,
    home: Option<&Path>,
) -> crate::error::Result<(PathBuf, PathBuf)> {
    if let (Some(database), Some(storage)) = (&database, &storage) {
        return Ok((database.clone(), storage.clone()));
    }

    let mut defaults = Config::default();
    if let Some(home) = home {
        match std::fs::metadata(&defaults.database_path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(Error::Config(format!(
                    "legacy database path {} is not a file",
                    defaults.database_path.display()
                )))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let cache = home.join(".cache/imapcacheproxy");
                defaults.database_path = cache.join("imapcacheproxy.db");
                defaults.storage_path = cache.join("messages");
            }
            Err(error) => {
                return Err(Error::Config(format!(
                    "check legacy database {}: {error}",
                    defaults.database_path.display()
                )))
            }
        }
    }
    Ok((
        database.unwrap_or(defaults.database_path),
        storage.unwrap_or(defaults.storage_path),
    ))
}

impl ConfigArgs {
    fn resolve(&self) -> Result<Config> {
        let home = std::env::home_dir();
        let path = match &self.config_file {
            Some(path) => Some(path.clone()),
            None => default_user_config(home.as_deref())?,
        };
        let resolve_paths = |database, storage| {
            resolve_data_paths(
                self.database_path
                    .clone()
                    .or_else(|| self.data.as_ref().map(|dir| dir.join("imapcacheproxy.db")))
                    .or(database),
                self.storage_path
                    .clone()
                    .or_else(|| self.data.as_ref().map(|dir| dir.join("messages")))
                    .or(storage),
                home.as_deref(),
            )
        };
        let mut config = match path {
            Some(path) => load_config_file_with_paths(&path, resolve_paths)
                .context("invalid configuration")?,
            None => {
                let (database_path, storage_path) = resolve_paths(None, None)?;
                Config {
                    database_path,
                    storage_path,
                    ..Config::default()
                }
            }
        };
        if let Some(path) = &self.control_socket {
            config.control_socket = Some(path.clone());
        }
        if let Some(days) = self.content_retention_days {
            config.retention.content_retention =
                (days > 0).then(|| Duration::from_secs(days.saturating_mul(86_400)));
        }
        if let Some(bytes) = self.storage_limit_bytes {
            config.retention.storage_limit_bytes = Some(bytes);
        }
        if let Some(level) = &self.log_level {
            config.log_level.clone_from(level);
        }
        Ok(config)
    }

    pub fn load(&self) -> Result<Config> {
        let mut config = self.resolve()?;
        apply_adapter_tokens(&mut config, None, None)?;
        config.validate().context("invalid configuration")?;
        Ok(config)
    }
}

fn apply_adapter_tokens(
    config: &mut Config,
    sync: Option<String>,
    rpc: Option<String>,
) -> Result<()> {
    if config.sync_listen.is_some() || sync.is_some() {
        config.sync_token = sync
            .or_else(|| std::env::var("IMAPCACHEPROXY_SYNC_TOKEN").ok())
            .map(SyncToken::new)
            .transpose()?;
    }
    if config.rpc_socket.is_some() || rpc.is_some() {
        config.rpc_token = rpc
            .or_else(|| std::env::var("IMAPCACHEPROXY_RPC_TOKEN").ok())
            .map(SyncToken::new)
            .transpose()?;
    }
    Ok(())
}

impl ServerArgs {
    pub fn load(&self) -> Result<Config> {
        let mut config = self.config.resolve()?;
        if let Some(addr) = self.local_addr {
            config.local_addr = addr;
        }
        config.allow_external_listener |= self.allow_external_listener;
        config.cached_only_serving |= self.cached_only_serving;
        if let Some(bytes) = self.max_fetch_bytes {
            config.max_fetch_bytes = bytes;
        }
        if let Some(count) = self.max_concurrent_fetches {
            config.max_concurrent_fetches = count;
        }
        if let Some(seconds) = self.polling_interval_seconds {
            config.polling_interval = Duration::from_secs(seconds);
        }
        if let Some(seconds) = self.full_reconciliation_interval_seconds {
            config.full_reconciliation_interval = Duration::from_secs(seconds);
        }
        if let Some(listen) = self.sync_listen {
            config.sync_listen = Some(listen);
        }
        if let Some(bytes) = self.sync_max_literal_bytes {
            config.sync_max_literal_bytes = bytes;
        }
        if let Some(socket) = &self.rpc_socket {
            config.rpc_socket = Some(socket.clone());
        }
        if let Some(bytes) = self.rpc_max_frame_bytes {
            config.rpc_max_frame_bytes = bytes;
        }
        apply_adapter_tokens(&mut config, self.sync_token.clone(), self.rpc_token.clone())?;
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
                assert_eq!(
                    args.config.database_path,
                    Some(PathBuf::from("data/test.db"))
                );
                assert_eq!(
                    args.config.storage_path,
                    Some(PathBuf::from("data/test-messages"))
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
    fn parses_global_policy_set_and_unset() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "set",
            "--config-file",
            "config.toml",
            "-g",
            "headers_recent_days",
            "30",
            "-y",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Policy {
                command: PolicyCommand::Set(args),
            }) => {
                assert!(args.global);
                assert!(!args.all_mailboxes);
                assert_eq!(args.arguments, ["headers_recent_days", "30"]);
                assert!(args.yes);
                let (target, option, value) = args.parse_target().unwrap();
                assert_eq!(target, PolicyTarget::Global);
                assert_eq!(option, PolicyOption::HeadersRecentDays);
                assert_eq!(value, PolicyValue::U64(30));
            }
            _ => panic!("unexpected command"),
        }

        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "unset",
            "--config-file",
            "config.toml",
            "-g",
            "content_retention_days",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Policy {
                command: PolicyCommand::Unset(args),
            }) => {
                assert!(args.global);
                assert_eq!(args.arguments, ["content_retention_days"]);
                let (target, option) = args.parse_target().unwrap();
                assert_eq!(target, PolicyTarget::Global);
                assert_eq!(option, PolicyOption::ContentRetentionDays);
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_account_all_mailboxes_policy_set_and_unset() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "set",
            "work",
            "-a",
            "connection_limit",
            "4",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Policy {
                command: PolicyCommand::Set(args),
            }) => {
                assert!(args.all_mailboxes);
                let (target, option, value) = args.parse_target().unwrap();
                assert_eq!(
                    target,
                    PolicyTarget::Account {
                        account: "work".to_string()
                    }
                );
                assert_eq!(option, PolicyOption::ConnectionLimit);
                assert_eq!(value, PolicyValue::U16(4));
            }
            _ => panic!("unexpected command"),
        }

        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "unset",
            "work",
            "-a",
            "download_on_demand",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Policy {
                command: PolicyCommand::Unset(args),
            }) => {
                let (target, option) = args.parse_target().unwrap();
                assert_eq!(
                    target,
                    PolicyTarget::Account {
                        account: "work".to_string()
                    }
                );
                assert_eq!(option, PolicyOption::DownloadOnDemand);
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_mailbox_policy_set_and_unset() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "set",
            "work",
            "INBOX/Archive",
            "storage_limit_bytes",
            "4096",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Policy {
                command: PolicyCommand::Set(args),
            }) => {
                let (target, option, value) = args.parse_target().unwrap();
                assert_eq!(
                    target,
                    PolicyTarget::Mailbox {
                        account: "work".to_string(),
                        mailbox: "INBOX/Archive".to_string()
                    }
                );
                assert_eq!(option, PolicyOption::StorageLimitBytes);
                assert_eq!(value, PolicyValue::U64(4096));
            }
            _ => panic!("unexpected command"),
        }

        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "unset",
            "work",
            "INBOX/Archive",
            "storage_limit_bytes",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Policy {
                command: PolicyCommand::Unset(args),
            }) => {
                let (target, option) = args.parse_target().unwrap();
                assert_eq!(
                    target,
                    PolicyTarget::Mailbox {
                        account: "work".to_string(),
                        mailbox: "INBOX/Archive".to_string()
                    }
                );
                assert_eq!(option, PolicyOption::StorageLimitBytes);
            }
            _ => panic!("unexpected command"),
        }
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
    fn parses_sync_run_with_account_filter() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "sync",
            "run",
            "--account",
            "work",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Sync {
                command: SyncCommand::Run(args),
            }) => {
                assert_eq!(args.account.as_deref(), Some("work"));
                assert!(args.output.json);
            }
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
