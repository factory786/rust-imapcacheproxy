use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};
use imapcacheproxy::config::{
    load_accounts_file, load_config_file, AccountConfig, Config, PolicyRegistry, RetentionConfig,
    SecurityMode, SyncPolicyConfig, SyncToken, UpstreamConfig,
};
use imapcacheproxy::database::{Database, DatabaseConfig};
use imapcacheproxy::error::Error;
use imapcacheproxy::internal::imap_sync::{bind as bind_sync, SyncServerConfig};
#[cfg(unix)]
use imapcacheproxy::internal::rpc::{bind as bind_rpc, RpcServerConfig};
use imapcacheproxy::mailbox::{Account, AccountId, AccountStatus, AuthReference, Mailbox};
use imapcacheproxy::server::{bind, EnvPasswordAuthenticator, ServerConfig};
use imapcacheproxy::service::{MailboxService, UpstreamContentSource};
use imapcacheproxy::smtp::{start_outbox_worker, OutboxAccount};
use imapcacheproxy::storage::{
    evict_content_with_policies, measure_storage, recover_storage, FilesystemMessageStore,
    MessageStore, RetentionPolicy,
};
use imapcacheproxy::sync::{epoch_seconds, run_scheduler, SyncReport};
use imapcacheproxy::upstream::scheduler::{SchedulerConfig, SyncScheduler};
use imapcacheproxy::upstream::{
    sync_configured_accounts_with_limiter, ConnectionLimiter, CredentialProvider,
    EnvironmentCredentialProvider, ImapUpstream, TlsConnectorFactory, UpstreamConnectionConfig,
    DEFAULT_CONNECTION_TIMEOUT,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SecurityModeArg {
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

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "Persistent, synchronization-based local IMAP mailbox cache"
)]
struct Cli {
    /// Address for the local IMAP listener.
    #[arg(long, default_value = "127.0.0.1:1143")]
    local_addr: SocketAddr,

    /// Allow binding the local listener to a non-loopback address.
    #[arg(long)]
    allow_external_listener: bool,

    /// Largest FETCH section that may be buffered in memory.
    #[arg(long, default_value_t = imapcacheproxy::config::DEFAULT_MAX_FETCH_BYTES)]
    max_fetch_bytes: u64,

    /// Maximum concurrent FETCH commands across client sessions.
    #[arg(long, default_value_t = imapcacheproxy::config::DEFAULT_MAX_CONCURRENT_FETCHES)]
    max_concurrent_fetches: usize,

    /// Interval between background synchronization polls, in seconds.
    #[arg(long, default_value_t = 300)]
    polling_interval_seconds: u64,

    /// Interval between full reconciliation passes, in seconds.
    #[arg(long, default_value_t = 86_400)]
    full_reconciliation_interval_seconds: u64,

    /// Default logging filter when RUST_LOG is not set.
    #[arg(long, default_value = "info")]
    log_level: String,

    /// TOML file defining the complete application configuration.
    #[arg(long)]
    config_file: Option<PathBuf>,

    /// TOML file defining multiple upstream accounts.
    #[arg(long)]
    accounts_file: Option<PathBuf>,

    /// Stable local name for the single CLI-configured account.
    #[arg(long, default_value = "default")]
    account_name: String,

    /// Upstream IMAP host.
    #[arg(long)]
    upstream_host: Option<String>,

    /// Upstream IMAP port.
    #[arg(long, default_value_t = 993)]
    upstream_port: u16,

    /// Upstream transport security.
    #[arg(long, value_enum, default_value_t = SecurityModeArg::Tls)]
    security: SecurityModeArg,

    /// Upstream IMAP username.
    #[arg(long)]
    username: Option<String>,

    /// Opaque credential reference for the single CLI-configured account.
    #[arg(long, default_value = "default-credentials")]
    auth_reference: String,

    /// TLS server name override for the single CLI-configured account.
    #[arg(long)]
    tls_server_name: Option<String>,

    /// Allow plaintext upstream security for the single CLI-configured account.
    #[arg(long)]
    allow_plaintext: bool,

    /// Maximum upstream connections for the single CLI-configured account.
    #[arg(long, default_value_t = 1)]
    connection_limit: u16,

