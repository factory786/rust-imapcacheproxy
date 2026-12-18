use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use imapcacheproxy::cli::{
    AccountCommand, AuthCommand, AuthFilterArg, AuthMethodArg, AuthUserCommand, CacheCommand,
    Command, ConfigCommand, HealthArgs, InternalCommand, OutboxCommand, PolicyCommand,
    ServerCommand, SyncCommand,
};
use imapcacheproxy::config::{
    load_accounts_file, validate_policy_file, AccountConfig, AccountLifecycle, Config,
    MailboxPolicyConfig, PolicyRegistry, SecurityMode, UpstreamConfig,
};
use imapcacheproxy::control::{self, AccountSpec, ControlRequest, ControlResponse, ControlRuntime};
use imapcacheproxy::database::{Database, DatabaseConfig};
use imapcacheproxy::error::Error;
use imapcacheproxy::gui::{self, GuiPage};
use imapcacheproxy::internal::imap_sync::{bind as bind_sync, SyncServerConfig};
#[cfg(unix)]
use imapcacheproxy::internal::rpc::{bind as bind_rpc, RpcServerConfig};
use imapcacheproxy::mailbox::{Account, AccountId, AccountStatus, AuthReference, Mailbox};
use imapcacheproxy::secrets::SecretInput;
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
    sync_configured_accounts_with_limiter, ConnectionLimiter, CredentialProvider, ImapUpstream,
    TlsConnectorFactory, UpstreamConnectionConfig, VaultCredentialProvider,
    DEFAULT_CONNECTION_TIMEOUT,
};
use imapcacheproxy::vault::{AuthMethod, AuthState, SecretType, Vault};

