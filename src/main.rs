use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use imapcacheproxy::auth::{AuthMethod, CredentialStore};
use imapcacheproxy::auth_attention::{auth_start_hint, AuthAttention};
use imapcacheproxy::cli::{
    AccountCommand, AuthCommand, AuthFilterArg, AuthMethodArg, CacheCommand, Command,
    ConfigCommand, HealthArgs, InternalCommand, OutboxCommand, PolicyCommand, ServerCommand,
    SyncCommand,
};
use imapcacheproxy::config::{
    apply_to_account, apply_to_mailbox, load_accounts_file, load_config_file, set_global_config,
    set_global_policy, unset_from_account, unset_from_mailbox, unset_global_config,
    unset_global_policy, validate_policy_file, AccountConfig, AccountLifecycle, Config,
    ConfigOption, MailboxPolicyConfig, PolicyRegistry, PolicyShowTarget, PolicyTarget,
    SecurityMode, UpstreamConfig,
};
use imapcacheproxy::control::{self, AccountSpec, ControlRequest, ControlResponse, ControlRuntime};
use imapcacheproxy::database::{Database, DatabaseConfig};
use imapcacheproxy::error::Error;
use imapcacheproxy::gui::{self, GuiPage};
use imapcacheproxy::internal::imap_sync::{bind as bind_sync, SyncServerConfig};
#[cfg(unix)]
use imapcacheproxy::internal::rpc::{bind as bind_rpc, RpcServerConfig};
use imapcacheproxy::mailbox::{Account, AccountId, AccountStatus, AuthReference, Mailbox};
use imapcacheproxy::notifications::{
    DesktopNoticeSink, Notice, NoticeSeverity, NoticeSink, NotificationService,
};
use imapcacheproxy::secrets::SecretInput;
use imapcacheproxy::server::{EnvPasswordAuthenticator, ServerConfig};
use imapcacheproxy::service::{MailboxService, UpstreamContentSource};
use imapcacheproxy::smtp::{
    bind_smtp_listener, start_outbox_worker_with_global, GlobalOutboxRoute, OutboxAccount,
    SmtpFallbackRoute, SmtpRoute,
};
use imapcacheproxy::storage::{
    evict_content_with_policies, measure_storage, recover_storage, FilesystemMessageStore,
    MessageStore, RetentionPolicy,
};
use imapcacheproxy::sync::{epoch_seconds, run_demand_worker, run_scheduler, SyncReport};
use imapcacheproxy::upstream::scheduler::{SchedulerConfig, SyncScheduler};
use imapcacheproxy::upstream::{
    environment_key, sync_configured_accounts_with_pool, sync_demanded_mailbox_with_pool,
    AccountEndpointConfig, CredentialProvider, ImapUpstream, PromptCredentialProvider, SessionPool,
    TlsConnectorFactory, UpstreamConnectionConfig, DEFAULT_CONNECTION_TIMEOUT,
};

struct LazyContentSource {
    tls: TlsConnectorFactory,
    credentials: Arc<dyn CredentialProvider>,
    sessions: Arc<SessionPool>,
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
        let endpoint = AccountEndpointConfig::for_account(account);
        self.sessions
            .ensure_endpoint(account.id, account.connection_limit, &endpoint)?;
        let mut lease = self
            .sessions
            .checkout(account.id, account.connection_limit)
            .await?;
        let cancellation = lease.cancellation();
        let result = tokio::select! {
            biased;
            _ = cancellation => Err(Error::Unavailable("upstream session invalidated".into())),
            result = async {
                if lease.session.is_none() {
                    lease.session = Some(ImapUpstream::connect(
                        &config,
                        &account.username,
                        &account.auth,
                        self.credentials.as_ref(),
                        &self.tls,
                    ).await?);
                }
                let source = lease.session.as_mut().ok_or_else(|| Error::Unavailable("missing upstream session".into()))?;
                source.select_mailbox(&mailbox.remote_name).await?;
                let content = source.fetch_content(uid).await?;
                Ok(content.content)
            } => result,
        };
        if result.is_ok() {
            lease.checkin();
        }
        if matches!(&result, Err(Error::Authentication(_))) {
            self.credentials
                .note_authentication_failure(&account.auth)
                .await;
            self.sessions.invalidate(account.id);
        }
        result
    }
}

struct SyncSchedulerRuntime {
    handle: tokio::task::JoinHandle<()>,
    demand_handle: tokio::task::JoinHandle<()>,
    shutdown: tokio::sync::watch::Sender<bool>,
    scheduler: Arc<SyncScheduler>,
    sessions: Arc<SessionPool>,
}

impl SyncSchedulerRuntime {
    fn request_shutdown(&self) {
        self.sessions.clear();
        let _ = self.shutdown.send(true);
    }
}

impl Drop for SyncSchedulerRuntime {
    fn drop(&mut self) {
        self.request_shutdown();
        self.handle.abort();
        self.demand_handle.abort();
    }
}