    /// Backoff in seconds after upstream failures for the single CLI-configured account.
    #[arg(long, default_value_t = 30)]
    backoff_seconds: u64,

    /// Local user allowed to access the single CLI-configured account.
    #[arg(long = "local-user")]
    local_user: Vec<String>,

    /// Path to the metadata database.
    #[arg(long, default_value = "data/imapcacheproxy.db")]
    database_path: PathBuf,

    /// Directory for stored message content.
    #[arg(long, default_value = "data/messages")]
    storage_path: PathBuf,

    /// Evict complete message content older than this many days.
    #[arg(long)]
    content_retention_days: Option<u64>,

    /// Evict oldest complete content when storage exceeds this many bytes.
    #[arg(long)]
    storage_limit_bytes: Option<u64>,

    /// Dedicated internal synchronization listener. Disabled by default.
    #[arg(long)]
    sync_listen: Option<SocketAddr>,

    /// Token for the internal synchronization listener. Falls back to
    /// IMAPCACHEPROXY_SYNC_TOKEN.
    #[arg(long)]
    sync_token: Option<String>,

    /// Largest literal accepted by the internal synchronization listener.
    #[arg(long, default_value_t = imapcacheproxy::config::DEFAULT_SYNC_MAX_LITERAL_BYTES)]
    sync_max_literal_bytes: u64,

    /// Unix-domain socket for the internal RPC adapter. Disabled by default.
    #[arg(long)]
    rpc_socket: Option<PathBuf>,

    /// Token for the internal RPC adapter. Falls back to IMAPCACHEPROXY_RPC_TOKEN.
    #[arg(long)]
    rpc_token: Option<String>,

    /// Largest frame accepted by the internal RPC adapter.
    #[arg(long, default_value_t = imapcacheproxy::config::DEFAULT_RPC_MAX_FRAME_BYTES)]
    rpc_max_frame_bytes: u64,

    /// Print a health report for the database and storage, then exit.
    #[arg(long)]
    health: bool,
}

impl Cli {
    fn into_config(self) -> Result<Config> {
        let accounts = if let Some(path) = &self.accounts_file {
            load_accounts_file(path)?
        } else {
            let host = self.upstream_host.ok_or_else(|| {
                anyhow::anyhow!("--upstream-host is required when --accounts-file is not used")
            })?;
            let username = self.username.ok_or_else(|| {
                anyhow::anyhow!("--username is required when --accounts-file is not used")
            })?;
            vec![AccountConfig {
                name: self.account_name,
                upstream: UpstreamConfig {
                    host,
                    port: self.upstream_port,
                    security: self.security.into(),
                    username,
                },
                auth_reference: self.auth_reference,
                tls_server_name: self.tls_server_name,
                allow_plaintext: self.allow_plaintext,
                connection_limit: self.connection_limit,
                backoff: Duration::from_secs(self.backoff_seconds),
                local_users: self.local_user,
                sync_policy: SyncPolicyConfig::default(),
                ..AccountConfig::default()
            }]
        };

        let sync_token = self
            .sync_token
            .or_else(|| std::env::var("IMAPCACHEPROXY_SYNC_TOKEN").ok())
            .map(SyncToken::new)
            .transpose()?;
        let rpc_token = self
            .rpc_token
            .or_else(|| std::env::var("IMAPCACHEPROXY_RPC_TOKEN").ok())
            .map(SyncToken::new)
            .transpose()?;

        Ok(Config {
            local_addr: self.local_addr,
            allow_external_listener: self.allow_external_listener,
            accounts,
            database_path: self.database_path,
            storage_path: self.storage_path,
            retention: RetentionConfig {
                content_retention: self
                    .content_retention_days
                    .filter(|days| *days > 0)
                    .map(|days| Duration::from_secs(days.saturating_mul(86_400))),
                storage_limit_bytes: self.storage_limit_bytes,
            },
            max_fetch_bytes: self.max_fetch_bytes,
            max_concurrent_fetches: self.max_concurrent_fetches,
            polling_interval: Duration::from_secs(self.polling_interval_seconds),
            full_reconciliation_interval: Duration::from_secs(
                self.full_reconciliation_interval_seconds,
            ),
            log_level: self.log_level,
            sync_listen: self.sync_listen,
            sync_token,
            sync_max_literal_bytes: self.sync_max_literal_bytes,
            rpc_socket: self.rpc_socket,
            rpc_token,
            rpc_max_frame_bytes: self.rpc_max_frame_bytes,
        })
    }
}

