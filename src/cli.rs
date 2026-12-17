//! Structured command-line interface.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::config::{
    load_accounts_file, load_config_file, AccountConfig, Config, RetentionConfig, SecurityMode,
    SyncPolicyConfig, SyncToken, UpstreamConfig,
};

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
    /// TOML file defining the complete application configuration.
    #[arg(long)]
    pub config_file: Option<PathBuf>,

    /// TOML file defining multiple upstream accounts.
    #[arg(long)]
    pub accounts_file: Option<PathBuf>,

    /// Stable local name for the single CLI-configured account.
    #[arg(long, default_value = "default")]
    pub account_name: String,

    /// Upstream IMAP host.
    #[arg(long)]
    pub upstream_host: Option<String>,

    /// Upstream IMAP port.
    #[arg(long, default_value_t = 993)]
    pub upstream_port: u16,

    /// Upstream transport security.
    #[arg(long, value_enum, default_value_t = SecurityModeArg::Tls)]
    pub security: SecurityModeArg,

    /// Upstream IMAP username.
    #[arg(long)]
    pub username: Option<String>,

    /// Opaque credential reference for the single CLI-configured account.
    #[arg(long, default_value = "default-credentials")]
    pub auth_reference: String,

    /// TLS server name override for the single CLI-configured account.
    #[arg(long)]
    pub tls_server_name: Option<String>,

    /// Allow plaintext upstream security for the single CLI-configured account.
    #[arg(long)]
    pub allow_plaintext: bool,

    /// Maximum upstream connections for the single CLI-configured account.
    #[arg(long, default_value_t = 1)]
    pub connection_limit: u16,

    /// Backoff in seconds after upstream failures for the single CLI-configured account.
    #[arg(long, default_value_t = 30)]
    pub backoff_seconds: u64,

    /// Local user allowed to access the single CLI-configured account.
    #[arg(long = "local-user")]
    pub local_user: Vec<String>,

    /// Path to the metadata database.
    #[arg(long, default_value = "data/imapcacheproxy.db")]
    pub database_path: PathBuf,

    /// Directory for stored message content.
    #[arg(long, default_value = "data/messages")]
    pub storage_path: PathBuf,

    /// Evict complete message content older than this many days.
    #[arg(long)]
    pub content_retention_days: Option<u64>,

    /// Evict oldest complete content when storage exceeds this many bytes.
    #[arg(long)]
    pub storage_limit_bytes: Option<u64>,

    /// Default logging filter when RUST_LOG is not set.
    #[arg(long, default_value = "info")]
    pub log_level: String,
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
pub struct OutputArgs {
    /// Print machine-readable JSON.
    #[arg(long)]
    pub json: bool,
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
    /// TOML file defining multiple upstream accounts.
    #[arg(long)]
    pub accounts_file: Option<PathBuf>,
}

impl PolicyFileArgs {
    pub fn source(&self) -> Result<(PathBuf, bool)> {
        match (&self.config_file, &self.accounts_file) {
            (Some(path), None) => Ok((path.clone(), true)),
            (None, Some(path)) => Ok((path.clone(), false)),
            (None, None) => Err(anyhow::anyhow!(
                "policy editing requires --config-file or --accounts-file"
            )),
            (Some(_), Some(_)) => Err(anyhow::anyhow!(
                "use either --config-file or --accounts-file, not both"
            )),
        }
    }
}

#[derive(Args, Debug, Clone)]
pub struct PolicySetArgs {
    #[command(flatten)]
    pub file: PolicyFileArgs,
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
    #[arg(long)]
    pub content_retention_days: Option<u64>,
    /// Complete-content byte limit for the mailbox; 0 disables it.
    #[arg(long)]
    pub storage_limit_bytes: Option<u64>,
    /// Confirm writing the configuration file.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Debug, Clone)]
pub struct PolicyUnsetArgs {
    #[command(flatten)]
    pub file: PolicyFileArgs,
    /// Account name containing the mailbox.
    #[arg(long)]
    pub account: String,
    /// Mailbox name whose override is removed.
    #[arg(long)]
    pub mailbox: String,
    /// Confirm writing the configuration file.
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
    Run(ServerArgs),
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
    /// List configured accounts.
    List(AccountListArgs),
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
        let accounts = if let Some(path) = &self.accounts_file {
            load_accounts_file(path)?
        } else {
            let host = self.upstream_host.clone().ok_or_else(|| {
                anyhow::anyhow!("--upstream-host is required when --accounts-file is not used")
            })?;
            let username = self.username.clone().ok_or_else(|| {
                anyhow::anyhow!("--username is required when --accounts-file is not used")
            })?;
            vec![AccountConfig {
                name: self.account_name.clone(),
                upstream: UpstreamConfig {
                    host,
                    port: self.upstream_port,
                    security: self.security.into(),
                    username,
                },
                auth_reference: self.auth_reference.clone(),
                tls_server_name: self.tls_server_name.clone(),
                allow_plaintext: self.allow_plaintext,
                connection_limit: self.connection_limit,
                backoff: Duration::from_secs(self.backoff_seconds),
                local_users: self.local_user.clone(),
                sync_policy: SyncPolicyConfig::default(),
                ..AccountConfig::default()
            }]
        };

        Ok(Config {
            local_addr: "127.0.0.1:1143".parse()?,
            allow_external_listener: false,
            local_tls_cert: None,
            local_tls_key: None,
            accounts,
            database_path: self.database_path.clone(),
            storage_path: self.storage_path.clone(),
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
            reload_source: self.accounts_file.clone(),
            reload_source_is_config: false,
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
            "--accounts-file",
            "accounts.toml",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Policy {
                command: PolicyCommand::Show(args),
            }) => {
                assert!(args.output.json);
                assert_eq!(
                    args.config.accounts_file.unwrap(),
                    PathBuf::from("accounts.toml")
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
    fn server_run_keeps_legacy_flags() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "server",
            "run",
            "--upstream-host",
            "imap.example.test",
            "--username",
            "alice",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Server {
                command: ServerCommand::Run(args),
            }) => {
                assert_eq!(
                    args.config.upstream_host.as_deref(),
                    Some("imap.example.test")
                );
                assert_eq!(args.config.username.as_deref(), Some("alice"));
            }
            _ => panic!("unexpected command"),
        }
    }
    #[test]
    fn parses_policy_set_and_unset() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "policy",
            "set",
            "--accounts-file",
            "accounts.toml",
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
}
