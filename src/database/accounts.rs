use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::config::AccountConfig;
use crate::error::Result;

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
        database.close().await.unwrap();
    }
}