struct LazyContentSource {
    tls: TlsConnectorFactory,
    credentials: EnvironmentCredentialProvider,
}

#[async_trait::async_trait]
impl UpstreamContentSource for LazyContentSource {
    async fn fetch_content(
        &self,
        account: &Account,
        mailbox: &Mailbox,
        uid: u32,
    ) -> imapcacheproxy::error::Result<Vec<u8>> {
        let config = UpstreamConnectionConfig {
            host: account.upstream_host.clone(),
            port: account.upstream_port,
            security: account.tls.mode,
            tls_server_name: account.tls.server_name.clone(),
            allow_plaintext: account.tls.allow_plaintext,
            connection_timeout: DEFAULT_CONNECTION_TIMEOUT,
        };
        let mut source = ImapUpstream::connect(
            &config,
            &account.username,
            &account.auth,
            &self.credentials,
            &self.tls,
        )
        .await?;
        source.select_mailbox(&mailbox.remote_name).await?;
        let content = source.fetch_content(uid).await?;
        Ok(content.content)
    }
}

struct SyncSchedulerRuntime {
    handle: tokio::task::JoinHandle<()>,
    shutdown: tokio::sync::watch::Sender<bool>,
}

impl SyncSchedulerRuntime {
    fn request_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

impl Drop for SyncSchedulerRuntime {
    fn drop(&mut self) {
        self.request_shutdown();
        self.handle.abort();
    }
}

async fn start_sync_scheduler(
    service: Arc<MailboxService>,
    polling_interval: Duration,
    full_reconciliation_interval: Duration,
) -> Result<Option<SyncSchedulerRuntime>> {
    let accounts = service
        .list_accounts()
        .await
        .context("failed to load accounts for synchronization")?;
    let credentials = EnvironmentCredentialProvider;
    let scheduler = SyncScheduler::new(SchedulerConfig {
        polling_interval,
        full_reconciliation_interval,
        ..SchedulerConfig::default()
    });
    let mut enabled = 0;
    for account in &accounts {
        if credentials.password(&account.auth).is_ok() {
            scheduler.register_account_with_backoff(
                account.id,
                epoch_seconds(),
                account.backoff.as_secs().max(1),
            );
            enabled += 1;
        } else {
            log::info!(
                "synchronization disabled for account {}: credential reference {} is not set",
                account.name,
                account.auth.as_str()
            );
        }
    }
    if enabled == 0 {
        log::info!("no upstream credentials configured; running in cache-only mode");
        return Ok(None);
    }
    let tls = match TlsConnectorFactory::from_system(None) {
        Ok(tls) => tls,
        Err(error) => {
            log::warn!("synchronization disabled: {error}");
            return Ok(None);
        }
    };
    let scheduler = Arc::new(scheduler);
    let limiter = Arc::new(ConnectionLimiter::new());
    let (shutdown, receiver) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(run_scheduler(
        scheduler,
        move |job| {
            let service = Arc::clone(&service);
            let tls = tls.clone();
            let limiter = Arc::clone(&limiter);
            async move {
                let account = service
                    .list_accounts()
                    .await?
                    .into_iter()
                    .find(|account| account.id == job.account)
                    .ok_or_else(|| anyhow::anyhow!("account {} disappeared", job.account))?;
                let outcomes = sync_configured_accounts_with_limiter(
                    service.as_ref(),
                    &EnvironmentCredentialProvider,
                    &tls,
                    std::slice::from_ref(&account),
                    limiter.as_ref(),
                )
                .await;
                let outcome = outcomes
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("synchronization produced no outcome"))?;
                let status = match &outcome.result {
                    Ok(_) => AccountStatus::Active,
                    Err(Error::Authentication(_)) => AccountStatus::AuthenticationFailed,
                    Err(Error::Network(_) | Error::Tls(_)) => AccountStatus::Unreachable,
                    Err(_) => AccountStatus::Unknown,
                };
                if let Err(error) = service.set_account_status(account.id, status).await {
                    log::warn!(
                        "failed to persist status for account {}: {error}",
                        account.name
                    );
                }
                let report = outcome.result?;
                Ok::<SyncReport, anyhow::Error>(SyncReport {
                    mailboxes_synced: report.mailboxes as u32,
                    messages_discovered: report.messages as u32,
                    messages_deleted: report.deleted as u32,
                    content_downloads_scheduled: report.scheduled_downloads as u32,
                    ..SyncReport::default()
                })
            }
        },
        receiver,
        Duration::from_secs(1),
    ));
    log::info!("synchronization scheduler started for {enabled} account(s)");
    Ok(Some(SyncSchedulerRuntime { handle, shutdown }))
}