async fn start_sync_scheduler(
    service: Arc<MailboxService>,
    sessions: Arc<SessionPool>,
    credentials: Arc<dyn CredentialProvider>,
    polling_interval: Duration,
    full_reconciliation_interval: Duration,
    syncable_accounts: &[String],
    attention: Arc<AuthAttention>,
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
        if !syncable_accounts.iter().any(|name| name == &account.name) {
            log::info!(
                "synchronization disabled for account {}: lifecycle is not active",
                account.name
            );
            continue;
        }
        if credentials.is_authenticated(&account.auth).await {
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
        eprintln!(
            "warning: synchronization is idle because no active account has an available credential; run `auth start <account>`"
        );
        log::info!("no upstream credentials configured; running in cache-only mode");
    }
    let tls = match TlsConnectorFactory::from_system(None) {
        Ok(tls) => tls,
        Err(error) => {
            eprintln!("warning: synchronization is disabled: {error}");
            log::warn!("synchronization disabled: {error}");
            return Ok(None);
        }
    };
    let scheduler = Arc::new(scheduler);
    let timeout_attention = Arc::clone(&attention);
    let failure_scheduler = Arc::clone(&scheduler);
    let runtime_scheduler = Arc::clone(&scheduler);
    let pass_scheduler = Arc::clone(&scheduler);
    let pass_sessions = Arc::clone(&sessions);
    let demand_sessions = Arc::clone(&sessions);
    let demand_service = Arc::clone(&service);
    let demand_credentials = Arc::clone(&credentials);
    let demand_tls = tls.clone();
    let demand_attention = Arc::clone(&attention);
    let (shutdown, receiver) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(run_scheduler(
        scheduler,
        move |job| {
            let service = Arc::clone(&service);
            let credentials = Arc::clone(&credentials);
            let tls = tls.clone();
            let sessions = Arc::clone(&pass_sessions);
            let failure_scheduler = Arc::clone(&failure_scheduler);
            let pass_scheduler = Arc::clone(&pass_scheduler);
            let attention = Arc::clone(&attention);
            async move {
                let account = service
                    .list_accounts()
                    .await?
                    .into_iter()
                    .find(|account| account.id == job.account)
                    .ok_or_else(|| anyhow::anyhow!("account {} disappeared", job.account))?;
                let outcomes = sync_configured_accounts_with_pool(
                    service.as_ref(),
                    credentials.as_ref(),
                    &tls,
                    std::slice::from_ref(&account),
                    sessions.as_ref(),
                    Some(pass_scheduler.as_ref()),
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
                if matches!(&outcome.result, Err(Error::Authentication(_))) {
                    failure_scheduler.unregister_account(account.id);
                    attention.authentication_failed(&account.name).await;
                }
                match &outcome.result {
                    Ok(report) => {
                        attention.synchronization_succeeded(&account.name).await;
                        if !report.failed_mailboxes.is_empty() {
                            attention
                                .synchronization_failed(
                                    &account.name,
                                    &format!(
                                        "{} mailbox(es) failed: {}",
                                        report.failed_mailboxes.len(),
                                        report.failed_mailboxes.join("; ")
                                    ),
                                )
                                .await;
                        }
                        attention
                            .synchronization_discovered(
                                &account.name,
                                report.mailboxes as u32,
                                report.messages as u32,
                            )
                            .await;
                    }
                    Err(Error::Authentication(_)) => {}
                    Err(error) => {
                        attention
                            .synchronization_failed(&account.name, &error.to_string())
                            .await;
                    }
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
        move |job| {
            let attention = Arc::clone(&timeout_attention);
            async move {
                attention
                    .synchronization_failed_account(
                        job.account,
                        "synchronization timed out after 10 minutes",
                    )
                    .await;
            }
        },
        receiver.clone(),
        Duration::from_secs(1),
    ));
    let demand_handle = tokio::spawn(run_demand_worker(
        Arc::clone(&runtime_scheduler),
        move |account_id, mailbox_id| {
            let service = Arc::clone(&demand_service);
            let credentials = Arc::clone(&demand_credentials);
            let tls = demand_tls.clone();
            let sessions = Arc::clone(&demand_sessions);
            let attention = Arc::clone(&demand_attention);
            async move {
                let account = service
                    .list_accounts()
                    .await
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .find(|account| account.id == account_id)
                    .ok_or_else(|| format!("account {account_id} disappeared"))?;
                let ran = sync_demanded_mailbox_with_pool(
                    service.as_ref(),
                    credentials.as_ref(),
                    &tls,
                    sessions.as_ref(),
                    &account,
                    mailbox_id,
                )
                .await
                .map_err(|error| error.to_string())?;
                if ran {
                    attention.synchronization_succeeded(&account.name).await;
                }
                Ok::<bool, String>(ran)
            }
        },
        receiver,
    ));
    log::info!("synchronization scheduler started for {enabled} account(s)");
    Ok(Some(SyncSchedulerRuntime {
        handle,
        demand_handle,
        shutdown,
        scheduler: runtime_scheduler,
        sessions,
    }))
}

fn spawn_policy_reload(
    source: Option<PathBuf>,
    is_config: bool,
    interval: Duration,
    database: Arc<Database>,
    service: Arc<MailboxService>,
    global_sync_policy: imapcacheproxy::config::GlobalSyncPolicyConfig,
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
            match reload_policies(
                &source,
                is_config,
                &database,
                &service,
                global_sync_policy,
                global_retention,
            )
            .await
            {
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
    fallback_sync_policy: imapcacheproxy::config::GlobalSyncPolicyConfig,
    fallback_retention: Option<Duration>,
) -> Result<()> {
    let (global_sync_policy, global_retention) = if is_config {
        let config = load_config_file(source)?;
        (config.sync_policy, config.retention.content_retention)
    } else {
        (fallback_sync_policy, fallback_retention)
    };
    let accounts = database.account_configs().await?;
    let stored = database.list_accounts().await?;
    let account_ids: Vec<(String, AccountId)> = stored
        .iter()
        .map(|account| (account.name.clone(), account.id))
        .collect();
    let registry = PolicyRegistry::from_account_configs_with_policy(
        &accounts,
        &account_ids,
        global_sync_policy,
        global_retention,
    )?;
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
            "account {} policy: header window {:?}, download window {:?}, on demand {}, interactive priority {}, interactive wait {}s, content retention {:?}",
            account.local_name,
            policy.header_window_days(),
            policy.download_window_days(),
            policy.download_on_demand,
            policy.interactive_priority,
            policy.interactive_max_wait_seconds(),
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
                "mailbox {} in account {} policy: header window {:?}, download window {:?}, on demand {}, interactive priority {}, interactive wait {}s, content retention {:?}",
                name,
                account.local_name,
                mailbox_policy.header_window_days(),
                mailbox_policy.download_window_days(),
                mailbox_policy.download_on_demand,
                mailbox_policy.interactive_priority,
                mailbox_policy.interactive_max_wait_seconds(),
                mailbox_policy.content_retention_days()
            );
        }
    }
    Ok(())
}

const POLICY_DISPLAY_FIELDS: &[(&str, &str)] = &[
    ("headers_recent_days", "headers-recent-days"),
    ("download_recent_days", "download-recent-days"),
    ("download_on_demand", "download-on-demand"),
    ("interactive_priority", "interactive-priority"),
    (
        "interactive_max_wait_seconds",
        "interactive-max-wait-seconds",
    ),
    ("interactive_max_bytes", "interactive-max-bytes"),
    (
        "interactive_reserve_connections",
        "interactive-reserve-connections",
    ),
    ("content_retention_days", "content-retention-days"),
    ("storage_limit_bytes", "storage-limit-bytes"),
    ("local_move_policy", "local-move-policy"),
];

fn policy_table_lines(policy: &serde_json::Value, indent: &str) -> Vec<String> {
    let rows = POLICY_DISPLAY_FIELDS
        .iter()
        .filter_map(|(key, label)| {
            policy
                .get(*key)
                .map(|value| vec![(*label).to_string(), format_policy_value(key, value)])
        })
        .collect::<Vec<_>>();
    render_table(&["Option", "Value"], &rows, indent)
}

fn format_policy_value(key: &str, value: &serde_json::Value) -> String {
    if value.is_null() {
        return match key {
            "headers_recent_days" | "download_recent_days" => "all messages".to_string(),
            "content_retention_days" => "disabled".to_string(),
            "interactive_max_bytes" | "storage_limit_bytes" => "unlimited".to_string(),
            _ => "not set".to_string(),
        };
    }
    match key {
        "headers_recent_days" | "download_recent_days" => match value.as_u64() {
            Some(0) => "all messages".to_string(),
            Some(1) => "1 day".to_string(),
            Some(days) => format!("{days} days"),
            None => value.to_string(),
        },
        "content_retention_days" => match value.as_u64() {
            Some(0) => "disabled".to_string(),
            Some(1) => "1 day".to_string(),
            Some(days) => format!("{days} days"),
            None => value.to_string(),
        },
        "interactive_max_wait_seconds" => value
            .as_u64()
            .map(format_seconds)
            .unwrap_or_else(|| value.to_string()),
        "interactive_max_bytes" | "storage_limit_bytes" => match value.as_u64() {
            Some(0) | None => "unlimited".to_string(),
            Some(bytes) => format_bytes(bytes),
        },
        "download_on_demand" | "interactive_priority" => value
            .as_bool()
            .map(|enabled| if enabled { "yes" } else { "no" })
            .unwrap_or("not set")
            .to_string(),
        "local_move_policy" => value.as_str().unwrap_or("not set").to_string(),
        _ => value.to_string(),
    }
}

fn format_seconds(seconds: u64) -> String {
    if seconds.is_multiple_of(3600) {
        format!("{} h", seconds / 3600)
    } else if seconds.is_multiple_of(60) {
        format!("{} min", seconds / 60)
    } else {
        format!("{seconds} s")
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: &[(u64, &str)] = &[(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")];
    for (unit, suffix) in UNITS {
        if bytes >= *unit && bytes.is_multiple_of(*unit) {
            return format!("{} {suffix}", bytes / *unit);
        }
    }
    format!("{bytes} bytes")
}

fn render_table(headers: &[&str], rows: &[Vec<String>], indent: &str) -> Vec<String> {
    let mut widths = headers
        .iter()
        .map(|header| header.len())
        .collect::<Vec<_>>();
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            if let Some(width) = widths.get_mut(index) {
                *width = (*width).max(cell.len());
            }
        }
    }
    let border = format!(
        "{indent}+{}+",
        widths
            .iter()
            .map(|width| "-".repeat(width + 2))
            .collect::<Vec<_>>()
            .join("+")
    );
    let mut lines = vec![border.clone(), format_table_row(headers, &widths, indent)];
    lines.push(border.clone());
    for row in rows {
        lines.push(format_table_row(
            &row.iter().map(String::as_str).collect::<Vec<_>>(),
            &widths,
            indent,
        ));
    }
    lines.push(border);
    lines
}

fn format_table_row(cells: &[&str], widths: &[usize], indent: &str) -> String {
    let mut row = format!("{indent}|");
    for (index, width) in widths.iter().enumerate() {
        let cell = cells.get(index).copied().unwrap_or_default();
        row.push_str(&format!(" {cell:<width$} |"));
    }
    row
}

fn policy_json(policy: imapcacheproxy::config::EffectiveMailboxPolicy) -> serde_json::Value {
    serde_json::json!({
        "headers_recent_days": policy.header_window_days(),
        "download_recent_days": policy.download_window_days(),
        "download_on_demand": policy.download_on_demand,
        "interactive_priority": policy.interactive_priority,
        "interactive_max_wait_seconds": policy.interactive_max_wait_seconds(),
        "interactive_max_bytes": policy.interactive_max_bytes,
        "interactive_reserve_connections": policy.interactive_reserve_connections,
        "content_retention_days": policy.content_retention_days(),
        "storage_limit_bytes": policy.storage_limit_bytes,
        "local_move_policy": policy.local_move_policy.as_str(),
    })
}

async fn print_health(config: Config) -> Result<()> {
    init_logging(&config.log_level);
    let database_path = config.database_path;
    let storage_path = config.storage_path;
    prepare_database_directory(&database_path)?;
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
    let policies = PolicyRegistry::from_account_configs_with_policy(
        &policy_configs,
        &account_ids,
        config.sync_policy,
        config.retention.content_retention,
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
        "local_tls_cert": config.local_tls_cert.as_ref().map(|value| value.display().to_string()),
        "local_tls_key": config.local_tls_key.as_ref().map(|value| value.display().to_string()),
        "max_fetch_bytes": config.max_fetch_bytes,
        "max_concurrent_fetches": config.max_concurrent_fetches,
        "secret_memory_ttl_seconds": config.secret_memory_ttl.as_secs(),
        "polling_interval_seconds": config.polling_interval.as_secs(),
        "full_reconciliation_interval_seconds": config.full_reconciliation_interval.as_secs(),
        "reload_interval_seconds": config.reload_interval.as_secs(),
        "cached_only_serving": config.cached_only_serving,
        "log_level": config.log_level,
        "sync_listen": config.sync_listen.map(|value| value.to_string()),
        "sync_max_literal_bytes": config.sync_max_literal_bytes,
        "control_socket": config.control_socket.as_ref().map(|value| value.display().to_string()),
        "rpc_socket": config.rpc_socket.as_ref().map(|value| value.display().to_string()),
        "rpc_max_frame_bytes": config.rpc_max_frame_bytes,
    })
}

fn check_config(args: &HealthArgs) -> Result<()> {
    args.config.load()?;
    println!("configuration valid");
    Ok(())
}

const CONFIG_OPTIONS: &[ConfigOption] = &[
    ConfigOption::LocalAddr,
    ConfigOption::AllowExternalListener,
    ConfigOption::MaxFetchBytes,
    ConfigOption::MaxConcurrentFetches,
    ConfigOption::PollingIntervalSeconds,
    ConfigOption::FullReconciliationIntervalSeconds,
    ConfigOption::ReloadIntervalSeconds,
    ConfigOption::CachedOnlyServing,
    ConfigOption::LogLevel,
    ConfigOption::ControlSocket,
    ConfigOption::SecretMemoryTtlSeconds,
];

fn show_config(args: &imapcacheproxy::cli::ConfigShowArgs) -> Result<()> {
    let config = args.config.load()?;
    if let Some(option) = &args.option {
        let option = ConfigOption::parse(option)?;
        let value = config_option_value(&config, option);
        if args.output.json {
            println!(
                "{}",
                serde_json::json!({"option": option.name(), "value": value})
            );
        } else {
            let rows = vec![vec![
                option.name().to_string(),
                format_config_option_value(option, &value),
            ]];
            for line in render_table(&["Option", "Value"], &rows, "") {
                println!("{line}");
            }
        }
        return Ok(());
    }
    if args.output.json {
        println!("{}", config_json(&config));
        return Ok(());
    }
    println!("Configuration (editable with config set)");
    let rows = CONFIG_OPTIONS
        .iter()
        .map(|option| {
            vec![
                option.name().to_string(),
                format_config_option_value(*option, &config_option_value(&config, *option)),
            ]
        })
        .collect::<Vec<_>>();
    for line in render_table(&["Option", "Value"], &rows, "") {
        println!("{line}");
    }
    println!();
    println!("Other settings");
    let other = vec![
        vec![
            "database-path".to_string(),
            config.database_path.display().to_string(),
        ],
        vec![
            "storage-path".to_string(),
            config.storage_path.display().to_string(),
        ],
        vec![
            "local-tls-cert".to_string(),
            config
                .local_tls_cert
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "disabled".to_string()),
        ],
        vec![
            "local-tls-key".to_string(),
            config
                .local_tls_key
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "disabled".to_string()),
        ],
        vec![
            "sync-listen".to_string(),
            config
                .sync_listen
                .map(|address| address.to_string())
                .unwrap_or_else(|| "disabled".to_string()),
        ],
        vec![
            "sync-max-literal-bytes".to_string(),
            format_bytes(config.sync_max_literal_bytes),
        ],
        vec![
            "rpc-socket".to_string(),
            config
                .rpc_socket
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "disabled".to_string()),
        ],
        vec![
            "rpc-max-frame-bytes".to_string(),
            format_bytes(config.rpc_max_frame_bytes),
        ],
        vec![
            "content-retention-days".to_string(),
            config
                .retention
                .content_retention
                .map(|value| format!("{} days", value.as_secs() / 86_400))
                .unwrap_or_else(|| "disabled".to_string()),
        ],
        vec![
            "storage-limit-bytes".to_string(),
            config
                .retention
                .storage_limit_bytes
                .map(format_bytes)
                .unwrap_or_else(|| "unlimited".to_string()),
        ],
    ];
    for line in render_table(&["Setting", "Value"], &other, "") {
        println!("{line}");
    }
    if !config.accounts.is_empty() {
        println!();
        println!("Accounts");
        let accounts = config
            .accounts
            .iter()
            .map(|account| {
                vec![
                    account.name.clone(),
                    account.upstream.host.clone(),
                    account.upstream.port.to_string(),
                    account.upstream.security.as_str().to_string(),
                    account.upstream.username.clone(),
                    account.auth_reference.clone(),
                    account.connection_limit.to_string(),
                    account.local_move_policy.as_str().to_string(),
                ]
            })
            .collect::<Vec<_>>();
        for line in render_table(
            &[
                "Account",
                "Host",
                "Port",
                "Security",
                "Username",
                "Auth reference",
                "Connections",
                "Move policy",
            ],
            &accounts,
            "",
        ) {
            println!("{line}");
        }
    }
    Ok(())
}

