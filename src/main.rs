use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use imapcacheproxy::cli::{
    AccountCommand, CacheCommand, Command, ConfigCommand, HealthArgs, InternalCommand,
    OutboxCommand, PolicyCommand, ServerCommand, SyncCommand,
};
use imapcacheproxy::config::{
    load_accounts_file, load_config_file, set_mailbox_policy, unset_mailbox_policy,
    validate_policy_file, Config, MailboxPolicyEdit, PolicyRegistry,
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

fn spawn_policy_reload(
    source: Option<PathBuf>,
    is_config: bool,
    interval: Duration,
    database: Arc<Database>,
    service: Arc<MailboxService>,
    global_retention: Option<Duration>,
) -> Option<tokio::task::JoinHandle<()>> {
    let source = source?;
    Some(tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval.max(Duration::from_secs(1)));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_modified = file_modified(&source);
        loop {
            ticker.tick().await;
            let modified = file_modified(&source);
            if modified == last_modified {
                continue;
            }
            last_modified = modified;
            match reload_policies(&source, is_config, &database, &service, global_retention).await {
                Ok(()) => log::info!("reloaded mailbox policy from {}", source.display()),
                Err(error) => log::warn!(
                    "policy reload from {} failed; keeping previous policy: {error}",
                    source.display()
                ),
            }
        }
    }))
}

fn file_modified(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
}

async fn reload_policies(
    source: &std::path::Path,
    is_config: bool,
    database: &Database,
    service: &MailboxService,
    global_retention: Option<Duration>,
) -> Result<()> {
    let accounts = if is_config {
        let config = load_config_file(source)?;
        config.validate()?;
        config.accounts
    } else {
        load_accounts_file(source)?
    };
    let stored = database.list_accounts().await?;
    let account_ids: Vec<(String, AccountId)> = stored
        .iter()
        .map(|account| (account.name.clone(), account.id))
        .collect();
    let registry = PolicyRegistry::from_account_configs(&accounts, &account_ids, global_retention)?;
    service.replace_policies(registry);
    Ok(())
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
        "storage_limit_bytes": policy.storage_limit_bytes,
        "local_move_policy": policy.local_move_policy.as_str(),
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
                            let usage = account
                                .mailbox_usage
                                .iter()
                                .find(|(mailbox, _)| mailbox.eq_ignore_ascii_case(&name))
                                .map(|(_, usage)| *usage);
                            serde_json::json!({
                                "name": name,
                                "usage_bytes": usage,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunMode {
    Full,
    InternalSync,
    InternalRpc,
}

fn init_logging(level: &str) {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(level)).init();
}

fn config_json(config: &Config) -> serde_json::Value {
    let accounts = config
        .accounts
        .iter()
        .map(|account| {
            let smtp = account.smtp.as_ref().map(|smtp| {
                serde_json::json!({
                    "host": smtp.host,
                    "port": smtp.port,
                    "security": smtp.security.as_str(),
                    "username": smtp.username,
                    "from": smtp.from,
                    "max_attempts": smtp.max_attempts,
                    "retry_backoff_seconds": smtp.retry_backoff.as_secs(),
                })
            });
            serde_json::json!({
                "name": account.name,
                "host": account.upstream.host,
                "port": account.upstream.port,
                "security": account.upstream.security.as_str(),
                "username": account.upstream.username,
                "auth_reference": account.auth_reference,
                "tls_server_name": account.tls_server_name,
                "allow_plaintext": account.allow_plaintext,
                "connection_limit": account.connection_limit,
                "backoff_seconds": account.backoff.as_secs(),
                "local_move_policy": account.local_move_policy.as_str(),
                "local_users": account.local_users,
                "smtp": smtp,
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "local_addr": config.local_addr.to_string(),
        "allow_external_listener": config.allow_external_listener,
        "database_path": config.database_path.display().to_string(),
        "storage_path": config.storage_path.display().to_string(),
        "accounts": accounts,
        "retention": {
            "content_retention_days": config.retention.content_retention.map(|value| value.as_secs() / 86_400),
            "storage_limit_bytes": config.retention.storage_limit_bytes,
        },
        "max_fetch_bytes": config.max_fetch_bytes,
        "max_concurrent_fetches": config.max_concurrent_fetches,
        "polling_interval_seconds": config.polling_interval.as_secs(),
        "full_reconciliation_interval_seconds": config.full_reconciliation_interval.as_secs(),
        "sync_listen": config.sync_listen.map(|value| value.to_string()),
        "rpc_socket": config.rpc_socket.as_ref().map(|value| value.display().to_string()),
    })
}

fn check_config(args: &HealthArgs) -> Result<()> {
    args.config.load()?;
    println!("configuration valid");
    Ok(())
}

fn show_config(args: &HealthArgs) -> Result<()> {
    let config = args.config.load()?;
    println!("{}", config_json(&config));
    Ok(())
}

async fn open_readonly_database(path: &PathBuf) -> Result<Database> {
    let database =
        Database::connect(&DatabaseConfig::sqlite(path).context("invalid database configuration")?)
            .await
            .context("failed to open metadata database")?;
    database
        .health_check()
        .await
        .context("metadata database health check failed")?;
    Ok(database)
}

async fn account_list(args: &imapcacheproxy::cli::AccountListArgs) -> Result<()> {
    let database = open_readonly_database(&args.config.database_path).await?;
    let accounts = database.list_accounts().await?;
    if args.output.json {
        let values = accounts
            .iter()
            .map(|account| {
                serde_json::json!({
                    "name": account.name,
                    "status": format!("{:?}", account.status),
                    "host": account.upstream_host,
                    "port": account.upstream_port,
                    "security": format!("{:?}", account.tls.mode),
                })
            })
            .collect::<Vec<_>>();
        println!("{}", serde_json::Value::Array(values));
    } else {
        for account in &accounts {
            println!(
                "{}\t{:?}\t{}:{}",
                account.name, account.status, account.upstream_host, account.upstream_port
            );
        }
    }
    database.close().await?;
    Ok(())
}

fn policy_set(args: &imapcacheproxy::cli::PolicySetArgs) -> Result<()> {
    let (path, is_config) = args.file.source()?;
    if !args.yes {
        anyhow::bail!("policy set writes the configuration file; pass --yes to confirm");
    }
    set_mailbox_policy(
        &path,
        is_config,
        &args.account,
        &args.mailbox,
        MailboxPolicyEdit {
            download_recent_days: args.download_recent_days,
            download_on_demand: args.download_on_demand,
            content_retention_days: args.content_retention_days,
            storage_limit_bytes: args.storage_limit_bytes,
        },
    )?;
    println!(
        "policy for {} in account {} written to {}",
        args.mailbox,
        args.account,
        path.display()
    );
    Ok(())
}

fn policy_unset(args: &imapcacheproxy::cli::PolicyUnsetArgs) -> Result<()> {
    let (path, is_config) = args.file.source()?;
    if !args.yes {
        anyhow::bail!("policy unset writes the configuration file; pass --yes to confirm");
    }
    unset_mailbox_policy(&path, is_config, &args.account, &args.mailbox)?;
    println!(
        "policy for {} in account {} removed from {}",
        args.mailbox,
        args.account,
        path.display()
    );
    Ok(())
}

fn policy_validate(args: &imapcacheproxy::cli::PolicyValidateArgs) -> Result<()> {
    let (path, is_config) = args.file.source()?;
    validate_policy_file(&path, is_config)?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"valid": true, "file": path.display().to_string()})
        );
    } else {
        println!("{} is valid", path.display());
    }
    Ok(())
}