async fn log_policies(
    database: &Database,
    accounts: &[imapcacheproxy::database::entities::account::Model],
    policies: &PolicyRegistry,
) -> Result<()> {
    for account in accounts {
        let id = AccountId::new(account.id as u64);
        let policy = policies.account_policy(id);
        log::info!(
            "account {} policy: download window {:?}, on demand {}, content retention {:?}",
            account.local_name,
            policy.download_window_days(),
            policy.download_on_demand,
            policy.content_retention_days()
        );
        let known = database
            .list_mailboxes(id)
            .await
            .context("failed to load mailboxes for policy reporting")?;
        for (name, mailbox_policy) in policies.configured_mailboxes(id) {
            if !known
                .iter()
                .any(|mailbox| mailbox.remote_name.eq_ignore_ascii_case(&name))
                && !known.is_empty()
            {
                log::warn!(
                    "mailbox policy for {} in account {} does not match a known mailbox yet",
                    name,
                    account.local_name
                );
            }
            log::info!(
                "mailbox {} in account {} policy: download window {:?}, on demand {}, content retention {:?}",
                name,
                account.local_name,
                mailbox_policy.download_window_days(),
                mailbox_policy.download_on_demand,
                mailbox_policy.content_retention_days()
            );
        }
    }
    Ok(())
}

fn policy_json(policy: imapcacheproxy::config::EffectiveMailboxPolicy) -> serde_json::Value {
    serde_json::json!({
        "download_recent_days": policy.download_window_days(),
        "download_on_demand": policy.download_on_demand,
        "content_retention_days": policy.content_retention_days(),
    })
}