async fn config_set(args: &imapcacheproxy::cli::ConfigSetArgs) -> Result<()> {
    if !args.yes {
        anyhow::bail!("config set updates the configuration; pass --yes to confirm");
    }
    let option = ConfigOption::parse(&args.option)?;
    let value = option.parse_value(&args.value)?;
    let (path, _) = args.file.source()?;
    set_global_config(&path, option, value.clone())?;
    println!("{} set to {} in {}", option.name(), value, path.display());
    if option == ConfigOption::SecretMemoryTtlSeconds {
        reload_policy_runtime(&load_config_file(&path)?).await?;
        println!("a running server applies the new retention window immediately");
    } else {
        println!("restart the server to apply this setting");
    }
    Ok(())
}

async fn config_unset(args: &imapcacheproxy::cli::ConfigUnsetArgs) -> Result<()> {
    if !args.yes {
        anyhow::bail!("config unset updates the configuration; pass --yes to confirm");
    }
    let option = ConfigOption::parse(&args.option)?;
    let (path, _) = args.file.source()?;
    unset_global_config(&path, option)?;
    println!("{} unset in {}", option.name(), path.display());
    if option == ConfigOption::SecretMemoryTtlSeconds {
        reload_policy_runtime(&load_config_file(&path)?).await?;
        println!("a running server applies the new retention window immediately");
    } else {
        println!("the default applies on the next server start");
    }
    Ok(())
}

fn config_option_value(config: &Config, option: ConfigOption) -> serde_json::Value {
    match option {
        ConfigOption::LocalAddr => serde_json::json!(config.local_addr.to_string()),
        ConfigOption::AllowExternalListener => serde_json::json!(config.allow_external_listener),
        ConfigOption::MaxFetchBytes => serde_json::json!(config.max_fetch_bytes),
        ConfigOption::MaxConcurrentFetches => serde_json::json!(config.max_concurrent_fetches),
        ConfigOption::PollingIntervalSeconds => {
            serde_json::json!(config.polling_interval.as_secs())
        }
        ConfigOption::FullReconciliationIntervalSeconds => {
            serde_json::json!(config.full_reconciliation_interval.as_secs())
        }
        ConfigOption::ReloadIntervalSeconds => serde_json::json!(config.reload_interval.as_secs()),
        ConfigOption::CachedOnlyServing => serde_json::json!(config.cached_only_serving),
        ConfigOption::LogLevel => serde_json::json!(config.log_level),
        ConfigOption::ControlSocket => serde_json::json!(config
            .control_socket
            .as_ref()
            .map(|path| path.display().to_string())),
        ConfigOption::SecretMemoryTtlSeconds => {
            serde_json::json!(config.secret_memory_ttl.as_secs())
        }
    }
}

fn format_config_option_value(option: ConfigOption, value: &serde_json::Value) -> String {
    match option {
        ConfigOption::AllowExternalListener | ConfigOption::CachedOnlyServing => value
            .as_bool()
            .map(|enabled| {
                if enabled {
                    "yes".to_string()
                } else {
                    "no".to_string()
                }
            })
            .unwrap_or_else(|| value.to_string()),
        ConfigOption::MaxFetchBytes => value
            .as_u64()
            .map(format_bytes)
            .unwrap_or_else(|| value.to_string()),
        ConfigOption::PollingIntervalSeconds
        | ConfigOption::FullReconciliationIntervalSeconds
        | ConfigOption::ReloadIntervalSeconds => value
            .as_u64()
            .map(format_seconds)
            .unwrap_or_else(|| value.to_string()),
        ConfigOption::LocalAddr | ConfigOption::LogLevel => {
            value.as_str().unwrap_or_default().to_string()
        }
        ConfigOption::ControlSocket => value.as_str().unwrap_or("disabled").to_string(),
        ConfigOption::SecretMemoryTtlSeconds => value
            .as_u64()
            .map(format_ttl)
            .unwrap_or_else(|| value.to_string()),
        _ => value.to_string(),
    }
}