struct LazyContentSource {
    tls: TlsConnectorFactory,
    credentials: Arc<dyn CredentialProvider>,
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
            self.credentials.as_ref(),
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
    scheduler: Arc<SyncScheduler>,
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
    credentials: Arc<dyn CredentialProvider>,
    polling_interval: Duration,
    full_reconciliation_interval: Duration,
) -> Result<Option<SyncSchedulerRuntime>> {
    let accounts = service
        .list_accounts()
        .await
        .context("failed to load accounts for synchronization")?;
    let scheduler = SyncScheduler::new(SchedulerConfig {
        polling_interval,
        full_reconciliation_interval,
        ..SchedulerConfig::default()
    });
    let mut enabled = 0;
    for account in &accounts {
        if credentials.is_available(&account.auth).await {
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
    }
    let tls = match TlsConnectorFactory::from_system(None) {
        Ok(tls) => tls,
        Err(error) => {
            log::warn!("synchronization disabled: {error}");
            return Ok(None);
        }
    };
    let scheduler = Arc::new(scheduler);
    let runtime_scheduler = Arc::clone(&scheduler);
    let limiter = Arc::new(ConnectionLimiter::new());
    let (shutdown, receiver) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(run_scheduler(
        scheduler,
        move |job| {
            let service = Arc::clone(&service);
            let credentials = Arc::clone(&credentials);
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
                    credentials.as_ref(),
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
    Ok(Some(SyncSchedulerRuntime {
        handle,
        shutdown,
        scheduler: runtime_scheduler,
    }))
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
    let _ = (source, is_config);
    let accounts = database.account_configs().await?;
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
    let account_models = database
        .list_account_models()
        .await
        .context("failed to load account lifecycle metadata")?;
    let account_ids: Vec<(String, AccountId)> = stored_accounts
        .iter()
        .map(|account| (account.name.clone(), account.id))
        .collect();
    let policy_configs = database
        .account_configs()
        .await
        .context("failed to load account policies")?;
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
            let model = account_models
                .iter()
                .find(|model| model.local_name == account.name);
            let usage_bytes = account
                .mailbox_usage
                .iter()
                .map(|(_, usage)| usage)
                .sum::<u64>();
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
                "lifecycle": model.map(|model| model.lifecycle.as_str()),
                "cached_only_serving": model.map(|model| model.cached_only_serving),
                "usage_bytes": usage_bytes,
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

async fn open_writable_database(path: &PathBuf) -> Result<Database> {
    let database =
        Database::connect(&DatabaseConfig::sqlite(path).context("invalid database configuration")?)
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
    Ok(database)
}

async fn control_request(
    config: &Config,
    request: &ControlRequest,
) -> Result<Option<ControlResponse>> {
    let path = control::default_socket_path(config);
    control::try_request(&path, request)
        .await
        .map_err(Into::into)
}

fn ensure_control_ok(response: &ControlResponse) -> Result<()> {
    if response.ok {
        Ok(())
    } else {
        anyhow::bail!(
            "control request failed: {}",
            response.error.as_deref().unwrap_or("unknown error")
        )
    }
}

async fn server_status(args: &imapcacheproxy::cli::ServerStatusArgs) -> Result<()> {
    let config = args.config.load()?;
    let path = control::default_socket_path(&config);
    match control::request(&path, &ControlRequest::Status).await {
        Ok(response) => {
            if !response.ok {
                anyhow::bail!(
                    "control request failed: {}",
                    response.error.as_deref().unwrap_or("unknown error")
                );
            }
            let status = response
                .status
                .ok_or_else(|| anyhow::anyhow!("control response omitted status"))?;
            if args.output.json {
                println!("{}", serde_json::to_value(&status)?);
            } else {
                println!(
                    "running: yes\npid: {}\nlocal_user: {}\naccounts: {}",
                    status.pid,
                    status.local_user,
                    status.accounts.len()
                );
                for account in &status.accounts {
                    println!(
                        "  {}\t{}\t{}\t{}",
                        account.name, account.lifecycle, account.status, account.uuid
                    );
                }
            }
        }
        Err(_) => {
            if args.output.json {
                println!("{}", serde_json::json!({"running": false}));
            } else {
                println!("running: no");
            }
        }
    }
    Ok(())
}

async fn account_list(args: &imapcacheproxy::cli::AccountListArgs) -> Result<()> {
    let database = open_readonly_database(&args.config.database_path).await?;
    let accounts = database.list_account_models().await?;
    if args.output.json {
        let values = accounts
            .iter()
            .map(|account| {
                serde_json::json!({
                    "name": account.local_name,
                    "uuid": account.uuid,
                    "lifecycle": account.lifecycle,
                    "status": account.status,
                    "host": account.upstream_host,
                    "port": account.upstream_port,
                    "security": account.tls_mode,
                    "cached_only_serving": account.cached_only_serving,
                })
            })
            .collect::<Vec<_>>();
        println!("{}", serde_json::Value::Array(values));
    } else {
        for account in &accounts {
            println!(
                "{}\t{}\t{}\t{}:{}",
                account.local_name,
                account.lifecycle,
                account.status,
                account.upstream_host,
                account.upstream_port
            );
        }
    }
    database.close().await?;
    Ok(())
}

async fn account_add(args: &imapcacheproxy::cli::AccountAddArgs) -> Result<()> {
    let config = args.config.load()?;
    let lifecycle = match args.auth {
        imapcacheproxy::cli::AuthModeArg::Now => AccountLifecycle::Active,
        imapcacheproxy::cli::AuthModeArg::Later => AccountLifecycle::PendingAuth,
    };
    let spec = AccountSpec {
        name: args.name.clone(),
        host: args.host.clone(),
        port: args.port,
        security: SecurityMode::from(args.security).as_str().to_string(),
        username: args.username.clone(),
        auth_reference: args.auth_reference.clone(),
        tls_server_name: args.tls_server_name.clone(),
        allow_plaintext: args.allow_plaintext,
        connection_limit: args.connection_limit,
        backoff_seconds: args.backoff_seconds,
        local_users: args.local_user.clone(),
        lifecycle: lifecycle.as_str().to_string(),
        cached_only_serving: false,
    };
    if let Some(response) =
        control_request(&config, &ControlRequest::AddAccount { account: spec }).await?
    {
        ensure_control_ok(&response)?;
        if matches!(args.auth, imapcacheproxy::cli::AuthModeArg::Now) {
            start_account_auth_from_add(args).await?;
        }
        if let Some(status) = &response.status {
            if args.output.json {
                println!("{}", serde_json::to_value(status)?);
            } else {
                println!("account {} added via running server", args.name);
            }
        }
        return Ok(());
    }
    let database = open_writable_database(&config.database_path).await?;
    let account = AccountConfig {
        uuid: String::new(),
        lifecycle,
        name: args.name.clone(),
        upstream: UpstreamConfig {
            host: args.host.clone(),
            port: args.port,
            security: args.security.into(),
            username: args.username.clone(),
        },
        auth_reference: args.auth_reference.clone(),
        tls_server_name: args.tls_server_name.clone(),
        allow_plaintext: args.allow_plaintext,
        connection_limit: args.connection_limit,
        backoff: Duration::from_secs(args.backoff_seconds),
        local_users: args.local_user.clone(),
        cached_only_serving: false,
        sync_policy: Default::default(),
        local_move_policy: Default::default(),
        retention: Default::default(),
        mailbox_policies: Vec::new(),
        smtp: None,
    };
    let stored = database.sync_accounts(&[account]).await?;
    let row = stored
        .first()
        .ok_or_else(|| anyhow::anyhow!("account was not stored"))?;
    if matches!(args.auth, imapcacheproxy::cli::AuthModeArg::Now) {
        database.close().await?;
        start_account_auth_from_add(args).await?;
    } else {
        database.close().await?;
    }
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "name": row.local_name,
                "uuid": row.uuid,
                "lifecycle": row.lifecycle,
            })
        );
    } else {
        println!(
            "account {} added ({}, {})",
            row.local_name, row.uuid, row.lifecycle
        );
    }
    Ok(())
}

async fn start_account_auth_from_add(args: &imapcacheproxy::cli::AccountAddArgs) -> Result<()> {
    if args.secret_file.is_none()
        && args.secret_fd.is_none()
        && !args.secret_prompt
        && args.certificate_file.is_none()
        && args.oauth_device_endpoint.is_none()
        && !matches!(args.auth_method, AuthMethodArg::Kerberos)
    {
        log::warn!(
            "account {} remains pending authentication: no secret source was provided",
            args.name
        );
        return Ok(());
    }
    auth_start(&imapcacheproxy::cli::AuthStartArgs {
        config: args.config.clone(),
        name: args.name.clone(),
        method: args.auth_method,
        secret_file: args.secret_file.clone(),
        secret_fd: args.secret_fd,
        secret_prompt: args.secret_prompt,
        certificate_file: args.certificate_file.clone(),
        oauth_device_endpoint: args.oauth_device_endpoint.clone(),
        oauth_token_endpoint: args.oauth_token_endpoint.clone(),
        oauth_client_id: args.oauth_client_id.clone(),
        oauth_scope: args.oauth_scope.clone(),
        vault_passphrase_file: args.vault_passphrase_file.clone(),
        vault_passphrase_fd: args.vault_passphrase_fd,
        vault_passphrase_prompt: args.vault_passphrase_prompt,
        output: args.output.clone(),
    })
    .await
}

async fn account_show(args: &imapcacheproxy::cli::AccountNameArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let account = database.account_config_by_name(&args.name).await?;
    let value = serde_json::json!({
        "name": account.name,
        "uuid": account.uuid,
        "lifecycle": account.lifecycle.as_str(),
        "host": account.upstream.host,
        "port": account.upstream.port,
        "security": account.upstream.security.as_str(),
        "username": account.upstream.username,
        "auth_reference": account.auth_reference,
        "local_users": account.local_users,
        "cached_only_serving": account.cached_only_serving,
        "connection_limit": account.connection_limit,
        "backoff_seconds": account.backoff.as_secs(),
        "local_move_policy": account.local_move_policy.as_str(),
        "mailboxes": account.mailbox_policies.len(),
    });
    if args.output.json {
        println!("{value}");
    } else {
        println!("name: {}", account.name);
        println!("uuid: {}", account.uuid);
        println!("lifecycle: {}", account.lifecycle.as_str());
        println!("host: {}:{}", account.upstream.host, account.upstream.port);
        println!("username: {}", account.upstream.username);
        println!("auth_reference: {}", account.auth_reference);
        println!("local_users: {}", account.local_users.join(","));
        println!("cached_only_serving: {}", account.cached_only_serving);
    }
    database.close().await?;
    Ok(())
}

async fn account_set_lifecycle(
    args: &imapcacheproxy::cli::AccountNameArgs,
    lifecycle: AccountLifecycle,
) -> Result<()> {
    let config = args.config.load()?;
    if let Some(response) = control_request(
        &config,
        &ControlRequest::SetLifecycle {
            name: args.name.clone(),
            lifecycle: lifecycle.as_str().to_string(),
        },
    )
    .await?
    {
        ensure_control_ok(&response)?;
        if args.output.json {
            println!(
                "{}",
                serde_json::json!({"name": args.name, "lifecycle": lifecycle.as_str()})
            );
        } else {
            println!("account {} is now {}", args.name, lifecycle.as_str());
        }
        return Ok(());
    }
    let database = open_writable_database(&config.database_path).await?;
    database
        .set_account_lifecycle(&args.name, lifecycle)
        .await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"name": args.name, "lifecycle": lifecycle.as_str()})
        );
    } else {
        println!("account {} is now {}", args.name, lifecycle.as_str());
    }
    database.close().await?;
    Ok(())
}

async fn account_set_cached_only(args: &imapcacheproxy::cli::AccountCachedOnlyArgs) -> Result<()> {
    let config = args.config.load()?;
    if let Some(response) = control_request(
        &config,
        &ControlRequest::SetCachedOnlyServing {
            name: args.name.clone(),
            enabled: args.enabled,
        },
    )
    .await?
    {
        ensure_control_ok(&response)?;
    } else {
        let database = open_writable_database(&config.database_path).await?;
        database
            .set_cached_only_serving(&args.name, args.enabled)
            .await?;
        database.close().await?;
    }
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"name": args.name, "cached_only_serving": args.enabled})
        );
    } else {
        println!("account {} cached_only_serving={}", args.name, args.enabled);
    }
    Ok(())
}