async fn print_health(
    database_path: PathBuf,
    storage_path: PathBuf,
    accounts_file: Option<PathBuf>,
    global_retention_days: Option<u64>,
) -> Result<()> {
    if let Some(parent) = database_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create database directory {}", parent.display())
            })?;
        }
    }
    let database = Database::connect(
        &DatabaseConfig::sqlite(&database_path).context("invalid database configuration")?,
    )
    .await
    .context("failed to open metadata database")?;
    database
        .run_migrations()
        .await
        .context("failed to apply database migrations")?;
    database
        .health_check()
        .await
        .context("metadata database health check failed")?;
    let store =
        FilesystemMessageStore::open(&storage_path).context("failed to prepare message storage")?;
    let report = database
        .health_report()
        .await
        .context("failed to build health report")?;
    let usage = measure_storage(&store, &database, &database)
        .await
        .context("storage usage measurement failed")?;
    let stored_accounts = database
        .list_accounts()
        .await
        .context("failed to load accounts for policy reporting")?;
    let account_ids: Vec<(String, AccountId)> = stored_accounts
        .iter()
        .map(|account| (account.name.clone(), account.id))
        .collect();
    let policy_configs = match accounts_file {
        Some(path) => load_accounts_file(&path)?,
        None => Vec::new(),
    };
    let policies = PolicyRegistry::from_account_configs(
        &policy_configs,
        &account_ids,
        global_retention_days
            .filter(|days| *days > 0)
            .map(|days| Duration::from_secs(days.saturating_mul(86_400))),
    )
    .context("invalid mailbox policy configuration")?;
    let mut outbox_counts = std::collections::BTreeMap::<String, usize>::new();
    for stored in &stored_accounts {
        for entry in database.list_outbox(stored.id).await? {
            *outbox_counts.entry(entry.status).or_default() += 1;
        }
    }
    let accounts = report
        .accounts
        .iter()
        .map(|account| {
            let stored = stored_accounts
                .iter()
                .find(|stored| stored.name == account.name);
            let policy = stored.map(|stored| policies.account_policy(stored.id));
            let mailbox_policies = stored
                .map(|stored| {
                    policies
                        .configured_mailboxes(stored.id)
                        .into_iter()
                        .map(|(name, policy)| {
                            serde_json::json!({
                                "name": name,
                                "policy": policy_json(policy),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            serde_json::json!({
                "name": account.name,
                "status": format!("{:?}", account.status),
                "last_successful_sync": account.last_successful_sync,
                "last_attempted_sync": account.last_attempted_sync,
                "last_error": account.last_error,
                "mailboxes": account.mailboxes,
                "known_messages": account.known_messages,
                "cached_messages": account.cached_messages,
                "pending_downloads": account.pending_downloads,
                "pending_operations": account.pending_operations,
                "policy": policy.map(policy_json),
                "mailbox_policies": mailbox_policies,
            })
        })
        .collect::<Vec<_>>();
    let output = serde_json::json!({
        "accounts": accounts,
        "totals": {
            "accounts": report.totals.accounts,
            "mailboxes": report.totals.mailboxes,
            "known_messages": report.totals.known_messages,
            "cached_messages": report.totals.cached_messages,
            "pending_downloads": report.totals.pending_downloads,
            "pending_operations": report.totals.pending_operations,
        },
        "storage": {
            "total_bytes": usage.total_bytes,
            "complete_messages": usage.complete_messages,
            "partial_messages": usage.partial_messages,
            "unavailable_messages": usage.unavailable_messages,
            "missing_files": usage.missing_files,
            "orphaned_files": usage.orphaned_files,
        },
        "outbox": outbox_counts,
    });
    println!("{output}");
    database.close().await.context("failed to close database")?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if cli.health {
        env_logger::Builder::from_env(
            env_logger::Env::default().default_filter_or(cli.log_level.clone()),
        )
        .init();
        return print_health(
            cli.database_path.clone(),
            cli.storage_path.clone(),
            cli.accounts_file.clone(),
            cli.content_retention_days,
        )
        .await;
    }
    let config = match cli.config_file.clone() {
        Some(path) => load_config_file(&path).context("invalid configuration")?,
        None => cli.into_config().context("invalid configuration")?,
    };
    config.validate().context("invalid configuration")?;
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or(config.log_level.clone()),
    )
    .init();

    if let Some(parent) = config.database_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create database directory {}", parent.display())
            })?;
        }
    }

    let database_config =
        DatabaseConfig::sqlite(&config.database_path).context("invalid database configuration")?;
    let database = Database::connect(&database_config)
        .await
        .context("failed to open metadata database")?;
    database
        .run_migrations()
        .await
        .context("failed to apply database migrations")?;
    database
        .health_check()
        .await
        .context("metadata database health check failed")?;
    imapcacheproxy::database::restrict_sqlite_file_permissions(&config.database_path)
        .context("failed to restrict metadata database permissions")?;
    let accounts = database
        .sync_accounts(&config.accounts)
        .await
        .context("failed to persist upstream accounts")?;
    let account_ids: Vec<(String, AccountId)> = accounts
        .iter()
        .map(|account| {
            (
                account.local_name.clone(),
                AccountId::new(account.id as u64),
            )
        })
        .collect();
    let policies = Arc::new(
        PolicyRegistry::from_account_configs(
            &config.accounts,
            &account_ids,
            config.retention.content_retention,
        )
        .context("invalid mailbox policy configuration")?,
    );
    log_policies(&database, &accounts, &policies).await?;

    let store = FilesystemMessageStore::open(&config.storage_path)
        .context("failed to prepare message storage")?;
    let recovery = recover_storage(&store, &database)
        .await
        .context("storage recovery failed")?;
    database
        .ensure_search_index(&store)
        .await
        .context("search index recovery failed")?;
    let policy = RetentionPolicy {
        content_retention: config.retention.content_retention,
        storage_limit_bytes: config.retention.storage_limit_bytes,
    };
    let eviction = evict_content_with_policies(&store, &database, &policy, &policies)
        .await
        .context("storage eviction failed")?;
    let usage = measure_storage(&store, &database, &database)
        .await
        .context("storage usage measurement failed")?;

    log::info!("local listener: {}", config.local_addr);
    for account in &accounts {
        log::info!(
            "account {}: {}:{} (security: {}, status: {})",
            account.local_name,
            account.upstream_host,
            account.upstream_port,
            account.tls_mode,
            account.status
        );
    }
    log::info!(
        "database: {} (driver: {:?})",
        config.database_path.display(),
        database_config.driver
    );
    log::info!("message storage: {}", config.storage_path.display());
    log::info!(
        "storage recovery: {} temporary files removed, {} missing files, {} references cleared, {} inconsistent records repaired, {} orphaned files",
        recovery.temporary_files_removed,
        recovery.missing_files,
        recovery.cleared_references,
        recovery.inconsistent_records,
        recovery.orphaned_files
    );
    log::info!(
        "storage eviction: {} messages, {} bytes freed",
        eviction.evicted_messages,
        eviction.bytes_freed
    );
    log::info!(
        "storage usage: {} bytes ({} complete, {} partial, {} unavailable, {} missing files, {} orphaned files, growth: {:?})",
        usage.total_bytes,
        usage.complete_messages,
        usage.partial_messages,
        usage.unavailable_messages,
        usage.missing_files,
        usage.orphaned_files,
        usage.growth_bytes
    );

    let database = Arc::new(database);
    let store: Arc<dyn MessageStore> = Arc::new(store);
    let mut service = MailboxService::new(Arc::clone(&database), Arc::clone(&store))
        .with_policies(Arc::clone(&policies));
    match TlsConnectorFactory::from_system(None) {
        Ok(tls) => {
            service = service.with_content_source(Arc::new(LazyContentSource {
                tls,
                credentials: EnvironmentCredentialProvider,
            }));
        }
        Err(error) => log::warn!("lazy content retrieval disabled: {error}"),
    }
    let service = Arc::new(service);
    match service.recover_interrupted_outbox().await {
        Ok(0) => {}
        Ok(count) => log::info!("outbox recovery: requeued {count} interrupted message(s)"),
        Err(error) => log::warn!("outbox recovery failed: {error}"),
    }
    let outbox_worker = match TlsConnectorFactory::from_system(None) {
        Ok(tls) => {
            let mut outbox_accounts = Vec::new();
            for configured in &config.accounts {
                let Some(smtp) = configured.smtp.clone() else {
                    continue;
                };
                let Some((_, account_id)) = account_ids
                    .iter()
                    .find(|(name, _)| name == &configured.name)
                else {
                    continue;
                };
                service
                    .create_mailbox(&[*account_id], &format!("{}/Outbox", configured.name))
                    .await
                    .context("failed to create Outbox mailbox")?;
                let auth_reference = if smtp.auth_reference.trim().is_empty() {
                    AuthReference::new(configured.auth_reference.clone())?
                } else {
                    AuthReference::new(smtp.auth_reference.clone())?
                };
                outbox_accounts.push(OutboxAccount {
                    account: *account_id,
                    smtp,
                    auth_reference,
                });
            }
            if outbox_accounts.is_empty() {
                None
            } else {
                log::info!(
                    "outbox worker: {} account(s), polling every 30s",
                    outbox_accounts.len()
                );
                Some(start_outbox_worker(
                    Arc::clone(&service),
                    outbox_accounts,
                    Arc::new(EnvironmentCredentialProvider),
                    tls,
                    Duration::from_secs(30),
                ))
            }
        }
        Err(error) => {
            log::warn!("outbox worker disabled: {error}");
            None
        }
    };
    let internal_sync_server = if let Some(listen) = config.sync_listen {
        let token = config
            .sync_token
            .clone()
            .ok_or_else(|| anyhow::anyhow!("sync listener requires a sync token"))?;
        Some(
            bind_sync(
                SyncServerConfig {
                    listen,
                    token,
                    max_literal_bytes: config.sync_max_literal_bytes,
                },
                Arc::clone(&service),
            )
            .await
            .context("failed to start internal synchronization listener")?,
        )
    } else {
        None
    };
    if let Some(server) = &internal_sync_server {
        println!(
            "imapcacheproxy: internal synchronization listener ready at {}",
            server.local_addr
        );
        log::info!("internal synchronization listener: {}", server.local_addr);
    }
    #[cfg(unix)]
    let internal_rpc_server = if let Some(socket_path) = config.rpc_socket.clone() {
        let token = config
            .rpc_token
            .clone()
            .ok_or_else(|| anyhow::anyhow!("rpc socket requires an rpc token"))?;
        Some(
            bind_rpc(
                RpcServerConfig {
                    socket_path,
                    token,
                    max_frame_bytes: config.rpc_max_frame_bytes,
                },
                Arc::clone(&service),
            )
            .await
            .context("failed to start internal RPC listener")?,
        )
    } else {
        None
    };
    #[cfg(unix)]
    if let Some(server) = &internal_rpc_server {
        println!(
            "imapcacheproxy: internal RPC listener ready at {}",
            server.socket_path.display()
        );
        log::info!("internal RPC listener: {}", server.socket_path.display());
    }
    #[cfg(not(unix))]
    if config.rpc_socket.is_some() {
        anyhow::bail!("internal RPC adapter is only supported on Unix");
    }
    let backend = Arc::clone(&service);
    let sync_scheduler = start_sync_scheduler(
        Arc::clone(&service),
        config.polling_interval,
        config.full_reconciliation_interval,
    )
    .await?;
    let local_user = std::env::var("IMAPCACHEPROXY_LOCAL_USER")
        .ok()
        .filter(|user| !user.trim().is_empty())
        .or_else(|| {
            config
                .accounts
                .iter()
                .flat_map(|account| account.local_users.iter())
                .next()
                .cloned()
        })
        .unwrap_or_else(|| "local".to_string());
    let allowed_ids = config
        .accounts_for_local_user(&local_user)
        .into_iter()
        .filter_map(|configured| {
            accounts
                .iter()
                .find(|stored| stored.local_name == configured.name)
                .map(|stored| AccountId::new(stored.id as u64))
        })
        .collect::<Vec<_>>();
    if allowed_ids.is_empty() {
        anyhow::bail!("local user {local_user} is not allowed to access any configured account");
    }
    let auth = Arc::new(
        EnvPasswordAuthenticator::from_env(local_user.clone(), allowed_ids)
            .context("local IMAP authentication configuration")?,
    );
    let server = bind(
        ServerConfig {
            local_addr: config.local_addr,
            allow_external_listener: config.allow_external_listener,
            max_fetch_bytes: config.max_fetch_bytes,
            max_concurrent_fetches: config.max_concurrent_fetches,
        },
        backend,
        auth,
    )
    .await
    .context("failed to start local IMAP listener")?;

    println!(
        "imapcacheproxy: local IMAP listener ready at {} (user: {})",
        server.local_addr, local_user
    );
    log::info!("local IMAP listener: {}", server.local_addr);
    let internal_wait = async {
        match internal_sync_server {
            Some(server) => server.wait().await.map_err(anyhow::Error::from),
            None => std::future::pending::<Result<()>>().await,
        }
    };
    #[cfg(unix)]
    let internal_rpc_wait = async {
        match internal_rpc_server {
            Some(server) => server.wait().await.map_err(anyhow::Error::from),
            None => std::future::pending::<Result<()>>().await,
        }
    };
    #[cfg(unix)]
    tokio::select! {
        result = server.wait_for_shutdown() => result?,
        result = internal_wait => result?,
        result = internal_rpc_wait => result?,
    }
    #[cfg(not(unix))]
    tokio::select! {
        result = server.wait_for_shutdown() => result?,
        result = internal_wait => result?,
    }
    if let Some(runtime) = sync_scheduler {
        runtime.request_shutdown();
    }
    if let Some(runtime) = outbox_worker {
        runtime.request_shutdown();
    }
    database.close().await.context("failed to close database")?;
    log::info!("shutdown complete");
    Ok(())
}