fn format_ttl(seconds: u64) -> String {
    if seconds == 0 {
        "disabled".to_string()
    } else {
        format_seconds(seconds)
    }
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

fn prepare_database_directory(path: &std::path::Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|path| !path.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create database directory {}", parent.display()))?;
    }
    Ok(())
}

async fn open_writable_database(path: &PathBuf) -> Result<Database> {
    prepare_database_directory(path)?;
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

fn server_notify_test() -> Result<()> {
    let notice = Notice::new(
        NoticeSeverity::Info,
        "imapcacheproxy notification test",
        "If this is visible, desktop notifications are delivered to the current session bus.",
    );
    match DesktopNoticeSink.send(&notice) {
        Ok(()) => {
            println!("desktop notification sent");
            Ok(())
        }
        Err(error) => {
            eprintln!("desktop notification failed: {error}");
            if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
                eprintln!(
                    "DBUS_SESSION_BUS_ADDRESS is unset; run this command in the desktop session that owns the dunst server"
                );
            }
            anyhow::bail!("desktop notification backend rejected the notice")
        }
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
                    "running: yes\npid: {}\nlocal_user: {}\nscheduler_running: {}\nregistered_accounts: {}\nqueued_jobs: {}\nactive_jobs: {}\naccounts: {}",
                    status.pid,
                    status.local_user,
                    status.scheduler_running,
                    status.registered_accounts,
                    status.queued_jobs,
                    status.active_jobs,
                    status.accounts.len()
                );
                for account in &status.accounts {
                    println!(
                        "  {}\t{}\tcredential={}\tlifecycle={}",
                        account.name,
                        account.status,
                        account.credential_available,
                        account.lifecycle
                    );
                }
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
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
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
    if matches!(args.auth, imapcacheproxy::cli::AuthModeArg::Now)
        && control_request(&config, &ControlRequest::Status)
            .await?
            .is_none()
    {
        anyhow::bail!(
            "`account add --auth now` requires a running server; start `server run` or use `--auth later` followed by `auth start`"
        );
    }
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
        lifecycle: lifecycle.as_str().to_string(),
        cached_only_serving: false,
        auth_prompt: args.auth_prompt.as_str().to_string(),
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
        cached_only_serving: false,
        auth_prompt: args.auth_prompt.as_str().parse()?,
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
            "account {} has no runtime credential: no secret source was provided; run `auth start`",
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
        save_password: args.save_password,
        no_save_password: !args.save_password,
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
        "auth_prompt": account.auth_prompt.as_str(),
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
        println!("auth_prompt: {}", account.auth_prompt.as_str());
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

async fn account_set_auth_prompt(args: &imapcacheproxy::cli::AccountAuthPromptArgs) -> Result<()> {
    let config = args.config.load()?;
    let mode = args.mode.as_str();
    if let Some(response) = control_request(
        &config,
        &ControlRequest::SetAuthPrompt {
            name: args.name.clone(),
            mode: mode.to_string(),
        },
    )
    .await?
    {
        ensure_control_ok(&response)?;
    } else {
        let database = open_writable_database(&config.database_path).await?;
        database.set_auth_prompt(&args.name, mode.parse()?).await?;
        database.close().await?;
    }
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({"name": args.name, "auth_prompt": mode})
        );
    } else {
        println!("account {} auth_prompt={}", args.name, mode);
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
            "cached_only_serving".to_string(),
            toml::Value::Boolean(account.cached_only_serving),
        );
        entry.insert(
            "auth_prompt".to_string(),
            toml::Value::String(account.auth_prompt.as_str().to_string()),
        );
        let mut sync_policy = toml::map::Map::new();
        for (key, value) in [
            (
                "headers_recent_days",
                account.sync_policy.headers_recent_days,
            ),
            (
                "download_recent_days",
                account.sync_policy.download_recent_days,
            ),
            (
                "interactive_max_wait_seconds",
                account.sync_policy.interactive_max_wait_seconds,
            ),
            (
                "interactive_max_bytes",
                account.sync_policy.interactive_max_bytes,
            ),
        ] {
            if let Some(value) = value {
                sync_policy.insert(key.to_string(), toml::Value::Integer(value as i64));
            }
        }
        for (key, value) in [
            ("download_on_demand", account.sync_policy.download_on_demand),
            (
                "interactive_priority",
                account.sync_policy.interactive_priority,
            ),
        ] {
            if let Some(value) = value {
                sync_policy.insert(key.to_string(), toml::Value::Boolean(value));
            }
        }
        if let Some(value) = account.sync_policy.interactive_reserve_connections {
            sync_policy.insert(
                "interactive_reserve_connections".to_string(),
                toml::Value::Integer(i64::from(value)),
            );
        }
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
                for (key, days) in [
                    ("headers_recent_days", mailbox.headers_recent_days),
                    ("download_recent_days", mailbox.download_recent_days),
                    (
                        "interactive_max_wait_seconds",
                        mailbox.interactive_max_wait_seconds,
                    ),
                    ("interactive_max_bytes", mailbox.interactive_max_bytes),
                ] {
                    if let Some(days) = days {
                        value.insert(key.to_string(), toml::Value::Integer(days as i64));
                    }
                }
                for (key, flag) in [
                    ("download_on_demand", mailbox.download_on_demand),
                    ("interactive_priority", mailbox.interactive_priority),
                ] {
                    if let Some(flag) = flag {
                        value.insert(key.to_string(), toml::Value::Boolean(flag));
                    }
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
        anyhow::bail!("policy set updates policy; pass --yes to confirm");
    }
    let (target, option, value) = args.parse_target()?;
    match target {
        PolicyTarget::Global => {
            let path = args.config.config_path()?;
            set_global_policy(&path, option, value)?;
            let config = args.config.load()?;
            reload_policy_runtime(&config).await?;
            println!(
                "global policy {} set to {} in {}",
                option.name(),
                value,
                path.display()
            );
        }
        PolicyTarget::Account { account } => {
            let config = args.config.load()?;
            let database = open_writable_database(&config.database_path).await?;
            let mut account_config = database.account_config_by_name(&account).await?;
            apply_to_account(&mut account_config, option, value)?;
            account_config.validate()?;
            database.sync_accounts(&[account_config]).await?;
            database.close().await?;
            reload_policy_runtime(&config).await?;
            println!(
                "account policy {} set to {} for {}",
                option.name(),
                value,
                account
            );
        }
        PolicyTarget::Mailbox { account, mailbox } => {
            let config = args.config.load()?;
            let database = open_writable_database(&config.database_path).await?;
            let mut account_config = database.account_config_by_name(&account).await?;
            let mailbox_name = normalized_mailbox_name(&mailbox);
            if let Some(existing) = account_config
                .mailbox_policies
                .iter_mut()
                .find(|policy| normalized_mailbox_name(&policy.name) == mailbox_name)
            {
                apply_to_mailbox(existing, option, value)?;
            } else {
                let mut policy = MailboxPolicyConfig {
                    name: mailbox.clone(),
                    ..MailboxPolicyConfig::default()
                };
                apply_to_mailbox(&mut policy, option, value)?;
                account_config.mailbox_policies.push(policy);
            }
            account_config.validate()?;
            database.sync_accounts(&[account_config]).await?;
            database.close().await?;
            reload_policy_runtime(&config).await?;
            println!(
                "mailbox policy {} set to {} for {} in account {}",
                option.name(),
                value,
                mailbox,
                account
            );
        }
    }
    Ok(())
}