async fn account_purge(args: &imapcacheproxy::cli::AccountPurgeArgs) -> Result<()> {
    if !args.yes {
        anyhow::bail!("account purge deletes cached data; pass --yes to confirm");
    }
    let config = args.config.load()?;
    if let Some(response) = control_request(
        &config,
        &ControlRequest::PurgeAccount {
            name: args.name.clone(),
        },
    )
    .await?
    {
        ensure_control_ok(&response)?;
        println!("account {} purged", args.name);
        return Ok(());
    }
    let database = open_writable_database(&config.database_path).await?;
    database.purge_account(&args.name).await?;
    let store = FilesystemMessageStore::open(&config.storage_path)
        .context("failed to prepare message storage")?;
    recover_storage(&store, &database)
        .await
        .context("failed to remove purged account content")?;
    println!("account {} purged", args.name);
    database.close().await?;
    Ok(())
}

async fn account_import(args: &imapcacheproxy::cli::AccountImportArgs) -> Result<()> {
    if !args.yes {
        anyhow::bail!("account import writes account metadata; pass --yes to confirm");
    }
    let config = args.config.load()?;
    let accounts = load_accounts_file(&args.file)?;
    let database = open_writable_database(&config.database_path).await?;
    let stored = database.import_accounts(&accounts).await?;
    println!("imported {} account(s)", stored.len());
    database.close().await?;
    if let Some(response) = control_request(&config, &ControlRequest::Reload).await? {
        ensure_control_ok(&response)?;
    }
    Ok(())
}

async fn account_export(args: &imapcacheproxy::cli::AccountExportArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let accounts = database.account_configs().await?;
    let text = accounts_to_toml(&accounts)?;
    match &args.file {
        Some(path) => std::fs::write(path, text)
            .with_context(|| format!("write account export {}", path.display()))?,
        None => print!("{text}"),
    }
    database.close().await?;
    Ok(())
}

fn accounts_to_toml(accounts: &[AccountConfig]) -> Result<String> {
    let mut root = toml::map::Map::new();
    root.insert("version".to_string(), toml::Value::Integer(1));
    let mut entries = Vec::new();
    for account in accounts {
        let mut entry = toml::map::Map::new();
        entry.insert(
            "name".to_string(),
            toml::Value::String(account.name.clone()),
        );
        if !account.uuid.is_empty() {
            entry.insert(
                "uuid".to_string(),
                toml::Value::String(account.uuid.clone()),
            );
        }
        entry.insert(
            "lifecycle".to_string(),
            toml::Value::String(account.lifecycle.as_str().to_string()),
        );
        entry.insert(
            "host".to_string(),
            toml::Value::String(account.upstream.host.clone()),
        );
        entry.insert(
            "port".to_string(),
            toml::Value::Integer(i64::from(account.upstream.port)),
        );
        entry.insert(
            "security".to_string(),
            toml::Value::String(account.upstream.security.as_str().to_string()),
        );
        entry.insert(
            "username".to_string(),
            toml::Value::String(account.upstream.username.clone()),
        );
        entry.insert(
            "auth_reference".to_string(),
            toml::Value::String(account.auth_reference.clone()),
        );
        if let Some(server_name) = &account.tls_server_name {
            entry.insert(
                "tls_server_name".to_string(),
                toml::Value::String(server_name.clone()),
            );
        }
        entry.insert(
            "allow_plaintext".to_string(),
            toml::Value::Boolean(account.allow_plaintext),
        );
        entry.insert(
            "connection_limit".to_string(),
            toml::Value::Integer(i64::from(account.connection_limit)),
        );
        entry.insert(
            "backoff_seconds".to_string(),
            toml::Value::Integer(account.backoff.as_secs() as i64),
        );
        entry.insert(
            "local_users".to_string(),
            toml::Value::Array(
                account
                    .local_users
                    .iter()
                    .map(|user| toml::Value::String(user.clone()))
                    .collect(),
            ),
        );
        entry.insert(
            "cached_only_serving".to_string(),
            toml::Value::Boolean(account.cached_only_serving),
        );
        let mut sync_policy = toml::map::Map::new();
        if let Some(days) = account.sync_policy.download_recent_days {
            sync_policy.insert(
                "download_recent_days".to_string(),
                toml::Value::Integer(days as i64),
            );
        }
        sync_policy.insert(
            "download_on_demand".to_string(),
            toml::Value::Boolean(account.sync_policy.download_on_demand),
        );
        entry.insert("sync_policy".to_string(), toml::Value::Table(sync_policy));
        entry.insert(
            "local_move_policy".to_string(),
            toml::Value::String(account.local_move_policy.as_str().to_string()),
        );
        let mut retention = toml::map::Map::new();
        if let Some(days) = account.retention.content_retention_days {
            retention.insert(
                "content_retention_days".to_string(),
                toml::Value::Integer(days as i64),
            );
        }
        entry.insert("retention".to_string(), toml::Value::Table(retention));
        let mailboxes = account
            .mailbox_policies
            .iter()
            .map(|mailbox| {
                let mut value = toml::map::Map::new();
                value.insert(
                    "name".to_string(),
                    toml::Value::String(mailbox.name.clone()),
                );
                if let Some(days) = mailbox.download_recent_days {
                    value.insert(
                        "download_recent_days".to_string(),
                        toml::Value::Integer(days as i64),
                    );
                }
                if let Some(on_demand) = mailbox.download_on_demand {
                    value.insert(
                        "download_on_demand".to_string(),
                        toml::Value::Boolean(on_demand),
                    );
                }
                if let Some(days) = mailbox.content_retention_days {
                    value.insert(
                        "content_retention_days".to_string(),
                        toml::Value::Integer(days as i64),
                    );
                }
                if let Some(limit) = mailbox.storage_limit_bytes {
                    value.insert(
                        "storage_limit_bytes".to_string(),
                        toml::Value::Integer(limit as i64),
                    );
                }
                toml::Value::Table(value)
            })
            .collect();
        entry.insert("mailboxes".to_string(), toml::Value::Array(mailboxes));
        if let Some(smtp) = &account.smtp {
            let mut value = toml::map::Map::new();
            value.insert("host".to_string(), toml::Value::String(smtp.host.clone()));
            value.insert(
                "port".to_string(),
                toml::Value::Integer(i64::from(smtp.port)),
            );
            value.insert(
                "security".to_string(),
                toml::Value::String(smtp.security.as_str().to_string()),
            );
            value.insert(
                "username".to_string(),
                toml::Value::String(smtp.username.clone()),
            );
            value.insert(
                "auth_reference".to_string(),
                toml::Value::String(smtp.auth_reference.clone()),
            );
            value.insert("from".to_string(), toml::Value::String(smtp.from.clone()));
            if let Some(server_name) = &smtp.tls_server_name {
                value.insert(
                    "tls_server_name".to_string(),
                    toml::Value::String(server_name.clone()),
                );
            }
            value.insert(
                "allow_plaintext".to_string(),
                toml::Value::Boolean(smtp.allow_plaintext),
            );
            value.insert(
                "max_attempts".to_string(),
                toml::Value::Integer(i64::from(smtp.max_attempts)),
            );
            value.insert(
                "retry_backoff_seconds".to_string(),
                toml::Value::Integer(smtp.retry_backoff.as_secs() as i64),
            );
            entry.insert("smtp".to_string(), toml::Value::Table(value));
        }
        entries.push(toml::Value::Table(entry));
    }
    root.insert("accounts".to_string(), toml::Value::Array(entries));
    toml::to_string(&toml::Value::Table(root)).context("serialize account export")
}