async fn policy_show(args: &imapcacheproxy::cli::PolicyShowArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let accounts = database.list_accounts().await?;
    let account_ids: Vec<(String, AccountId)> = accounts
        .iter()
        .map(|account| (account.name.clone(), account.id))
        .collect();
    let policies = PolicyRegistry::from_account_configs(
        &config.accounts,
        &account_ids,
        config.retention.content_retention,
    )?;
    let values = accounts
        .iter()
        .map(|account| {
            let policy = policies.account_policy(account.id);
            let mailboxes = policies
                .configured_mailboxes(account.id)
                .into_iter()
                .map(|(name, policy)| {
                    serde_json::json!({
                        "name": name,
                        "policy": policy_json(policy),
                    })
                })
                .collect::<Vec<_>>();
            serde_json::json!({
                "account": account.name,
                "policy": policy_json(policy),
                "mailboxes": mailboxes,
            })
        })
        .collect::<Vec<_>>();
    let global = policy_json(policies.global_policy());
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"global": global, "accounts": values})
        );
    } else {
        println!("global {global}");
        for value in &values {
            println!("account {}", value["account"].as_str().unwrap_or_default());
            println!("  policy {}", value["policy"]);
            if let Some(mailboxes) = value["mailboxes"].as_array() {
                for mailbox in mailboxes {
                    println!(
                        "  mailbox {} {}",
                        mailbox["name"].as_str().unwrap_or_default(),
                        mailbox["policy"]
                    );
                }
            }
        }
    }
    database.close().await?;
    Ok(())
}