async fn policy_unset(args: &imapcacheproxy::cli::PolicyUnsetArgs) -> Result<()> {
    if !args.yes {
        anyhow::bail!("policy unset updates policy; pass --yes to confirm");
    }
    let (target, option) = args.parse_target()?;
    match target {
        PolicyTarget::Global => {
            let path = args.config.config_path()?;
            unset_global_policy(&path, option)?;
            let config = args.config.load()?;
            reload_policy_runtime(&config).await?;
            println!(
                "global policy {} unset in {}",
                option.name(),
                path.display()
            );
        }
        PolicyTarget::Account { account } => {
            let config = args.config.load()?;
            let database = open_writable_database(&config.database_path).await?;
            let mut account_config = database.account_config_by_name(&account).await?;
            unset_from_account(&mut account_config, option)?;
            account_config.validate()?;
            database.sync_accounts(&[account_config]).await?;
            database.close().await?;
            reload_policy_runtime(&config).await?;
            println!("account policy {} unset for {}", option.name(), account);
        }
        PolicyTarget::Mailbox { account, mailbox } => {
            let config = args.config.load()?;
            let database = open_writable_database(&config.database_path).await?;
            let mut account_config = database.account_config_by_name(&account).await?;
            let mailbox_name = normalized_mailbox_name(&mailbox);
            let index = account_config
                .mailbox_policies
                .iter()
                .position(|policy| normalized_mailbox_name(&policy.name) == mailbox_name)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "mailbox policy for {} in account {} was not found",
                        mailbox,
                        account
                    )
                })?;
            let empty = unset_from_mailbox(&mut account_config.mailbox_policies[index], option)?;
            if empty {
                account_config.mailbox_policies.remove(index);
            }
            account_config.validate()?;
            database.sync_accounts(&[account_config]).await?;
            database.close().await?;
            reload_policy_runtime(&config).await?;
            println!(
                "mailbox policy {} unset for {} in account {}",
                option.name(),
                mailbox,
                account
            );
        }
    }
    Ok(())
}

async fn reload_policy_runtime(config: &Config) -> Result<()> {
    if let Some(response) = control_request(config, &ControlRequest::Reload).await? {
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
    let target = args.parse_target()?;
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let accounts = database.list_accounts().await?;
    let account_models = database.list_account_models().await?;
    let account_ids: Vec<(String, AccountId)> = accounts
        .iter()
        .map(|account| (account.name.clone(), account.id))
        .collect();
    let policy_configs = database.account_configs().await?;
    let policies = PolicyRegistry::from_account_configs_with_policy(
        &policy_configs,
        &account_ids,
        config.sync_policy,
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
        match &target {
            PolicyShowTarget::All => println!(
                "{}",
                serde_json::json!({"global": global, "accounts": values})
            ),
            PolicyShowTarget::Account(name) => {
                let value = find_account_value(&values, name)?;
                println!("{value}");
            }
            PolicyShowTarget::Mailbox { account, mailbox } => {
                let policy = policy_for_mailbox(&accounts, &policies, account, mailbox)?;
                println!(
                    "{}",
                    serde_json::json!({
                        "account": account,
                        "mailbox": mailbox,
                        "policy": policy_json(policy),
                    })
                );
            }
            PolicyShowTarget::Option {
                account,
                mailbox,
                option,
            } => {
                let policy = policy_for_mailbox(&accounts, &policies, account, mailbox)?;
                let value = option_value(policy, *option)?;
                println!(
                    "{}",
                    serde_json::json!({
                        "account": account,
                        "mailbox": mailbox,
                        "option": option.name(),
                        "value": value,
                    })
                );
            }
        }
    } else {
        match &target {
            PolicyShowTarget::All => {
                println!("Global policy");
                for line in policy_table_lines(&global, "") {
                    println!("{line}");
                }
                for value in &values {
                    println!();
                    print_account_policy(value);
                }
            }
            PolicyShowTarget::Account(name) => {
                print_account_policy(find_account_value(&values, name)?);
            }
            PolicyShowTarget::Mailbox { account, mailbox } => {
                let policy = policy_for_mailbox(&accounts, &policies, account, mailbox)?;
                print_mailbox_policy(account, mailbox, policy);
            }
            PolicyShowTarget::Option {
                account,
                mailbox,
                option,
            } => {
                let policy = policy_for_mailbox(&accounts, &policies, account, mailbox)?;
                let value = option_value(policy, *option)?;
                println!("Account: {account}");
                println!("Mailbox: {mailbox}");
                let rows = vec![vec![
                    option.name().to_string(),
                    format_policy_value(option.config_key(), &value),
                ]];
                for line in render_table(&["Option", "Value"], &rows, "  ") {
                    println!("{line}");
                }
            }
        }
    }
    database.close().await?;
    Ok(())
}

fn find_account_value<'a>(
    values: &'a [serde_json::Value],
    name: &str,
) -> Result<&'a serde_json::Value> {
    values
        .iter()
        .find(|value| value["account"].as_str() == Some(name))
        .ok_or_else(|| anyhow::anyhow!("account {name} is not configured"))
}

fn policy_for_mailbox(
    accounts: &[imapcacheproxy::mailbox::Account],
    policies: &PolicyRegistry,
    account: &str,
    mailbox: &str,
) -> Result<imapcacheproxy::config::EffectiveMailboxPolicy> {
    let stored = accounts
        .iter()
        .find(|stored| stored.name == account)
        .ok_or_else(|| anyhow::anyhow!("account {account} is not configured"))?;
    Ok(policies.policy_for(stored.id, mailbox))
}

fn option_value(
    policy: imapcacheproxy::config::EffectiveMailboxPolicy,
    option: imapcacheproxy::config::PolicyOption,
) -> Result<serde_json::Value> {
    if !option.allowed_for_mailbox() {
        return Err(anyhow::anyhow!(
            "policy option {} is not valid at mailbox scope",
            option.name()
        ));
    }
    let policy = policy_json(policy);
    policy.get(option.config_key()).cloned().ok_or_else(|| {
        anyhow::anyhow!(
            "policy option {} is not present in the mailbox policy",
            option.name()
        )
    })
}

fn print_account_policy(value: &serde_json::Value) {
    println!("Account: {}", value["account"].as_str().unwrap_or_default());
    if let Some(lifecycle) = value["lifecycle"].as_str() {
        println!("  lifecycle: {lifecycle}");
    }
    if let Some(cached_only) = value["cached_only_serving"].as_bool() {
        println!(
            "  cached-only serving: {}",
            if cached_only { "yes" } else { "no" }
        );
    }
    for line in policy_table_lines(&value["policy"], "  ") {
        println!("{line}");
    }
    if let Some(mailboxes) = value["mailboxes"].as_array() {
        for mailbox in mailboxes {
            println!();
            println!(
                "  Mailbox: {}",
                mailbox["name"].as_str().unwrap_or_default()
            );
            for line in policy_table_lines(&mailbox["policy"], "    ") {
                println!("{line}");
            }
        }
    }
}

fn print_mailbox_policy(
    account: &str,
    mailbox: &str,
    policy: imapcacheproxy::config::EffectiveMailboxPolicy,
) {
    println!("Account: {account}");
    println!("Mailbox: {mailbox}");
    for line in policy_table_lines(&policy_json(policy), "  ") {
        println!("{line}");
    }
}

