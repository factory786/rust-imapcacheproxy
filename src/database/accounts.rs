use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::config::AccountConfig;
use crate::error::{Error, Result};
use crate::mailbox::{Account, AccountId, AccountStatus, AuthReference, TlsConfig, TlsMode};

use super::entities::account;
use super::{db_error, now_epoch, Database};

impl Database {
    /// Insert or update configured accounts, preserving runtime status.
    pub async fn sync_accounts(&self, accounts: &[AccountConfig]) -> Result<Vec<account::Model>> {
        let mut stored = Vec::with_capacity(accounts.len());
        for config in accounts {
            let existing = account::Entity::find()
                .filter(account::Column::LocalName.eq(&config.name))
                .one(self.connection())
                .await
                .map_err(db_error)?;
            let model = if let Some(existing) = existing {
                let mut active: account::ActiveModel = existing.into();
                active.upstream_host = Set(config.upstream.host.clone());
                active.upstream_port = Set(i32::from(config.upstream.port));
                active.username = Set(config.upstream.username.clone());
                active.auth_reference = Set(config.auth_reference.clone());
                active.tls_mode = Set(config.upstream.security.as_str().to_string());
                active.tls_server_name = Set(config.tls_server_name.clone());
                active.allow_plaintext = Set(config.allow_plaintext);
                active.connection_limit = Set(i32::from(config.connection_limit));
                active.backoff_seconds = Set(config.backoff.as_secs() as i64);
                active.updated_at = Set(now_epoch());
                active.update(self.connection()).await.map_err(db_error)?
            } else {
                account::ActiveModel {
                    local_name: Set(config.name.clone()),
                    upstream_host: Set(config.upstream.host.clone()),
                    upstream_port: Set(i32::from(config.upstream.port)),
                    username: Set(config.upstream.username.clone()),
                    auth_reference: Set(config.auth_reference.clone()),
                    tls_mode: Set(config.upstream.security.as_str().to_string()),
                    tls_server_name: Set(config.tls_server_name.clone()),
                    allow_plaintext: Set(config.allow_plaintext),
                    connection_limit: Set(i32::from(config.connection_limit)),
                    backoff_seconds: Set(config.backoff.as_secs() as i64),
                    status: Set("unknown".to_string()),
                    created_at: Set(now_epoch()),
                    updated_at: Set(now_epoch()),
                    ..Default::default()
                }
                .insert(self.connection())
                .await
                .map_err(db_error)?
            };
            stored.push(model);
        }
        Ok(stored)
    }

    /// List configured accounts.
    pub async fn list_accounts(&self) -> Result<Vec<Account>> {
        let rows = account::Entity::find()
            .order_by_asc(account::Column::LocalName)
            .all(self.connection())
            .await
            .map_err(db_error)?;
        rows.into_iter().map(account_from_model).collect()
    }

    /// Load one account by local identifier.
    pub async fn find_account(&self, id: AccountId) -> Result<Account> {
        let database_id = i64::try_from(id.get())
            .map_err(|_| Error::InvalidData(format!("account id {} does not fit", id.get())))?;
        let model = account::Entity::find_by_id(database_id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("account {id}")))?;
        account_from_model(model)
    }

    /// Update the runtime status of an account.
    pub async fn set_account_status(&self, id: AccountId, status: AccountStatus) -> Result<()> {
        let database_id = i64::try_from(id.get())
            .map_err(|_| Error::InvalidData(format!("account id {} does not fit", id.get())))?;
        let model = account::Entity::find_by_id(database_id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("account {id}")))?;
        let mut active: account::ActiveModel = model.into();
        active.status = Set(status_name(status).to_string());
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }
}