async fn sync_status(args: &imapcacheproxy::cli::SyncStatusArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let report = database.health_report().await?;
    if args.output.json {
        let accounts = report
            .accounts
            .iter()
            .map(|account| {
                serde_json::json!({
                    "name": account.name,
                    "status": format!("{:?}", account.status),
                    "last_successful_sync": account.last_successful_sync,
                    "last_attempted_sync": account.last_attempted_sync,
                    "last_error": account.last_error,
                    "pending_downloads": account.pending_downloads,
                    "pending_operations": account.pending_operations,
                })
            })
            .collect::<Vec<_>>();
        println!("{}", serde_json::Value::Array(accounts));
    } else {
        for account in &report.accounts {
            println!(
                "{}\t{:?}\tlast_success={:?}\tpending_downloads={}\tpending_operations={}",
                account.name,
                account.status,
                account.last_successful_sync,
                account.pending_downloads,
                account.pending_operations
            );
        }
    }
    database.close().await?;
    Ok(())
}

async fn outbox_list(args: &imapcacheproxy::cli::OutboxListArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let accounts = database.list_accounts().await?;
    let mut values = Vec::new();
    for account in &accounts {
        if args
            .account
            .as_ref()
            .is_some_and(|name| name != &account.name)
        {
            continue;
        }
        for entry in database.list_outbox(account.id).await? {
            values.push(serde_json::json!({
                "account": account.name,
                "id": entry.id,
                "message_id": entry.message.get(),
                "envelope_from": entry.envelope_from,
                "recipients": entry.recipients.join(","),
                "status": entry.status,
                "attempts": entry.attempts,
                "next_attempt_at": entry.next_attempt_at,
                "last_error": entry.last_error,
            }));
        }
    }
    if args.output.json {
        println!("{}", serde_json::Value::Array(values));
    } else {
        for value in &values {
            println!(
                "{}\t{}\t{}\t{}",
                value["account"].as_str().unwrap_or_default(),
                value["id"],
                value["status"].as_str().unwrap_or_default(),
                value["recipients"].as_str().unwrap_or_default()
            );
        }
    }
    database.close().await?;
    Ok(())
}

async fn outbox_show(args: &imapcacheproxy::cli::OutboxShowArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let accounts = database.list_accounts().await?;
    for account in &accounts {
        for entry in database.list_outbox(account.id).await? {
            if entry.id != args.id {
                continue;
            }
            let value = serde_json::json!({
                "account": account.name,
                "id": entry.id,
                "message_id": entry.message.get(),
                "envelope_from": entry.envelope_from,
                "recipients": entry.recipients.join(","),
                "status": entry.status,
                "attempts": entry.attempts,
                "next_attempt_at": entry.next_attempt_at,
                "last_error": entry.last_error,
            });
            println!("{value}");
            database.close().await?;
            return Ok(());
        }
    }
    database.close().await?;
    anyhow::bail!("outbox message {} not found", args.id)
}

async fn cache_stats(args: &imapcacheproxy::cli::CacheStatsArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let store = FilesystemMessageStore::open(&config.storage_path)
        .context("failed to prepare message storage")?;
    let usage = measure_storage(&store, &database, &database).await?;
    let value = serde_json::json!({
        "total_bytes": usage.total_bytes,
        "complete_messages": usage.complete_messages,
        "partial_messages": usage.partial_messages,
        "unavailable_messages": usage.unavailable_messages,
        "missing_files": usage.missing_files,
        "orphaned_files": usage.orphaned_files,
        "growth_bytes": usage.growth_bytes,
    });
    if args.output.json {
        println!("{value}");
    } else {
        println!("total_bytes={}", usage.total_bytes);
        println!("complete_messages={}", usage.complete_messages);
        println!("partial_messages={}", usage.partial_messages);
        println!("unavailable_messages={}", usage.unavailable_messages);
        println!("missing_files={}", usage.missing_files);
        println!("orphaned_files={}", usage.orphaned_files);
    }
    database.close().await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = imapcacheproxy::cli::Cli::parse();
    match cli.command {
        None => {
            if cli.health {
                init_logging(&cli.legacy.config.log_level);
                return print_health(
                    cli.legacy.config.database_path.clone(),
                    cli.legacy.config.storage_path.clone(),
                    cli.legacy.config.accounts_file.clone(),
                    cli.legacy.config.content_retention_days,
                )
                .await;
            }
            let config = cli.legacy.load()?;
            run_server(config, RunMode::Full).await
        }
        Some(Command::Server { command }) => match command {
            ServerCommand::Run(args) => run_server(args.load()?, RunMode::Full).await,
            ServerCommand::Health(args) => {
                init_logging(&args.config.log_level);
                print_health(
                    args.config.database_path.clone(),
                    args.config.storage_path.clone(),
                    args.config.accounts_file.clone(),
                    args.config.content_retention_days,
                )
                .await
            }
            ServerCommand::CheckConfig(args) => check_config(&args),
        },
        Some(Command::Config { command }) => match command {
            ConfigCommand::Show(args) => show_config(&args),
            ConfigCommand::Validate(args) => check_config(&args),
        },
        Some(Command::Account { command }) => match command {
            AccountCommand::List(args) => account_list(&args).await,
        },
        Some(Command::Policy { command }) => match command {
            PolicyCommand::Show(args) => policy_show(&args).await,
            PolicyCommand::Set(args) => policy_set(&args),
            PolicyCommand::Unset(args) => policy_unset(&args),
            PolicyCommand::Validate(args) => policy_validate(&args),
        },
        Some(Command::Sync { command }) => match command {
            SyncCommand::Status(args) => sync_status(&args).await,
        },
        Some(Command::Outbox { command }) => match command {
            OutboxCommand::List(args) => outbox_list(&args).await,
            OutboxCommand::Show(args) => outbox_show(&args).await,
        },
        Some(Command::Cache { command }) => match command {
            CacheCommand::Stats(args) => cache_stats(&args).await,
        },
        Some(Command::Internal { command }) => match command {
            InternalCommand::Sync(args) => run_server(args.load()?, RunMode::InternalSync).await,
            InternalCommand::Rpc(args) => run_server(args.load()?, RunMode::InternalRpc).await,
        },
    }
}