async fn sync_status(args: &imapcacheproxy::cli::SyncStatusArgs) -> Result<()> {
    let config = args.config.load()?;
    let database = open_readonly_database(&config.database_path).await?;
    let report = database.health_report().await?;
    let account_models = database.list_account_models().await?;
    let control_status = control_request(&config, &ControlRequest::Status)
        .await
        .ok()
        .flatten()
        .and_then(|response| response.status);
    if args.output.json {
        let accounts = report
            .accounts
            .iter()
            .map(|account| {
                let model = account_models
                    .iter()
                    .find(|model| model.local_name == account.name);
                let server_account = control_status.as_ref().and_then(|status| {
                    status
                        .accounts
                        .iter()
                        .find(|candidate| candidate.name == account.name)
                });
                serde_json::json!({
                    "name": account.name,
                    "status": format!("{:?}", account.status),
                    "lifecycle": model.map(|model| model.lifecycle.as_str()),
                    "cached_only_serving": model.map(|model| model.cached_only_serving),
                    "credential_available": server_account.map(|account| account.credential_available),
                    "scheduler_running": control_status.as_ref().map(|status| status.scheduler_running),
                    "registered_accounts": control_status.as_ref().map(|status| status.registered_accounts),
                    "queued_jobs": control_status.as_ref().map(|status| status.queued_jobs),
                    "active_jobs": control_status.as_ref().map(|status| status.active_jobs),
                    "last_successful_sync": account.last_successful_sync,
                    "last_attempted_sync": account.last_attempted_sync,
                    "last_error": account.last_error,
                    "pending_downloads": account.pending_downloads,
                    "pending_operations": account.pending_operations,
                    "mailboxes": account.mailbox_details.iter().map(|mailbox| {
                        serde_json::json!({
                            "name": mailbox.name,
                            "status": format!("{:?}", mailbox.status),
                            "uidvalidity": mailbox.uidvalidity,
                            "uidnext": mailbox.uidnext,
                            "known_messages": mailbox.known_messages,
                            "cached_messages": mailbox.cached_messages,
                            "last_error": mailbox.last_error,
                        })
                    }).collect::<Vec<_>>(),
                })
            })
            .collect::<Vec<_>>();
        println!("{}", serde_json::Value::Array(accounts));
    } else {
        for account in &report.accounts {
            let credential = control_status
                .as_ref()
                .and_then(|status| {
                    status
                        .accounts
                        .iter()
                        .find(|candidate| candidate.name == account.name)
                })
                .map(|account| account.credential_available.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            println!(
                "{}\t{:?}\tcredential={credential}\tscheduler={:?}\tlast_success={:?}\tpending_downloads={}\tpending_operations={}",
                account.name,
                account.status,
                control_status.as_ref().map(|status| status.scheduler_running),
                account.last_successful_sync,
                account.pending_downloads,
                account.pending_operations
            );
            for mailbox in &account.mailbox_details {
                println!(
                    "  {}\t{:?}\tknown={}\tcached={}\tuidvalidity={:?}\tuidnext={:?}{}",
                    mailbox.name,
                    mailbox.status,
                    mailbox.known_messages,
                    mailbox.cached_messages,
                    mailbox.uidvalidity,
                    mailbox.uidnext,
                    mailbox
                        .last_error
                        .as_deref()
                        .map(|error| format!("\tlast_error={error}"))
                        .unwrap_or_default()
                );
            }
        }
    }
    database.close().await?;
    Ok(())
}

async fn sync_run(args: &imapcacheproxy::cli::SyncRunArgs) -> Result<()> {
    let config = args.config.load()?;
    let Some(response) = control_request(
        &config,
        &ControlRequest::SyncNow {
            account: args.account.clone(),
        },
    )
    .await?
    else {
        anyhow::bail!("no running server control socket was found");
    };
    ensure_control_ok(&response)?;
    let status = response
        .status
        .ok_or_else(|| anyhow::anyhow!("control response omitted status"))?;
    if args.output.json {
        println!("{}", serde_json::to_value(&status)?);
        return Ok(());
    }
    let request = status
        .sync_request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("control response omitted synchronization result"))?;
    println!(
        "scheduler_running: {}\nqueued: {}\nalready_running: {}\nqueued_jobs: {}\nactive_jobs: {}",
        status.scheduler_running,
        request.queued,
        request.already_running,
        status.queued_jobs,
        status.active_jobs
    );
    if request.queued > 0 {
        println!("run `sync status --json` after the pass completes");
    }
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
                return print_health(cli.legacy.config.load()?).await;
            }
            let config = cli.legacy.load()?;
            run_server(config, RunMode::Full).await
        }
        Some(Command::Server { command }) => match command {
            ServerCommand::Run(args) => run_server(args.load()?, RunMode::Full).await,
            ServerCommand::Status(args) => server_status(&args).await,
            ServerCommand::Health(args) => print_health(args.config.load()?).await,
            ServerCommand::CheckConfig(args) => check_config(&args),
            ServerCommand::NotifyTest(_) => server_notify_test(),
        },
        Some(Command::Config { command }) => match command {
            ConfigCommand::Show(args) => show_config(&args),
            ConfigCommand::Set(args) => config_set(&args).await,
            ConfigCommand::Unset(args) => config_unset(&args).await,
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
            AccountCommand::AuthPrompt(args) => account_set_auth_prompt(&args).await,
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
            SyncCommand::Run(args) => sync_run(&args).await,
        },
        Some(Command::Outbox { command }) => match command {
            OutboxCommand::List(args) => outbox_list(&args).await,
            OutboxCommand::Show(args) => outbox_show(&args).await,
        },
        Some(Command::Cache { command }) => match command {
            CacheCommand::Stats(args) => cache_stats(&args).await,
        },
        Some(Command::Auth { command }) => match command {
            AuthCommand::Status(args) => auth_status(&args).await,
            AuthCommand::List(args) => auth_list(&args).await,
            AuthCommand::Start(args) => auth_start(&args).await,
            AuthCommand::Revoke(args) => auth_revoke(&args).await,
            AuthCommand::SavePassword(args) => auth_save_password(&args).await,
            AuthCommand::Gui(args) => gui::run(GuiPage::Auth, &args).await,
            AuthCommand::Prompt(args) => gui::run_prompt(&args).await,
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
    if sources > 1 {
        anyhow::bail!("choose at most one {kind} source");
    }
    Ok(if let Some(path) = file {
        SecretInput::File(path.clone())
    } else if let Some(fd) = fd {
        SecretInput::FileDescriptor(fd)
    } else {
        SecretInput::Prompt
    })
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
    let mut records = database.list_account_auth().await?;
    if let Some(response) = control_request(&config, &ControlRequest::Status).await? {
        if response.ok {
            if let Some(status) = response.status {
                for record in &mut records {
                    if let Some(account) = status
                        .accounts
                        .iter()
                        .find(|account| account.name == record.name)
                    {
                        record.has_secret = account.credential_available;
                    }
                }
            }
        }
    }
    let records = records
        .into_iter()
        .filter(|record| match args.filter {
            AuthFilterArg::All => true,
            AuthFilterArg::Pending => record.state != "authenticated" || !record.has_secret,
            AuthFilterArg::Completed => record.state == "authenticated" && record.has_secret,
        })
        .collect::<Vec<_>>();
    if args.output.json {
        println!("{}", serde_json::to_value(&records)?);
    } else {
        for record in records {
            println!(
                "{}\t{}\t{}\t{}\tcredential={}",
                record.name, record.lifecycle, record.method, record.state, record.has_secret
            );
        }
    }
    database.close().await?;
    Ok(())
}

async fn auth_status(args: &imapcacheproxy::cli::AuthStatusArgs) -> Result<()> {
    let config = args.config.load()?;
    let Some(response) = control_request(&config, &ControlRequest::Status).await? else {
        anyhow::bail!("no running server control socket was found");
    };
    ensure_control_ok(&response)?;
    let status = response
        .status
        .ok_or_else(|| anyhow::anyhow!("control response omitted status"))?;
    if args.output.json {
        println!("{}", serde_json::to_value(&status)?);
    } else {
        println!(
            "running: yes\npid: {}\nlocal_user: {}\ncredentials: {}",
            status.pid,
            status.local_user,
            status
                .accounts
                .iter()
                .filter(|account| account.credential_available)
                .count()
        );
    }
    Ok(())
}