async fn policy_set(args: &imapcacheproxy::cli::PolicySetArgs) -> Result<()> {
    if !args.yes {
        anyhow::bail!("policy set updates the account record; pass --yes to confirm");
    }
    let config = args.config.load()?;
    let database = open_writable_database(&config.database_path).await?;
    let mut account = database.account_config_by_name(&args.account).await?;
    let mailbox_name = normalized_mailbox_name(&args.mailbox);
    if let Some(mailbox) = account
        .mailbox_policies
        .iter_mut()
        .find(|mailbox| normalized_mailbox_name(&mailbox.name) == mailbox_name)
    {
        if let Some(days) = args.download_recent_days {
            mailbox.download_recent_days = Some(days);
        }
        if let Some(on_demand) = args.download_on_demand {
            mailbox.download_on_demand = Some(on_demand);
        }
        if let Some(days) = args.content_retention_days {
            mailbox.content_retention_days = Some(days);
        }
        if let Some(limit) = args.storage_limit_bytes {
            mailbox.storage_limit_bytes = Some(limit);
        }
    } else {
        account.mailbox_policies.push(MailboxPolicyConfig {
            name: args.mailbox.clone(),
            download_recent_days: args.download_recent_days,
            download_on_demand: args.download_on_demand,
            content_retention_days: args.content_retention_days,
            storage_limit_bytes: args.storage_limit_bytes,
        });
    }
    database.sync_accounts(&[account]).await?;
    println!(
        "policy for {} in account {} updated",
        args.mailbox, args.account
    );
    database.close().await?;
    if let Some(response) = control_request(&config, &ControlRequest::Reload).await? {
        ensure_control_ok(&response)?;
    }
    Ok(())
}

async fn policy_unset(args: &imapcacheproxy::cli::PolicyUnsetArgs) -> Result<()> {
    if !args.yes {
        anyhow::bail!("policy unset updates the account record; pass --yes to confirm");
    }
    let config = args.config.load()?;
    let database = open_writable_database(&config.database_path).await?;
    let mut account = database.account_config_by_name(&args.account).await?;
    let mailbox_name = normalized_mailbox_name(&args.mailbox);
    let before = account.mailbox_policies.len();
    account
        .mailbox_policies
        .retain(|mailbox| normalized_mailbox_name(&mailbox.name) != mailbox_name);
    if account.mailbox_policies.len() == before {
        anyhow::bail!(
            "mailbox policy for {} in account {} was not found",
            args.mailbox,
            args.account
        );
    }
    database.sync_accounts(&[account]).await?;
    println!(
        "policy for {} in account {} removed",
        args.mailbox, args.account
    );
    database.close().await?;
    if let Some(response) = control_request(&config, &ControlRequest::Reload).await? {
        ensure_control_ok(&response)?;
    }
    Ok(())
}

fn normalized_mailbox_name(name: &str) -> String {
    if name.eq_ignore_ascii_case("INBOX") {
        "INBOX".to_string()
    } else {
        name.to_string()
    }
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
    let account_models = database.list_account_models().await?;
    let account_ids: Vec<(String, AccountId)> = accounts
        .iter()
        .map(|account| (account.name.clone(), account.id))
        .collect();
    let policy_configs = database.account_configs().await?;
    let policies = PolicyRegistry::from_account_configs(
        &policy_configs,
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
            let model = account_models
                .iter()
                .find(|model| model.local_name == account.name);
            serde_json::json!({
                "account": account.name,
                "lifecycle": model.map(|model| model.lifecycle.as_str()),
                "cached_only_serving": model.map(|model| model.cached_only_serving),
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
    let account_models = database.list_account_models().await?;
    if args.output.json {
        let accounts = report
            .accounts
            .iter()
            .map(|account| {
                let model = account_models
                    .iter()
                    .find(|model| model.local_name == account.name);
                serde_json::json!({
                    "name": account.name,
                    "status": format!("{:?}", account.status),
                    "lifecycle": model.map(|model| model.lifecycle.as_str()),
                    "cached_only_serving": model.map(|model| model.cached_only_serving),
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
    let accounts = database
        .health_report()
        .await?
        .accounts
        .into_iter()
        .map(|account| {
            let bytes = account
                .mailbox_usage
                .iter()
                .map(|(_, usage)| usage)
                .sum::<u64>();
            serde_json::json!({
                "name": account.name,
                "usage_bytes": bytes,
                "known_messages": account.known_messages,
                "cached_messages": account.cached_messages,
            })
        })
        .collect::<Vec<_>>();
    let value = serde_json::json!({
        "total_bytes": usage.total_bytes,
        "complete_messages": usage.complete_messages,
        "partial_messages": usage.partial_messages,
        "unavailable_messages": usage.unavailable_messages,
        "missing_files": usage.missing_files,
        "orphaned_files": usage.orphaned_files,
        "growth_bytes": usage.growth_bytes,
        "accounts": accounts,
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
                    cli.legacy.config.content_retention_days,
                )
                .await;
            }
            let config = cli.legacy.load()?;
            run_server(config, RunMode::Full).await
        }
        Some(Command::Server { command }) => match command {
            ServerCommand::Run(args) => run_server(args.load()?, RunMode::Full).await,
            ServerCommand::Status(args) => server_status(&args).await,
            ServerCommand::Health(args) => {
                init_logging(&args.config.log_level);
                print_health(
                    args.config.database_path.clone(),
                    args.config.storage_path.clone(),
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
            AccountCommand::Add(args) => account_add(&args).await,
            AccountCommand::List(args) => account_list(&args).await,
            AccountCommand::Show(args) => account_show(&args).await,
            AccountCommand::Disable(args) => {
                account_set_lifecycle(&args, AccountLifecycle::Disabled).await
            }
            AccountCommand::Enable(args) => {
                account_set_lifecycle(&args, AccountLifecycle::Active).await
            }
            AccountCommand::Remove(args) => {
                account_set_lifecycle(&args, AccountLifecycle::CachedOnly).await
            }
            AccountCommand::CachedOnly(args) => account_set_cached_only(&args).await,
            AccountCommand::Purge(args) => account_purge(&args).await,
            AccountCommand::Import(args) => account_import(&args).await,
            AccountCommand::Export(args) => account_export(&args).await,
            AccountCommand::Gui(args) => gui::run(GuiPage::Accounts, &args).await,
        },
        Some(Command::Policy { command }) => match command {
            PolicyCommand::Show(args) => policy_show(&args).await,
            PolicyCommand::Set(args) => policy_set(&args).await,
            PolicyCommand::Unset(args) => policy_unset(&args).await,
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
        Some(Command::Auth { command }) => match command {
            AuthCommand::Init(args) => auth_init(&args).await,
            AuthCommand::Status(args) => auth_status(&args).await,
            AuthCommand::Verify(args) => auth_verify(&args).await,
            AuthCommand::List(args) => auth_list(&args).await,
            AuthCommand::Start(args) => auth_start(&args).await,
            AuthCommand::Unlock(args) => auth_unlock(&args).await,
            AuthCommand::Lock(args) => auth_lock(&args).await,
            AuthCommand::Revoke(args) => auth_revoke(&args).await,
            AuthCommand::Import(args) => auth_import(&args).await,
            AuthCommand::User(args) => auth_user(&args).await,
            AuthCommand::Gui(args) => gui::run(GuiPage::Auth, &args).await,
        },
        Some(Command::Internal { command }) => match command {
            InternalCommand::Sync(args) => run_server(args.load()?, RunMode::InternalSync).await,
            InternalCommand::Rpc(args) => run_server(args.load()?, RunMode::InternalRpc).await,
        },
    }
}

fn auth_secret_input(
    file: &Option<PathBuf>,
    fd: Option<i32>,
    prompt: bool,
    kind: &str,
) -> Result<SecretInput> {
    let sources = usize::from(file.is_some()) + usize::from(fd.is_some()) + usize::from(prompt);
    if sources != 1 {
        anyhow::bail!("choose exactly one {kind} source");
    }
    Ok(if let Some(path) = file {
        SecretInput::File(path.clone())
    } else if let Some(fd) = fd {
        SecretInput::FileDescriptor(fd)
    } else {
        SecretInput::Prompt
    })
}

async fn auth_user(args: &imapcacheproxy::cli::AuthUserArgs) -> Result<()> {
    match &args.command {
        AuthUserCommand::Add(args) => auth_user_add(args).await,
        AuthUserCommand::List(args) => auth_user_list(args).await,
        AuthUserCommand::Remove(args) => auth_user_remove(args).await,
        AuthUserCommand::Passwd(args) => auth_user_passwd(args).await,
        AuthUserCommand::Grant(args) => auth_user_grant(args).await,
        AuthUserCommand::Revoke(args) => auth_user_revoke(args).await,
    }
}

async fn auth_user_add(args: &imapcacheproxy::cli::AuthUserAddArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let vault = unlock_vault_cli(
        &database,
        config.vault_username.as_deref(),
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
    )
    .await?;
    let input = auth_secret_input(
        &args.new_passphrase_file,
        args.new_passphrase_fd,
        args.new_passphrase_prompt,
        "new vault passphrase",
    )?;
    let passphrase = input.read_labeled("New vault passphrase")?;
    vault.add_user(&args.name, &passphrase).await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"user": args.name, "state": "added"})
        );
    } else {
        println!("vault user {} added", args.name);
    }
    database.close().await?;
    Ok(())
}

async fn auth_user_list(args: &imapcacheproxy::cli::AuthUserListArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = Arc::new(open_readonly_database(&config.database_path).await?);
    let vault = Vault::new(Arc::clone(&database));
    let users = vault.users().await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "users": users.iter().map(|user| serde_json::json!({
                    "id": user.id,
                    "username": user.username,
                    "account_keys": user.account_keys,
                })).collect::<Vec<_>>()
            })
        );
    } else {
        for user in users {
            println!(
                "{}\t{}\taccount_keys={}",
                user.id, user.username, user.account_keys
            );
        }
    }
    database.close().await?;
    Ok(())
}

async fn auth_user_remove(args: &imapcacheproxy::cli::AuthUserRemoveArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let vault = unlock_vault_cli(
        &database,
        config.vault_username.as_deref(),
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
    )
    .await?;
    vault.remove_user(&args.name).await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"user": args.name, "state": "removed"})
        );
    } else {
        println!("vault user {} removed", args.name);
    }
    database.close().await?;
    Ok(())
}

