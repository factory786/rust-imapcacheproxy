use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};
use imapcacheproxy::config::{Config, SecurityMode, UpstreamConfig};
use imapcacheproxy::storage::FilesystemMessageStore;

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
        }
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let config = Cli::parse().into_config();
    config.validate().context("invalid configuration")?;

    FilesystemMessageStore::open(&config.storage_path)
        .context("failed to prepare message storage")?;

    log::info!("local listener: {}", config.local_addr);
    log::info!(
        "upstream: {}:{} (security: {:?})",
        config.upstream.host,
        config.upstream.port,
        config.upstream.security
    );
    log::info!("database: {}", config.database_path.display());
    log::info!("message storage: {}", config.storage_path.display());

    println!("imapcacheproxy: configuration valid; message storage is ready.");
    println!(
        "Runtime subsystems (front-facing IMAP server, metadata database, \
         synchronization engine) are not implemented yet."
    );
    Ok(())
}