async fn auth_start(args: &imapcacheproxy::cli::AuthStartArgs) -> Result<()> {
    let config = args.config.load()?;
    let method = auth_method(args.method);
    if method == AuthMethod::ClientCertificate && args.certificate_file.is_none() {
        anyhow::bail!("`--method client-certificate` requires `--certificate-file`");
    }
    let database = open_readonly_database(&config.database_path).await?;
    let account = database.account_config_by_name(&args.name).await?;
    database.close().await?;

    let (secret, certificate, oauth_token_endpoint, oauth_client_id, oauth_scope) =
        if method == AuthMethod::Kerberos {
            (None, None, None, None, None)
        } else if method == AuthMethod::OAuth && args.oauth_device_endpoint.is_some() {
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
            let refresh_token =
                imapcacheproxy::oauth::run_device_flow(imapcacheproxy::oauth::DeviceFlowConfig {
                    device_authorization_endpoint: device_endpoint,
                    token_endpoint: token_endpoint.clone(),
                    client_id: client_id.clone(),
                    scope: args.oauth_scope.clone(),
                })
                .await?;
            use secrecy::ExposeSecret;
            (
                Some(refresh_token.expose_secret().to_string()),
                None,
                Some(token_endpoint),
                Some(client_id),
                args.oauth_scope.clone(),
            )
        } else {
            let secret = auth_secret_input(
                &args.secret_file,
                args.secret_fd,
                args.secret_prompt,
                "upstream secret",
            )?
            .read_labeled(&format!(
                "Upstream secret for {} ({})",
                args.name, account.upstream.username
            ))?;
            use secrecy::ExposeSecret;
            let certificate = if let Some(path) = &args.certificate_file {
                Some(
                    SecretInput::File(path.clone())
                        .read_labeled("Client certificate")?
                        .expose_secret()
                        .to_string(),
                )
            } else {
                None
            };
            let oauth = if method == AuthMethod::OAuth {
                Some((
                    args.oauth_token_endpoint
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("--oauth-token-endpoint is required"))?,
                    args.oauth_client_id
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("--oauth-client-id is required"))?,
                    args.oauth_scope.clone(),
                ))
            } else {
                None
            };
            (
                Some(secret.expose_secret().to_string()),
                certificate,
                oauth.as_ref().map(|value| value.0.clone()),
                oauth.as_ref().map(|value| value.1.clone()),
                oauth.and_then(|value| value.2),
            )
        };

    let save_candidate = secret
        .as_ref()
        .map(|value| secrecy::SecretString::from(value.as_str()));
    let response = control_request(
        &config,
        &ControlRequest::SetCredential {
            name: args.name.clone(),
            method: method.as_str().to_string(),
            secret,
            certificate,
            oauth_token_endpoint,
            oauth_client_id,
            oauth_scope,
            save_password: args.save_password,
        },
    )
    .await?
    .ok_or_else(|| {
        anyhow::anyhow!(
            "no running server control socket was found; start `server run` first so the upstream login can be verified"
        )
    })?;
    ensure_control_ok(&response)?;
    let status = response.status.as_ref();
    let warnings = status
        .map(|status| status.warnings.clone())
        .unwrap_or_default();
    for warning in &warnings {
        eprintln!("warning: {warning}");
    }
    let mut password_saved = status.and_then(|status| status.saved_password);
    let save_password_offer = status.is_some_and(|status| status.save_password_offer);
    if args.save_password && password_saved == Some(false) {
        anyhow::bail!(
            "upstream authentication succeeded, but the password was not saved in the system keyring"
        );
    }
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "account": args.name,
                "method": method.as_str(),
                "state": "authenticated",
                "upstream_verification": "succeeded",
                "password_saved": password_saved,
                "save_password_offer": save_password_offer,
                "warnings": warnings,
            })
        );
        return Ok(());
    }
    println!(
        "account {} upstream authentication succeeded ({})",
        args.name,
        method.as_str()
    );
    if save_password_offer
        && !args.save_password
        && !args.no_save_password
        && confirm_prompt(&format!(
            "Save this password in the system keyring for account {}?",
            args.name
        ))?
    {
        if let Some(secret) = save_candidate {
            let saved = send_save_password(&config, &args.name, secret).await?;
            for warning in &saved.warnings {
                eprintln!("warning: {warning}");
            }
            password_saved = saved.saved_password;
        }
    }
    match password_saved {
        Some(true) => println!("password saved in the system keyring"),
        Some(false) => eprintln!("warning: the password was not saved in the system keyring"),
        None if args.no_save_password => {}
        None => eprintln!(
            "hint: run `auth save-password {}` to store this password in the system keyring",
            args.name
        ),
    }
    Ok(())
}

/// Ask a yes/no question on the terminal.
///
/// A non-interactive stdin answers no, so scripts never block on the prompt.
fn confirm_prompt(question: &str) -> Result<bool> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return Ok(false);
    }
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

async fn send_save_password(
    config: &imapcacheproxy::config::Config,
    name: &str,
    secret: secrecy::SecretString,
) -> Result<imapcacheproxy::control::ControlStatus> {
    use secrecy::ExposeSecret;
    let response = control_request(
        config,
        &ControlRequest::SavePassword {
            name: name.to_string(),
            secret: secret.expose_secret().to_string(),
        },
    )
    .await?
    .ok_or_else(|| {
        anyhow::anyhow!("no running server control socket was found; start `server run` first")
    })?;
    ensure_control_ok(&response)?;
    response
        .status
        .ok_or_else(|| anyhow::anyhow!("control response omitted status"))
}

async fn auth_save_password(args: &imapcacheproxy::cli::AuthSavePasswordArgs) -> Result<()> {
    let config = args.config.load()?;
    let secret = auth_secret_input(
        &args.secret_file,
        args.secret_fd,
        args.secret_prompt,
        "upstream secret",
    )?
    .read_labeled(&format!("Upstream secret for {}", args.name))?;
    let status = send_save_password(&config, &args.name, secret).await?;
    for warning in &status.warnings {
        eprintln!("warning: {warning}");
    }
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "account": args.name,
                "password_saved": status.saved_password,
                "warnings": status.warnings,
            })
        );
        return Ok(());
    }
    if status.saved_password != Some(true) {
        anyhow::bail!("the password was not saved in the system keyring");
    }
    println!(
        "password saved in the system keyring for account {}",
        args.name
    );
    Ok(())
}

async fn auth_revoke(args: &imapcacheproxy::cli::AuthRevokeArgs) -> Result<()> {
    let config = args.config.load()?;
    let response = control_request(
        &config,
        &ControlRequest::ClearCredential {
            name: args.name.clone(),
        },
    )
    .await?
    .ok_or_else(|| anyhow::anyhow!("no running server control socket was found"))?;
    ensure_control_ok(&response)?;
    let warnings = response
        .status
        .as_ref()
        .map(|status| status.warnings.clone())
        .unwrap_or_default();
    for warning in &warnings {
        eprintln!("warning: {warning}");
    }
    if args.output.json {
        println!(
            "{}",
            serde_json::json!({
                "account": args.name,
                "state": "pending",
                "warnings": warnings,
            })
        );
    } else {
        println!("revoked runtime credential for account {}", args.name);
    }
    Ok(())
}

async fn activate_authenticated_account(database: &Database, name: &str, method: AuthMethod) {
    if let Err(error) = database
        .set_account_auth(name, method, imapcacheproxy::auth::AuthState::Authenticated)
        .await
    {
        log::warn!("could not mark {name} authenticated: {error}");
        return;
    }
    if let Err(error) = database
        .set_account_lifecycle(name, AccountLifecycle::Active)
        .await
    {
        log::warn!("could not activate {name}: {error}");
    }
}

async fn activate_environment_credentials(
    database: &Database,
    accounts: &[AccountConfig],
    store: &CredentialStore,
    vault: &dyn imapcacheproxy::keyring::PasswordVault,
) {
    for account in accounts {
        if !matches!(
            account.lifecycle,
            AccountLifecycle::Active | AccountLifecycle::PendingAuth
        ) {
            continue;
        }
        let method = match database.account_auth_method(&account.name).await {
            Ok(method) => method,
            Err(error) => {
                log::warn!(
                    "could not read authentication method for {}: {error}",
                    account.name
                );
                continue;
            }
        };
        let Ok(reference) = AuthReference::new(&account.auth_reference) else {
            continue;
        };
        if store.get(reference.as_str()).is_some()
            || vault.contains(reference.as_str()).await
            || std::env::var(environment_key(reference.as_str())).is_ok()
        {
            activate_authenticated_account(database, &account.name, method).await;
        }
    }
}

async fn report_missing_credentials(
    database: &Database,
    accounts: &[AccountConfig],
    store: &CredentialStore,
    vault: &dyn imapcacheproxy::keyring::PasswordVault,
) -> Vec<String> {
    let mut pending = Vec::new();
    for account in accounts {
        if !matches!(
            account.lifecycle,
            AccountLifecycle::Active | AccountLifecycle::PendingAuth
        ) {
            continue;
        }
        let method = match database.account_auth_method(&account.name).await {
            Ok(method) => method,
            Err(error) => {
                log::warn!(
                    "could not read authentication method for {}: {error}",
                    account.name
                );
                AuthMethod::Password
            }
        };
        let Ok(reference) = AuthReference::new(&account.auth_reference) else {
            continue;
        };
        if store.get(reference.as_str()).is_some()
            || vault.contains(reference.as_str()).await
            || std::env::var(environment_key(reference.as_str())).is_ok()
        {
            continue;
        }
        pending.push((account.name.clone(), auth_start_hint(&account.name, method)));
    }
    if pending.is_empty() {
        return Vec::new();
    }
    println!("imapcacheproxy: authentication required for:");
    for (account, command) in &pending {
        println!("  {account}: {command}");
    }
    println!("imapcacheproxy: cached content remains available until authentication is supplied.");
    pending.into_iter().map(|(account, _)| account).collect()
}