fn account_from_model(model: account::Model) -> Result<Account> {
    Ok(Account {
        id: AccountId::new(
            u64::try_from(model.id)
                .map_err(|_| Error::Database(format!("invalid account id {}", model.id)))?,
        ),
        name: model.local_name,
        upstream_host: model.upstream_host,
        upstream_port: u16::try_from(model.upstream_port).map_err(|_| {
            Error::Database(format!("invalid upstream port {}", model.upstream_port))
        })?,
        username: model.username,
        auth: AuthReference::new(model.auth_reference)?,
        tls: TlsConfig {
            mode: parse_tls_mode(&model.tls_mode),
            server_name: model.tls_server_name,
            allow_plaintext: model.allow_plaintext,
        },
        status: parse_account_status(&model.status),
        connection_limit: u16::try_from(model.connection_limit).map_err(|_| {
            Error::Database(format!(
                "invalid account connection limit {}",
                model.connection_limit
            ))
        })?,
        backoff: std::time::Duration::from_secs(u64::try_from(model.backoff_seconds).map_err(
            |_| Error::Database(format!("invalid account backoff {}", model.backoff_seconds)),
        )?),
    })
}

fn parse_tls_mode(value: &str) -> TlsMode {
    match value {
        "implicit" => TlsMode::Implicit,
        "plaintext" => TlsMode::Plaintext,
        _ => TlsMode::StartTls,
    }
}

fn parse_account_status(value: &str) -> AccountStatus {
    match value {
        "active" => AccountStatus::Active,
        "disabled" => AccountStatus::Disabled,
        "authentication_failed" => AccountStatus::AuthenticationFailed,
        "unreachable" => AccountStatus::Unreachable,
        _ => AccountStatus::Unknown,
    }
}

fn status_name(status: AccountStatus) -> &'static str {
    match status {
        AccountStatus::Unknown => "unknown",
        AccountStatus::Active => "active",
        AccountStatus::Disabled => "disabled",
        AccountStatus::AuthenticationFailed => "authentication_failed",
        AccountStatus::Unreachable => "unreachable",
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use sea_orm::EntityTrait;

    use crate::config::{SecurityMode, UpstreamConfig};

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-accounts-db-{}-{}",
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

    fn account(name: &str, host: &str) -> AccountConfig {
        AccountConfig {
            name: name.to_string(),
            upstream: UpstreamConfig {
                host: host.to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: format!("{name}@example.com"),
            },
            auth_reference: format!("{name}-credentials"),
            ..AccountConfig::default()
        }
    }

    async fn database(dir: &TestDir) -> Database {
        let config = super::super::DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
        let database = Database::connect(&config).await.unwrap();
        database.run_migrations().await.unwrap();
        database
    }

    #[tokio::test]
    async fn sync_accounts_inserts_and_updates_without_duplicates() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let accounts = vec![
            account("work", "imap.work.example"),
            account("personal", "imap.personal.example"),
        ];

        let stored = database.sync_accounts(&accounts).await.unwrap();
        assert_eq!(stored.len(), 2);

        let mut changed = accounts.clone();
        changed[0].upstream.host = "imap.new.example".to_string();
        database.sync_accounts(&changed).await.unwrap();

        let rows = account::Entity::find()
            .all(database.connection())
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        let work = rows.iter().find(|row| row.local_name == "work").unwrap();
        assert_eq!(work.upstream_host, "imap.new.example");
        assert_eq!(work.status, "unknown");
        assert_eq!(work.connection_limit, 1);
        assert_eq!(work.backoff_seconds, 30);
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn runtime_settings_and_status_are_persisted() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let mut config = account("work", "imap.work.example");
        config.connection_limit = 3;
        config.backoff = std::time::Duration::from_secs(45);
        let stored = database.sync_accounts(&[config]).await.unwrap();
        let account_id = AccountId::new(stored[0].id as u64);

        let loaded = database.find_account(account_id).await.unwrap();
        assert_eq!(loaded.connection_limit, 3);
        assert_eq!(loaded.backoff, std::time::Duration::from_secs(45));
        assert_eq!(loaded.status, AccountStatus::Unknown);

        database
            .set_account_status(account_id, AccountStatus::AuthenticationFailed)
            .await
            .unwrap();
        let loaded = database.find_account(account_id).await.unwrap();
        assert_eq!(loaded.status, AccountStatus::AuthenticationFailed);
        database.close().await.unwrap();
    }
}