async fn auth_user_grant(args: &imapcacheproxy::cli::AuthUserGrantArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let vault = unlock_vault_cli(
        &database,
        config.vault_username.as_deref(),
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
    )
    .await?;
    let input = auth_secret_input(
        &args.user_passphrase_file,
        args.user_passphrase_fd,
        args.user_passphrase_prompt,
        "target vault passphrase",
    )?;
    let passphrase = input.read_labeled("Target vault passphrase")?;
    let account = database.account_config_by_name(&args.account).await?;
    vault
        .grant_account(&args.name, &account.uuid, &passphrase)
        .await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "user": args.name,
                "account": args.account,
                "state": "granted",
            })
        );
    } else {
        println!("granted {} access to {}", args.name, args.account);
    }
    database.close().await?;
    Ok(())
}

async fn auth_user_revoke(args: &imapcacheproxy::cli::AuthUserRevokeArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let vault = unlock_vault_cli(
        &database,
        config.vault_username.as_deref(),
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
    )
    .await?;
    let account = database.account_config_by_name(&args.account).await?;
    vault.revoke_account(&args.name, &account.uuid).await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "user": args.name,
                "account": args.account,
                "state": "revoked",
            })
        );
    } else {
        println!("revoked {} access to {}", args.name, args.account);
    }
    database.close().await?;
    Ok(())
}

async fn auth_user_passwd(args: &imapcacheproxy::cli::AuthUserPasswdArgs) -> Result<()> {
    let config = args.config.load()?;
    let old_input = auth_secret_input(
        &args.old_passphrase_file,
        args.old_passphrase_fd,
        args.old_passphrase_prompt,
        "current vault passphrase",
    )?;
    let new_input = auth_secret_input(
        &args.new_passphrase_file,
        args.new_passphrase_fd,
        args.new_passphrase_prompt,
        "new vault passphrase",
    )?;
    let old_passphrase = old_input.read_labeled("Current vault passphrase")?;
    let new_passphrase = new_input.read_labeled("New vault passphrase")?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let vault = Vault::new(Arc::clone(&database));
    vault
        .change_user_passphrase(&args.name, &old_passphrase, &new_passphrase)
        .await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"user": args.name, "state": "passphrase_changed"})
        );
    } else {
        println!("passphrase changed for vault user {}", args.name);
    }
    database.close().await?;
    Ok(())
}

async fn auth_init(args: &imapcacheproxy::cli::AuthInitArgs) -> Result<()> {
    let config = args.config.load()?;
    let input = auth_secret_input(
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
        "vault passphrase",
    )?;
    let passphrase = input.read_labeled("Vault passphrase")?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let vault = Vault::new(Arc::clone(&database));
    if vault.detect().await? {
        anyhow::bail!("credential vault is already initialized");
    }
    vault.initialize_user(&args.username, &passphrase).await?;
    let status = vault.status().await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "configured": status.configured,
                "users": status.users,
                "username": args.username.trim(),
            })
        );
    } else {
        println!(
            "credential vault initialized for vault user {}",
            args.username
        );
    }
    database.close().await?;
    Ok(())
}