async fn run_server(config: Config, mode: RunMode) -> Result<()> {
    init_logging(&config.log_level);
    if mode == RunMode::InternalSync && config.sync_listen.is_none() {
        anyhow::bail!("internal sync requires --sync-listen");
    }
    if mode == RunMode::InternalRpc && config.rpc_socket.is_none() {
        anyhow::bail!("internal rpc requires --rpc-socket");
    }

    prepare_database_directory(&config.database_path)?;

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
        PolicyRegistry::from_account_configs_with_policy(
            &account_configs,
            &account_ids,
            config.sync_policy,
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
    let credential_store = Arc::new(CredentialStore::new());
    // The TTL is reloadable, so the reaper must run even when the startup
    // value is zero.
    let credential_reaper = {
        let store = Arc::clone(&credential_store);
        Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(1));
            loop {
                ticker.tick().await;
                store.purge_expired();
            }
        }))
    };
    database.reset_transient_auth_states().await?;

    account_configs = database
        .account_configs()
        .await
        .context("failed to reload account definitions after authentication")?;
    imapcacheproxy::config::validate_smtp_identities(&account_configs)
        .context("validate account SMTP identities")?;
    let password_vault = Arc::new(imapcacheproxy::keyring::SecretServiceVault::default());
    activate_environment_credentials(
        &database,
        &account_configs,
        &credential_store,
        password_vault.as_ref(),
    )
    .await;
    let sessions = Arc::new(SessionPool::new());
    let credentials: Arc<dyn CredentialProvider> =
        Arc::new(PromptCredentialProvider::with_vault_and_pool(
            Arc::clone(&credential_store),
            Arc::clone(&password_vault) as Arc<dyn imapcacheproxy::keyring::PasswordVault>,
            Arc::clone(&sessions),
        ));
    let tls = Arc::new(TlsConnectorFactory::from_system(None).context("initialize upstream TLS")?);
    let store: Arc<dyn MessageStore> = Arc::new(store);
    let mut service = MailboxService::new(Arc::clone(&database), Arc::clone(&store))
        .with_shared_policies(Arc::clone(&policies))
        .with_cached_only_serving(config.cached_only_serving);
    match TlsConnectorFactory::from_system(None) {
        Ok(tls) => {
            service = service.with_content_source(Arc::new(LazyContentSource {
                tls,
                credentials: Arc::clone(&credentials),
                sessions: Arc::clone(&sessions),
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
            config.sync_policy,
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
    match service.recover_interrupted_global_outbox().await {
        Ok(0) => {}
        Ok(count) => log::info!("global outbox recovery: requeued {count} interrupted message(s)"),
        Err(error) => log::warn!("global outbox recovery failed: {error}"),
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
                let global_route = config
                    .smtp_fallback
                    .as_ref()
                    .filter(|fallback| fallback.enabled)
                    .map(|fallback| {
                        let reference = if fallback.smtp.auth_reference.trim().is_empty() {
                            "global-smtp"
                        } else {
                            fallback.smtp.auth_reference.as_str()
                        };
                        Ok::<GlobalOutboxRoute, anyhow::Error>(GlobalOutboxRoute {
                            smtp: fallback.smtp.clone(),
                            auth_reference: AuthReference::new(reference)?,
                        })
                    })
                    .transpose()?;
                if outbox_accounts.is_empty() && global_route.is_none() {
                    None
                } else {
                    log::info!(
                        "outbox worker: {} account(s), global fallback: {}, polling every 30s",
                        outbox_accounts.len(),
                        global_route.is_some()
                    );
                    Some(start_outbox_worker_with_global(
                        Arc::clone(&service),
                        outbox_accounts,
                        global_route,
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
    let syncable_accounts = account_configs
        .iter()
        .filter(|configured| configured.lifecycle.synchronizes())
        .map(|configured| configured.name.clone())
        .collect::<Vec<_>>();
    let attention = Arc::new(AuthAttention::new(
        Arc::clone(&database),
        config.clone(),
        Arc::clone(&credentials),
    ));
    let sync_scheduler = start_sync_scheduler(
        Arc::clone(&service),
        Arc::clone(&sessions),
        Arc::clone(&credentials),
        config.polling_interval,
        config.full_reconciliation_interval,
        &syncable_accounts,
        Arc::clone(&attention),
    )
    .await?;
    let local_user = std::env::var("IMAPCACHEPROXY_LOCAL_USER")
        .or_else(|_| std::env::var("IMAPCACHEPROXY_LOCAL_USERNAME"))
        .ok()
        .filter(|user| !user.trim().is_empty())
        .or_else(|| config.local_user.clone())
        .unwrap_or_else(|| "local".to_string());
    let allowed_ids = account_configs
        .iter()
        .filter(|configured| match configured.lifecycle {
            AccountLifecycle::Active => true,
            AccountLifecycle::CachedOnly => {
                config.cached_only_serving && configured.cached_only_serving
            }
            AccountLifecycle::PendingAuth | AccountLifecycle::Disabled => false,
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
    let smtp_routes = account_configs
        .iter()
        .filter_map(|configured| {
            let smtp = configured.smtp.as_ref()?;
            let (_, account_id) = account_ids
                .iter()
                .find(|(name, _)| name == &configured.name)?;
            let identity = imapcacheproxy::config::parse_smtp_mailbox(&smtp.from).ok()?;
            Some(SmtpRoute {
                account: *account_id,
                outbox_name: format!("{}/Outbox", configured.name),
                identity,
            })
        })
        .collect::<Vec<_>>();
    let smtp_fallback_route = config
        .smtp_fallback
        .as_ref()
        .filter(|fallback| fallback.enabled)
        .map(|fallback| {
            Ok::<SmtpFallbackRoute, anyhow::Error>(SmtpFallbackRoute {
                envelope_from: imapcacheproxy::config::parse_smtp_mailbox(&fallback.smtp.from)?,
            })
        })
        .transpose()?;
    let smtp_listener = if config.smtp_listener.enabled {
        let notifications = Arc::new(NotificationService::desktop(Duration::ZERO));
        Some(
            bind_smtp_listener(
                config.smtp_listener.clone(),
                Arc::clone(&service),
                auth.clone(),
                smtp_routes,
                smtp_fallback_route,
                notifications,
            )
            .await
            .context("failed to start SMTP submission listener")?,
        )
    } else {
        None
    };
    if let Some(listener) = &smtp_listener {
        println!(
            "imapcacheproxy: SMTP submission listener ready at {}",
            listener.local_addr
        );
        log::info!("SMTP submission listener: {}", listener.local_addr);
    }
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
                reload_source: config.reload_source.clone(),
                reload_source_is_config: config.reload_source_is_config,
                cached_only_serving_allowed: config.cached_only_serving,
                credentials: Arc::clone(&credentials),
                credential_store: Arc::clone(&credential_store),
                sessions: Arc::clone(&sessions),
                tls: Arc::clone(&tls),
                password_vault: Arc::clone(&password_vault)
                    as Arc<dyn imapcacheproxy::keyring::PasswordVault>,
                attention: Some(Arc::clone(&attention)),
                secret_memory_ttl: config.secret_memory_ttl,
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
    let server = imapcacheproxy::server::bind_with_sync_demand(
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
        Some(Arc::clone(&attention)),
        sync_scheduler
            .as_ref()
            .map(|runtime| Arc::clone(&runtime.scheduler)),
    )
    .await
    .context("failed to start local IMAP listener")?;

    println!(
        "imapcacheproxy: local IMAP listener ready at {} (user: {})",
        server.local_addr, local_user
    );
    log::info!("local IMAP listener: {}", server.local_addr);
    let missing_credentials = report_missing_credentials(
        &database,
        &account_configs,
        &credential_store,
        password_vault.as_ref(),
    )
    .await;
    if mode == RunMode::Full {
        attention.startup_notice(&server.local_addr.to_string());
        for account in missing_credentials {
            attention.authentication_required(&account).await;
        }
    }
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
    if let Some(listener) = &smtp_listener {
        listener.request_shutdown();
    }
    if let Some(task) = policy_reload {
        task.abort();
    }
    if let Some(task) = credential_reaper {
        task.abort();
    }
    database.close().await.context("failed to close database")?;
    log::info!("shutdown complete");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_table_uses_hyphenated_names_and_friendly_values() {
        let policy = serde_json::json!({
            "headers_recent_days": 365,
            "download_recent_days": 30,
            "download_on_demand": true,
            "interactive_priority": false,
            "interactive_max_wait_seconds": 20,
            "interactive_max_bytes": null,
            "interactive_reserve_connections": 1,
            "content_retention_days": null,
            "storage_limit_bytes": 4096,
            "local_move_policy": "reject"
        });
        let table = policy_table_lines(&policy, "").join("\n");
        assert!(table.contains("headers-recent-days"), "{table}");
        assert_eq!(
            format_policy_value("headers_recent_days", &serde_json::json!(0)),
            "all messages"
        );
        assert!(table.contains("365 days"), "{table}");
        assert!(table.contains("interactive-priority"), "{table}");
        assert!(table.contains("no"), "{table}");
        assert!(table.contains("4 KiB"), "{table}");
        assert!(!table.contains('{'), "{table}");
        assert!(!table.contains("headers_recent_days"), "{table}");
    }

    #[test]
    fn policy_table_skips_fields_not_present_in_account_policy() {
        let policy = serde_json::json!({
            "headers_recent_days": 365,
            "download_recent_days": 30
        });
        let table = policy_table_lines(&policy, "  ").join("\n");
        assert!(!table.contains("secret-ttl"), "{table}");
        assert!(table.lines().all(|line| line.starts_with("  ")), "{table}");
    }
}
