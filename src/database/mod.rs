//! Metadata database boundary.
//!
//! SeaORM is used so the schema and repository layer can target SQLite first
//! and add PostgreSQL or MySQL drivers without redesigning the domain model.

mod accounts;
mod content_state;
pub mod entities;
mod events;
mod eviction;
mod global_outbox;
mod health;
mod mailboxes;
mod messages;
pub mod migrations;
mod operations;
#[cfg(test)]
mod operations_tests;
mod outbox;
mod recovery;
mod search;
mod sync_state;
mod usage;

use std::path::Path;
use std::time::Duration;

use sea_orm::{ConnectOptions, Database as SeaDatabase, DatabaseConnection};
use sea_orm_migration::MigratorTrait;

use crate::error::{Error, Result};
pub use events::SyncEvent;
pub use global_outbox::GlobalOutboxMessage;
pub use health::{AccountHealth, HealthReport, HealthTotals};
pub use operations::{MailboxOperation, PendingBodyDownload};
pub use outbox::OutboxMessage;
pub use sync_state::{MailboxSyncCheckpoint, MailboxSyncCursor};

const SQLITE_MAX_CONNECTIONS: u32 = 5;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 60_000;

/// Database drivers the project intends to support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseDriver {
    Sqlite,
    Postgres,
    MySql,
}

impl DatabaseDriver {
    pub const fn as_str(self) -> &'static str {
        match self {
            DatabaseDriver::Sqlite => "sqlite",
            DatabaseDriver::Postgres => "postgres",
            DatabaseDriver::MySql => "mysql",
        }
    }
}

/// Database connection configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseConfig {
    pub driver: DatabaseDriver,
    pub url: String,
    pub max_connections: u32,
    pub min_connections: u32,
    pub connect_timeout: Duration,
}

impl DatabaseConfig {
    /// Build a SQLite configuration for a filesystem path.
    pub fn sqlite(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if path.as_os_str().is_empty() {
            return Err(Error::Config("database path must not be empty".to_string()));
        }
        Ok(Self {
            driver: DatabaseDriver::Sqlite,
            url: format!("sqlite://{}?mode=rwc", path.display()),
            max_connections: SQLITE_MAX_CONNECTIONS,
            min_connections: 1,
            connect_timeout: Duration::from_secs(30),
        })
    }

    /// Build a configuration from a database URL.
    ///
    /// PostgreSQL and MySQL URLs are recognized but not enabled yet; enabling
    /// them is a feature-flag and testing task in a later milestone.
    pub fn from_url(url: impl Into<String>, max_connections: u32) -> Result<Self> {
        let url = url.into();
        let driver = if url.starts_with("sqlite:") {
            DatabaseDriver::Sqlite
        } else if url.starts_with("postgres:") || url.starts_with("postgresql:") {
            DatabaseDriver::Postgres
        } else if url.starts_with("mysql:") || url.starts_with("mariadb:") {
            DatabaseDriver::MySql
        } else {
            return Err(Error::Config(format!(
                "unsupported database URL scheme: {url}"
            )));
        };

        if driver != DatabaseDriver::Sqlite {
            return Err(Error::Unsupported(format!(
                "{} support is not enabled yet; SQLite is the current default",
                driver.as_str()
            )));
        }

        let config = Self {
            driver,
            url,
            max_connections,
            min_connections: 1,
            connect_timeout: Duration::from_secs(30),
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if self.url.trim().is_empty() {
            return Err(Error::Config("database URL must not be empty".to_string()));
        }
        if self.max_connections == 0 {
            return Err(Error::Config(
                "database max_connections must be greater than zero".to_string(),
            ));
        }
        if self.min_connections > self.max_connections {
            return Err(Error::Config(
                "database min_connections must not exceed max_connections".to_string(),
            ));
        }
        if self.connect_timeout.is_zero() {
            return Err(Error::Config(
                "database connect_timeout must be greater than zero".to_string(),
            ));
        }
        let prefix_matches = match self.driver {
            DatabaseDriver::Sqlite => self.url.starts_with("sqlite:"),
            DatabaseDriver::Postgres => {
                self.url.starts_with("postgres:") || self.url.starts_with("postgresql:")
            }
            DatabaseDriver::MySql => {
                self.url.starts_with("mysql:") || self.url.starts_with("mariadb:")
            }
        };
        if !prefix_matches {
            return Err(Error::Config(format!(
                "database URL does not match driver {}",
                self.driver.as_str()
            )));
        }
        Ok(())
    }
}

/// Open metadata database handle.
#[derive(Debug, Clone)]
pub struct Database {
    connection: DatabaseConnection,
    event_append_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
}

impl Database {
    /// Open the configured database.
    pub async fn connect(config: &DatabaseConfig) -> Result<Self> {
        config.validate()?;

        let mut options = ConnectOptions::new(config.url.clone());
        options
            .max_connections(config.max_connections)
            .min_connections(config.min_connections)
            .connect_timeout(config.connect_timeout)
            .sqlx_logging(false);

        if config.driver == DatabaseDriver::Sqlite {
            options.map_sqlx_sqlite_opts(|opts| {
                opts.pragma("journal_mode", "WAL")
                    .pragma("foreign_keys", "ON")
                    .pragma("busy_timeout", SQLITE_BUSY_TIMEOUT_MS.to_string())
            });
        }

        let connection = SeaDatabase::connect(options).await.map_err(db_error)?;
        Ok(Self {
            connection,
            event_append_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    /// Access the underlying SeaORM connection.
    pub fn connection(&self) -> &DatabaseConnection {
        &self.connection
    }

    /// Apply pending migrations.
    pub async fn run_migrations(&self) -> Result<()> {
        migrations::Migrator::up(&self.connection, None)
            .await
            .map_err(db_error)
    }

    /// Verify that the database is reachable.
    pub async fn health_check(&self) -> Result<()> {
        self.connection.ping().await.map_err(db_error)
    }

    /// Close the connection pool.
    pub async fn close(&self) -> Result<()> {
        self.connection.clone().close().await.map_err(db_error)
    }
}

pub(crate) fn db_error(error: sea_orm::DbErr) -> Error {
    Error::Database(error.to_string())
}

pub(crate) fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Restrict a SQLite database file to its owner on Unix.
#[cfg(unix)]
pub fn restrict_sqlite_file_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty() && *parent != Path::new("."))
    {
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).map_err(
            |error| {
                Error::Database(format!(
                    "set database directory permissions {}: {error}",
                    parent.display()
                ))
            },
        )?;
    }
    match std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Database(format!(
            "set database permissions {}: {error}",
            path.display()
        ))),
    }
}

