use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};
use imapcacheproxy::config::{Config, RetentionConfig, SecurityMode, UpstreamConfig};
use imapcacheproxy::database::{Database, DatabaseConfig};
use imapcacheproxy::storage::{
    evict_content, measure_storage, recover_storage, FilesystemMessageStore, RetentionPolicy,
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

    /// Upstream IMAP host.
    #[arg(long)]
    upstream_host: String,

    /// Upstream IMAP port.
    #[arg(long, default_value_t = 993)]
    upstream_port: u16,

    /// Upstream transport security.
    #[arg(long, value_enum, default_value_t = SecurityModeArg::Tls)]
    security: SecurityModeArg,

    /// Upstream IMAP username.
    #[arg(long)]
    username: String,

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
}

impl Cli {
    fn into_config(self) -> Config {
        Config {
            local_addr: self.local_addr,
            allow_external_listener: self.allow_external_listener,
            upstream: UpstreamConfig {
                host: self.upstream_host,
                port: self.upstream_port,
                security: self.security.into(),
                username: self.username,
            },
            database_path: self.database_path,
            storage_path: self.storage_path,
            retention: RetentionConfig {
                content_retention: self
                    .content_retention_days
                    .map(|days| Duration::from_secs(days.saturating_mul(86_400))),
                storage_limit_bytes: self.storage_limit_bytes,
            },
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let config = Cli::parse().into_config();
    config.validate().context("invalid configuration")?;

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

    let store = FilesystemMessageStore::open(&config.storage_path)
        .context("failed to prepare message storage")?;
    let recovery = recover_storage(&store, &database)
        .await
        .context("storage recovery failed")?;
    let policy = RetentionPolicy {
        content_retention: config.retention.content_retention,
        storage_limit_bytes: config.retention.storage_limit_bytes,
    };
    let eviction = evict_content(&store, &database, &policy)
        .await
        .context("storage eviction failed")?;
    let usage = measure_storage(&store, &database, &database)
        .await
        .context("storage usage measurement failed")?;

    log::info!("local listener: {}", config.local_addr);
    log::info!(
        "upstream: {}:{} (security: {:?})",
        config.upstream.host,
        config.upstream.port,
        config.upstream.security
    );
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

    println!(
        "imapcacheproxy: configuration valid; metadata database and message storage are ready."
    );
    println!(
        "Runtime subsystems (front-facing IMAP server and synchronization engine) \
         are not implemented yet."
    );

    database
        .close()
        .await
        .context("failed to close metadata database")?;
    Ok(())
}