async fn auth_status(args: &imapcacheproxy::cli::AuthStatusArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let vault = Vault::new(Arc::clone(&database));
    vault.detect().await?;
    let status = vault.status().await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "configured": status.configured,
                "unlocked": status.unlocked,
                "users": status.users,
                "credentials": status.credentials,
            })
        );
    } else {
        println!("configured={}", status.configured);
        println!("unlocked={}", status.unlocked);
        println!("users={}", status.users);
        println!("credentials={}", status.credentials);
    }
    database.close().await?;
    Ok(())
}

async fn auth_verify(args: &imapcacheproxy::cli::AuthVerifyArgs) -> Result<()> {
    let config = args.config.load()?;
    let input = auth_secret_input(
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
        "vault passphrase",
    )?;
    let passphrase = input.read_labeled("Vault passphrase")?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let vault = Vault::new(Arc::clone(&database));
    if !vault.detect().await? {
        anyhow::bail!("credential vault is not initialized; run `auth init`");
    }
    vault
        .unlock_as(config.vault_username.as_deref(), &passphrase)
        .await?;
    let status = vault.status().await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"verified": true, "credentials": status.credentials})
        );
    } else {
        println!("vault passphrase verified");
    }
    database.close().await?;
    Ok(())
}

async fn unlock_vault_cli(
    database: &Arc<Database>,
    username: Option<&str>,
    file: &Option<PathBuf>,
    fd: Option<i32>,
    prompt: bool,
) -> Result<Vault> {
    let input = auth_secret_input(file, fd, prompt, "vault passphrase")?;
    let passphrase = input.read_labeled("Vault passphrase")?;
    let vault = Vault::new(Arc::clone(database));
    if !vault.detect().await? {
        anyhow::bail!("credential vault is not initialized; run `auth init`");
    }
    vault.unlock_as(username, &passphrase).await?;
    Ok(vault)
}

async fn notify_vault_refresh(config: &Config) -> Result<()> {
    if let Some(response) = control_request(config, &ControlRequest::RefreshVault).await? {
        if !response.ok {
            log::warn!(
                "running server did not refresh the credential vault: {}",
                response.error.unwrap_or_default()
            );
        }
    }
    Ok(())
}

fn auth_method(value: AuthMethodArg) -> AuthMethod {
    match value {
        AuthMethodArg::Password => AuthMethod::Password,
        AuthMethodArg::Oauth => AuthMethod::OAuth,
        AuthMethodArg::ClientCertificate => AuthMethod::ClientCertificate,
        AuthMethodArg::Kerberos => AuthMethod::Kerberos,
        AuthMethodArg::Auto => AuthMethod::Auto,
    }
}

async fn auth_list(args: &imapcacheproxy::cli::AuthListArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let records = database.list_account_auth().await?;
    let records = records
        .into_iter()
        .filter(|record| match args.filter {
            AuthFilterArg::All => true,
            AuthFilterArg::Pending => {
                record.state == "pending"
                    || record.state == "failed"
                    || record.state == "expired"
                    || record.state == "locked"
            }
            AuthFilterArg::Completed => record.state == "authenticated",
        })
        .collect::<Vec<_>>();
    if args.output.json {
        println!("{}", serde_json::to_value(&records)?);
    } else {
        for record in records {
            println!(
                "{}\t{}\t{}\t{}\tsecret={}",
                record.name, record.lifecycle, record.method, record.state, record.has_secret
            );
        }
    }
    database.close().await?;
    Ok(())
}

async fn auth_start(args: &imapcacheproxy::cli::AuthStartArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let account = database.account_config_by_name(&args.name).await?;
    let method = auth_method(args.method);
    if method == AuthMethod::Kerberos {
        database
            .set_account_auth(&args.name, method, AuthState::Authenticated)
            .await?;
        database
            .set_account_lifecycle(&args.name, AccountLifecycle::Active)
            .await?;
        database.close().await?;
        notify_vault_refresh(&config).await?;
        if args.output.json {
            println!(
                "{}",
                serde_json::json!({"account": args.name, "method": "kerberos", "state": "authenticated"})
            );
        } else {
            println!("account {} uses the Kerberos credential cache", args.name);
        }
        return Ok(());
    }
    let vault = unlock_vault_cli(
        &database,
        config.vault_username.as_deref(),
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
    )
    .await?;
    let credential_method = if method == AuthMethod::Auto {
        if args.certificate_file.is_some() {
            AuthMethod::ClientCertificate
        } else if args.oauth_device_endpoint.is_some()
            || args.oauth_token_endpoint.is_some()
            || args.oauth_client_id.is_some()
        {
            AuthMethod::OAuth
        } else {
            AuthMethod::Password
        }
    } else {
        method
    };
    let secret_type = match credential_method {
        AuthMethod::Password => SecretType::Password,
        AuthMethod::OAuth => SecretType::OAuthRefreshToken,
        AuthMethod::ClientCertificate => SecretType::ClientCertificatePrivateKey,
        AuthMethod::Kerberos => {
            anyhow::bail!("Kerberos authentication does not use vault secrets")
        }
        AuthMethod::Auto => unreachable!("auto authentication resolves to a concrete method"),
    };
    let secret = if credential_method == AuthMethod::OAuth && args.oauth_device_endpoint.is_some() {
        let device_endpoint = args
            .oauth_device_endpoint
            .clone()
            .ok_or_else(|| anyhow::anyhow!("--oauth-device-endpoint is required"))?;
        let token_endpoint = args
            .oauth_token_endpoint
            .clone()
            .ok_or_else(|| anyhow::anyhow!("--oauth-token-endpoint is required"))?;
        let client_id = args
            .oauth_client_id
            .clone()
            .ok_or_else(|| anyhow::anyhow!("--oauth-client-id is required"))?;
        imapcacheproxy::oauth::run_device_flow(imapcacheproxy::oauth::DeviceFlowConfig {
            device_authorization_endpoint: device_endpoint,
            token_endpoint,
            client_id,
            scope: args.oauth_scope.clone(),
        })
        .await?
    } else {
        auth_secret_input(
            &args.secret_file,
            args.secret_fd,
            args.secret_prompt,
            "upstream secret",
        )?
        .read_labeled("Upstream secret")?
    };
    let oauth_metadata = if credential_method == AuthMethod::OAuth {
        let token_endpoint = args
            .oauth_token_endpoint
            .clone()
            .ok_or_else(|| anyhow::anyhow!("--oauth-token-endpoint is required"))?;
        let client_id = args
            .oauth_client_id
            .clone()
            .ok_or_else(|| anyhow::anyhow!("--oauth-client-id is required"))?;
        Some((token_endpoint, client_id, args.oauth_scope.clone()))
    } else {
        None
    };
    let certificate = if credential_method == AuthMethod::ClientCertificate {
        let certificate_path = args.certificate_file.as_ref().ok_or_else(|| {
            anyhow::anyhow!("--certificate-file is required for client certificates")
        })?;
        Some(SecretInput::File(certificate_path.clone()).read_labeled("Client certificate")?)
    } else {
        None
    };

    let keep = match secret_type {
        SecretType::ClientCertificatePrivateKey => {
            vec![
                SecretType::ClientCertificatePrivateKey,
                SecretType::ClientCertificate,
            ]
        }
        SecretType::ClientCertificate => {
            vec![
                SecretType::ClientCertificate,
                SecretType::ClientCertificatePrivateKey,
            ]
        }
        SecretType::OAuthRefreshToken => vec![
            SecretType::OAuthRefreshToken,
            SecretType::OAuthTokenEndpoint,
            SecretType::OAuthClientId,
            SecretType::OAuthScope,
        ],
        other => vec![other],
    };
    for stale in [
        SecretType::Password,
        SecretType::OAuthRefreshToken,
        SecretType::OAuthTokenEndpoint,
        SecretType::OAuthClientId,
        SecretType::OAuthScope,
        SecretType::ClientCertificatePrivateKey,
        SecretType::ClientCertificate,
    ] {
        if !keep.contains(&stale) {
            vault.delete_secret(&account.uuid, stale).await?;
        }
    }

    vault
        .store_secret(&account.uuid, secret_type, &secret)
        .await?;
    if let Some(certificate) = certificate {
        vault
            .store_secret(&account.uuid, SecretType::ClientCertificate, &certificate)
            .await?;
    }
    if let Some((token_endpoint, client_id, scope)) = oauth_metadata {
        vault
            .store_secret(
                &account.uuid,
                SecretType::OAuthTokenEndpoint,
                &secrecy::SecretString::from(token_endpoint),
            )
            .await?;
        vault
            .store_secret(
                &account.uuid,
                SecretType::OAuthClientId,
                &secrecy::SecretString::from(client_id),
            )
            .await?;
        if let Some(scope) = scope {
            vault
                .store_secret(
                    &account.uuid,
                    SecretType::OAuthScope,
                    &secrecy::SecretString::from(scope),
                )
                .await?;
        } else {
            vault
                .delete_secret(&account.uuid, SecretType::OAuthScope)
                .await?;
        }
    }
    database
        .set_account_auth(&args.name, method, AuthState::Authenticated)
        .await?;
    database
        .set_account_lifecycle(&args.name, AccountLifecycle::Active)
        .await?;
    database.close().await?;
    notify_vault_refresh(&config).await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "account": args.name,
                "method": method.as_str(),
                "state": "authenticated",
            })
        );
    } else {
        println!(
            "account {} authentication stored ({})",
            args.name,
            method.as_str()
        );
    }
    Ok(())
}