async fn run_server(config: Config, mode: RunMode) -> Result<()> {
    init_logging(&config.log_level);
    if mode == RunMode::InternalSync && config.sync_listen.is_none() {
        anyhow::bail!("internal sync requires --sync-listen");
    }
    if mode == RunMode::InternalRpc && config.rpc_socket.is_none() {
        anyhow::bail!("internal rpc requires --rpc-socket");
    }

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
    let policies = Arc::new(RwLock::new(
        PolicyRegistry::from_account_configs(
            &config.accounts,
            &account_ids,
            config.retention.content_retention,
        )
        .context("invalid mailbox policy configuration")?,
    ));
    let policy_snapshot = policies
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    log_policies(&database, &accounts, &policy_snapshot).await?;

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
    let eviction = evict_content_with_policies(&store, &database, &policy, &policy_snapshot)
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
        .with_shared_policies(Arc::clone(&policies));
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
    let policy_reload = if mode == RunMode::Full {
        spawn_policy_reload(
            config.reload_source.clone(),
            config.reload_source_is_config,
            config.reload_interval,
            Arc::clone(&database),
            Arc::clone(&service),
            config.retention.content_retention,
        )
    } else {
        None
    };
    match service.recover_interrupted_outbox().await {
        Ok(0) => {}
        Ok(count) => log::info!("outbox recovery: requeued {count} interrupted message(s)"),
        Err(error) => log::warn!("outbox recovery failed: {error}"),
    }
    let outbox_worker = if mode != RunMode::Full {
        None
    } else {
        match TlsConnectorFactory::from_system(None) {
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
        }
    };
    let sync_listen = match mode {
        RunMode::Full => config.sync_listen,
        RunMode::InternalSync => config.sync_listen,
        RunMode::InternalRpc => None,
    };
    let internal_sync_server = if let Some(listen) = sync_listen {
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
    let rpc_socket = match mode {
        RunMode::Full => config.rpc_socket.clone(),
        RunMode::InternalSync => None,
        RunMode::InternalRpc => config.rpc_socket.clone(),
    };
    #[cfg(unix)]
    let internal_rpc_server = if let Some(socket_path) = rpc_socket {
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
    if mode != RunMode::Full {
        match mode {
            RunMode::InternalSync => {
                let server = internal_sync_server
                    .ok_or_else(|| anyhow::anyhow!("internal sync listener did not start"))?;
                server.wait().await?;
            }
            RunMode::InternalRpc => {
                #[cfg(unix)]
                {
                    let server = internal_rpc_server
                        .ok_or_else(|| anyhow::anyhow!("internal RPC listener did not start"))?;
                    server.wait().await?;
                }
                #[cfg(not(unix))]
                anyhow::bail!("internal RPC adapter is only supported on Unix");
            }
            RunMode::Full => {}
        }
        database.close().await.context("failed to close database")?;
        return Ok(());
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
            tls_cert: config.local_tls_cert.clone(),
            tls_key: config.local_tls_key.clone(),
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
    if let Some(task) = policy_reload {
        task.abort();
    }
    database.close().await.context("failed to close database")?;
    log::info!("shutdown complete");
    Ok(())
}