/// Restrict a SQLite database file to its owner on Unix.
#[cfg(not(unix))]
pub fn restrict_sqlite_file_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod schema_tests;
#[cfg(test)]
mod search_tests;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use sea_orm_migration::SchemaManager;

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-db-test-{}-{}",
                std::process::id(),
                nonce
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    async fn open(dir: &TestDir) -> Database {
        let config = DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
        Database::connect(&config).await.unwrap()
    }

    #[test]
    fn sqlite_config_rejects_empty_path() {
        assert!(DatabaseConfig::sqlite("").is_err());
    }

    #[test]
    fn from_url_rejects_unknown_scheme() {
        assert!(DatabaseConfig::from_url("oracle://example", 5).is_err());
    }

    #[test]
    fn from_url_defers_postgres_and_mysql() {
        assert!(matches!(
            DatabaseConfig::from_url("postgres://localhost/db", 5),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            DatabaseConfig::from_url("mysql://localhost/db", 5),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn config_rejects_invalid_pool_settings() {
        let mut config = DatabaseConfig::sqlite("metadata.db").unwrap();
        config.max_connections = 0;
        assert!(config.validate().is_err());

        let mut config = DatabaseConfig::sqlite("metadata.db").unwrap();
        config.min_connections = config.max_connections + 1;
        assert!(config.validate().is_err());
    }

    #[tokio::test]
    async fn sqlite_database_opens_and_migrates() {
        let dir = TestDir::new();
        let database = open(&dir).await;

        database.health_check().await.unwrap();
        database.run_migrations().await.unwrap();

        let manager = SchemaManager::new(database.connection());
        assert!(manager.has_table("app_metadata").await.unwrap());
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn uidvalidity_change_removes_previous_generation() {
        use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
        use crate::mailbox::{AccountId, Flags, MailboxAttributes};
        use crate::upstream::{RemoteMailbox, RemoteMessageMetadata};

        let dir = TestDir::new();
        let database = open(&dir).await;
        database.run_migrations().await.unwrap();
        let stored = database
            .sync_accounts(&[AccountConfig {
                name: "work".to_string(),
                upstream: UpstreamConfig {
                    host: "127.0.0.1".to_string(),
                    port: 1,
                    security: SecurityMode::Plaintext,
                    username: "alice".to_string(),
                },
                auth_reference: "test".to_string(),
                allow_plaintext: true,
                ..AccountConfig::default()
            }])
            .await
            .unwrap();
        let account = AccountId::new(stored[0].id as u64);
        let mailbox = database
            .upsert_mailbox(
                account,
                &RemoteMailbox {
                    remote_name: "INBOX".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: MailboxAttributes::default(),
                    uidvalidity: Some(1),
                    uidnext: Some(8),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap();
        database
            .upsert_message_metadata(
                &mailbox,
                &RemoteMessageMetadata {
                    uid: 7,
                    flags: Flags::default(),
                    internal_date: None,
                    size: 0,
                    envelope: None,
                    headers: None,
                    mime: None,
                },
            )
            .await
            .unwrap();
        assert!(database
            .find_message_in_mailbox(&mailbox, 1, 7)
            .await
            .unwrap()
            .is_some());

        let reset = database
            .upsert_mailbox(
                account,
                &RemoteMailbox {
                    remote_name: "INBOX".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: MailboxAttributes::default(),
                    uidvalidity: Some(2),
                    uidnext: Some(1),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap();
        assert!(database
            .find_message_in_mailbox(&reset, 1, 7)
            .await
            .unwrap()
            .is_none());
        assert!(database
            .list_message_uids(&reset, 2)
            .await
            .unwrap()
            .is_empty());
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn missing_examine_state_preserves_existing_mailbox_generation() {
        use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
        use crate::mailbox::{AccountId, MailboxAttributes};
        use crate::upstream::RemoteMailbox;

        let dir = TestDir::new();
        let database = open(&dir).await;
        database.run_migrations().await.unwrap();
        let stored = database
            .sync_accounts(&[AccountConfig {
                name: "work".to_string(),
                upstream: UpstreamConfig {
                    host: "127.0.0.1".to_string(),
                    port: 1,
                    security: SecurityMode::Plaintext,
                    username: "alice".to_string(),
                },
                auth_reference: "test".to_string(),
                allow_plaintext: true,
                ..AccountConfig::default()
            }])
            .await
            .unwrap();
        let account = AccountId::new(stored[0].id as u64);
        let mailbox = database
            .upsert_mailbox(
                account,
                &RemoteMailbox {
                    remote_name: "Sent Items".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: MailboxAttributes::default(),
                    uidvalidity: Some(7),
                    uidnext: Some(42),
                    highest_modseq: Some(99),
                },
            )
            .await
            .unwrap();

        let after_failed_examine = database
            .upsert_mailbox(
                account,
                &RemoteMailbox {
                    remote_name: "Sent Items".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: MailboxAttributes::default(),
                    uidvalidity: None,
                    uidnext: None,
                    highest_modseq: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(after_failed_examine.id, mailbox.id);
        assert_eq!(after_failed_examine.uidvalidity, Some(7));
        assert_eq!(after_failed_examine.uidnext, Some(42));
        assert_eq!(after_failed_examine.highest_modseq, Some(99));
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn rolled_back_transaction_leaves_no_rows() {
        use sea_orm::{ActiveModelTrait, Set, TransactionTrait};

        let dir = TestDir::new();
        let database = open(&dir).await;
        database.run_migrations().await.unwrap();
        let transaction = database.connection().begin().await.unwrap();
        entities::account::ActiveModel {
            uuid: Set(uuid::Uuid::new_v4().simple().to_string()),
            local_name: Set("rollback".to_string()),
            upstream_host: Set("imap.example.com".to_string()),
            upstream_port: Set(993),
            username: Set("user@example.com".to_string()),
            auth_reference: Set("rollback-credentials".to_string()),
            tls_mode: Set("implicit".to_string()),
            tls_server_name: Set(None),
            allow_plaintext: Set(false),
            connection_limit: Set(1),
            backoff_seconds: Set(30),
            status: Set("unknown".to_string()),
            created_at: Set(0),
            updated_at: Set(0),
            ..Default::default()
        }
        .insert(&transaction)
        .await
        .unwrap();
        transaction.rollback().await.unwrap();

        assert!(database.list_accounts().await.unwrap().is_empty());
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn migrations_are_idempotent() {
        let dir = TestDir::new();
        let database = open(&dir).await;
        database.run_migrations().await.unwrap();
        database.run_migrations().await.unwrap();
        database.close().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sqlite_database_file_is_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TestDir::new();
        let path = dir.0.join("metadata.db");
        let config = DatabaseConfig::sqlite(&path).unwrap();
        let database = Database::connect(&config).await.unwrap();
        database.run_migrations().await.unwrap();
        restrict_sqlite_file_permissions(&path).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dir_mode = fs::metadata(&dir.0).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn migrated_database_survives_reopen() {
        let dir = TestDir::new();
        let path = dir.0.join("metadata.db");

        {
            let config = DatabaseConfig::sqlite(&path).unwrap();
            let database = Database::connect(&config).await.unwrap();
            database.run_migrations().await.unwrap();
            database.close().await.unwrap();
        }

        let config = DatabaseConfig::sqlite(&path).unwrap();
        let database = Database::connect(&config).await.unwrap();
        database.health_check().await.unwrap();
        let manager = SchemaManager::new(database.connection());
        assert!(manager.has_table("app_metadata").await.unwrap());
        database.close().await.unwrap();
    }
}