async fn auth_unlock(args: &imapcacheproxy::cli::AuthUnlockArgs) -> Result<()> {
    let config = args.config.load()?;
    let passphrase = auth_secret_input(
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
        "vault passphrase",
    )?
    .read_labeled("Vault passphrase")?;
    use secrecy::ExposeSecret;
    let response = control_request(
        &config,
        &ControlRequest::UnlockVault {
            passphrase: passphrase.expose_secret().to_string(),
        },
    )
    .await?
    .ok_or_else(|| anyhow::anyhow!("no running server control socket was found"))?;
    ensure_control_ok(&response)?;
    if args.output.json {
        println!("{}", serde_json::json!({"unlocked": true}));
    } else {
        println!("credential vault unlocked");
    }
    Ok(())
}

async fn auth_lock(args: &imapcacheproxy::cli::AuthLockArgs) -> Result<()> {
    let config = args.config.load()?;
    let response = control_request(&config, &ControlRequest::LockVault)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no running server control socket was found"))?;
    ensure_control_ok(&response)?;
    if args.output.json {
        println!("{}", serde_json::json!({"locked": true}));
    } else {
        println!("credential vault locked");
    }
    Ok(())
}

async fn auth_revoke(args: &imapcacheproxy::cli::AuthRevokeArgs) -> Result<()> {
    let config = args.config.load()?;
    let secret_type: SecretType = args.secret_type.parse()?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let account = database.account_config_by_name(&args.name).await?;
    let current_method = database.account_auth_method(&args.name).await?;
    let vault = unlock_vault_cli(
        &database,
        config.vault_username.as_deref(),
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
    )
    .await?;
    vault.delete_secret(&account.uuid, secret_type).await?;
    let method = if current_method == AuthMethod::Auto {
        AuthMethod::Auto
    } else {
        match secret_type {
            SecretType::OAuthRefreshToken
            | SecretType::OAuthTokenEndpoint
            | SecretType::OAuthClientId
            | SecretType::OAuthScope => AuthMethod::OAuth,
            SecretType::ClientCertificatePrivateKey | SecretType::ClientCertificate => {
                AuthMethod::ClientCertificate
            }
            SecretType::Password => AuthMethod::Password,
        }
    };
    if secret_type == SecretType::OAuthRefreshToken {
        for metadata in [
            SecretType::OAuthTokenEndpoint,
            SecretType::OAuthClientId,
            SecretType::OAuthScope,
        ] {
            vault.delete_secret(&account.uuid, metadata).await?;
        }
    }
    database
        .set_account_auth(&args.name, method, AuthState::Pending)
        .await?;
    database.close().await?;
    notify_vault_refresh(&config).await?;
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"account": args.name, "secret_type": secret_type.as_str(), "state": "pending"})
        );
    } else {
        println!("revoked {} for account {}", secret_type.as_str(), args.name);
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct ImportedSecret {
    account: String,
    secret_type: String,
    secret: String,
    #[serde(default)]
    oauth_token_endpoint: Option<String>,
    #[serde(default)]
    oauth_client_id: Option<String>,
    #[serde(default)]
    oauth_scope: Option<String>,
}

async fn auth_import(args: &imapcacheproxy::cli::AuthImportArgs) -> Result<()> {
    let config = args.config.load()?;
    let contents = SecretInput::File(args.file.clone()).read()?;
    use secrecy::ExposeSecret;
    let entries: Vec<ImportedSecret> =
        serde_json::from_str(contents.expose_secret()).context("invalid secret import file")?;
    let database = Arc::new(open_writable_database(&config.database_path).await?);
    let vault = unlock_vault_cli(
        &database,
        config.vault_username.as_deref(),
        &args.vault_passphrase_file,
        args.vault_passphrase_fd,
        args.vault_passphrase_prompt,
    )
    .await?;
    let mut imported = 0usize;
    for entry in entries {
        let account = database.account_config_by_name(&entry.account).await?;
        let current_method = database.account_auth_method(&entry.account).await?;
        let secret_type: SecretType = entry.secret_type.parse()?;
        let oauth_metadata = if secret_type == SecretType::OAuthRefreshToken {
            let token_endpoint = entry.oauth_token_endpoint.clone().ok_or_else(|| {
                anyhow::anyhow!(
                    "OAuth import for {} requires oauth_token_endpoint",
                    entry.account
                )
            })?;
            let client_id = entry.oauth_client_id.clone().ok_or_else(|| {
                anyhow::anyhow!(
                    "OAuth import for {} requires oauth_client_id",
                    entry.account
                )
            })?;
            Some((token_endpoint, client_id, entry.oauth_scope.clone()))
        } else {
            None
        };
        vault
            .store_secret(
                &account.uuid,
                secret_type,
                &secrecy::SecretString::from(entry.secret),
            )
            .await?;
        let method = if current_method == AuthMethod::Auto {
            AuthMethod::Auto
        } else {
            match secret_type {
                SecretType::OAuthRefreshToken
                | SecretType::OAuthTokenEndpoint
                | SecretType::OAuthClientId
                | SecretType::OAuthScope => AuthMethod::OAuth,
                SecretType::ClientCertificatePrivateKey | SecretType::ClientCertificate => {
                    AuthMethod::ClientCertificate
                }
                SecretType::Password => AuthMethod::Password,
            }
        };
        if let Some((token_endpoint, client_id, scope)) = oauth_metadata {
            vault
                .store_secret(
                    &account.uuid,
                    SecretType::OAuthTokenEndpoint,
                    &secrecy::SecretString::from(token_endpoint),
                )
                .await?;
            vault
                .store_secret(
                    &account.uuid,
                    SecretType::OAuthClientId,
                    &secrecy::SecretString::from(client_id),
                )
                .await?;
            if let Some(scope) = scope {
                vault
                    .store_secret(
                        &account.uuid,
                        SecretType::OAuthScope,
                        &secrecy::SecretString::from(scope),
                    )
                    .await?;
            }
        }
        database
            .set_account_auth(&entry.account, method, AuthState::Authenticated)
            .await?;
        imported += 1;
    }
    database.close().await?;
    notify_vault_refresh(&config).await?;
    if args.output.json {
        println!("{}", serde_json::json!({"imported": imported}));
    } else {
        println!("imported {imported} secret(s)");
    }
    Ok(())
}

fn vault_passphrase_input(config: &Config) -> Result<Option<SecretInput>> {
    let sources = usize::from(config.vault_passphrase_file.is_some())
        + usize::from(config.vault_passphrase_fd.is_some())
        + usize::from(config.vault_passphrase_prompt);
    if sources > 1 {
        anyhow::bail!("choose only one vault passphrase source");
    }
    Ok(if let Some(path) = &config.vault_passphrase_file {
        Some(SecretInput::File(path.clone()))
    } else if let Some(fd) = config.vault_passphrase_fd {
        Some(SecretInput::FileDescriptor(fd))
    } else if config.vault_passphrase_prompt {
        Some(SecretInput::Prompt)
    } else {
        None
    })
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
    let mut account_configs = database
        .account_configs()
        .await
        .context("failed to load account definitions")?;
    if account_configs.is_empty() && !config.accounts.is_empty() {
        log::warn!(
            "importing {} account(s) from legacy configuration; use `account import` instead",
            config.accounts.len()
        );
        database
            .sync_accounts(&config.accounts)
            .await
            .context("failed to import legacy account definitions")?;
        account_configs = database
            .account_configs()
            .await
            .context("failed to load imported account definitions")?;
    }
    let accounts = database
        .list_account_models()
        .await
        .context("failed to load stored accounts")?;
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
            &account_configs,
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
    let vault = Arc::new(Vault::new(Arc::clone(&database)));
    let vault_configured = vault
        .detect()
        .await
        .context("failed to inspect credential vault")?;
    if vault_configured {
        match vault_passphrase_input(&config)? {
            Some(input) => match input.read_labeled("Vault passphrase") {
                Ok(passphrase) => match vault
                    .unlock_as(config.vault_username.as_deref(), &passphrase)
                    .await
                {
                    Ok(()) => log::info!("credential vault unlocked"),
                    Err(error) => log::warn!(
                        "credential vault is locked; upstream synchronization and credentials are disabled: {error}"
                    ),
                },
                Err(error) => log::warn!(
                    "credential vault passphrase could not be read; running locked: {error}"
                ),
            },
            None => log::warn!(
                "credential vault is configured but locked; pass --vault-passphrase-file, --vault-passphrase-fd, or --vault-passphrase-prompt to unlock"
            ),
        }
        if vault.is_unlocked() {
            database.restore_account_auth_states().await?;
        } else {
            database.mark_all_account_auth_locked().await?;
        }
    } else {
        log::info!("credential vault is not initialized; using environment credential references");
    }
    let credentials: Arc<dyn CredentialProvider> =
        Arc::new(VaultCredentialProvider::new(Arc::clone(&vault)));
    let store: Arc<dyn MessageStore> = Arc::new(store);
    let mut service = MailboxService::new(Arc::clone(&database), Arc::clone(&store))
        .with_shared_policies(Arc::clone(&policies))
        .with_cached_only_serving(config.cached_only_serving);
    match TlsConnectorFactory::from_system(None) {
        Ok(tls) => {
            service = service.with_content_source(Arc::new(LazyContentSource {
                tls,
                credentials: Arc::clone(&credentials),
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
                for configured in &account_configs {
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
                        Arc::clone(&credentials),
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
        Arc::clone(&credentials),
        config.polling_interval,
        config.full_reconciliation_interval,
    )
    .await?;
    let local_user = std::env::var("IMAPCACHEPROXY_LOCAL_USER")
        .ok()
        .filter(|user| !user.trim().is_empty())
        .or_else(|| {
            account_configs
                .iter()
                .flat_map(|account| account.local_users.iter())
                .next()
                .cloned()
        })
        .unwrap_or_else(|| "local".to_string());
    let allowed_ids = account_configs
        .iter()
        .filter(|configured| {
            let user_allowed = configured.local_users.is_empty()
                || configured
                    .local_users
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(&local_user));
            let lifecycle_allowed = match configured.lifecycle {
                AccountLifecycle::Active => true,
                AccountLifecycle::CachedOnly => {
                    config.cached_only_serving && configured.cached_only_serving
                }
                AccountLifecycle::PendingAuth | AccountLifecycle::Disabled => false,
            };
            user_allowed && lifecycle_allowed
        })
        .filter_map(|configured| {
            accounts
                .iter()
                .find(|stored| stored.local_name == configured.name)
                .map(|stored| AccountId::new(stored.id as u64))
        })
        .collect::<Vec<_>>();
    let auth = Arc::new(
        EnvPasswordAuthenticator::from_env(local_user.clone(), allowed_ids)
            .context("local IMAP authentication configuration")?,
    );
    let _control_task = if mode == RunMode::Full {
        let control_runtime = Arc::new(ControlRuntime::new(
            imapcacheproxy::control::ControlRuntimeConfig {
                database: Arc::clone(&database),
                store: Arc::clone(&store),
                auth: Arc::clone(&auth),
                scheduler: sync_scheduler
                    .as_ref()
                    .map(|runtime| Arc::clone(&runtime.scheduler)),
                policies: Arc::clone(&policies),
                local_user: local_user.clone(),
                global_retention: config.retention.content_retention,
                cached_only_serving_allowed: config.cached_only_serving,
                credentials: Arc::clone(&credentials),
                vault: Arc::clone(&vault),
                vault_username: config.vault_username.clone(),
            },
        ));
        let control_socket = control::default_socket_path(&config);
        let listener = control::bind(&control_socket).with_context(|| {
            format!(
                "failed to start control socket {}",
                control_socket.display()
            )
        })?;
        let task = tokio::spawn(control::serve_listener(listener, control_runtime));
        println!(
            "imapcacheproxy: control socket ready at {}",
            control_socket.display()
        );
        log::info!("control socket: {}", control_socket.display());
        Some(task)
    } else {
        None
    };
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
