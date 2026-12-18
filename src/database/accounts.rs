use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, Set,
};
use serde::{Deserialize, Serialize};

use crate::config::{
    AccountConfig, AccountLifecycle, AccountRetentionConfig, LocalDestinationMovePolicy,
    MailboxPolicyConfig, SecurityMode, SmtpConfig, SyncPolicyConfig, UpstreamConfig,
};
use crate::error::{Error, Result};
use crate::mailbox::{Account, AccountId, AccountStatus, AuthReference, TlsConfig, TlsMode};

use super::entities::account;
use super::{db_error, now_epoch, Database};

/// Authentication metadata safe to print.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountAuthRecord {
    pub name: String,
    pub uuid: String,
    pub lifecycle: String,
    pub method: String,
    pub state: String,
    pub has_secret: bool,
}

impl Database {
    /// Insert or update account definitions, preserving runtime status.
    pub async fn sync_accounts(&self, accounts: &[AccountConfig]) -> Result<Vec<account::Model>> {
        self.upsert_accounts(accounts, false).await
    }

    /// Import account definitions, allowing remote-tuple reattachment when the
    /// local name and UUID do not match an existing row.
    pub async fn import_accounts(&self, accounts: &[AccountConfig]) -> Result<Vec<account::Model>> {
        self.upsert_accounts(accounts, true).await
    }

    async fn upsert_accounts(
        &self,
        accounts: &[AccountConfig],
        allow_remote_match: bool,
    ) -> Result<Vec<account::Model>> {
        let mut stored = Vec::with_capacity(accounts.len());
        for config in accounts {
            config.validate()?;
            let existing = self
                .find_account_row_for_sync(config, allow_remote_match)
                .await?;
            let uuid = existing
                .as_ref()
                .map(|row| row.uuid.clone())
                .filter(|value| !value.is_empty())
                .or_else(|| (!config.uuid.is_empty()).then(|| config.uuid.clone()))
                .unwrap_or_else(new_account_uuid);
            let settings = StoredSettings::from_config(config);
            let settings_json = serde_json::to_string(&settings)
                .map_err(|error| Error::Database(format!("serialize account settings: {error}")))?;
            let local_users = serde_json::to_string(&config.local_users).map_err(|error| {
                Error::Database(format!("serialize account local users: {error}"))
            })?;
            let model = if let Some(existing) = existing {
                let mut active: account::ActiveModel = existing.into();
                active.uuid = Set(uuid);
                active.local_name = Set(config.name.clone());
                active.upstream_host = Set(config.upstream.host.clone());
                active.upstream_port = Set(i32::from(config.upstream.port));
                active.username = Set(config.upstream.username.clone());
                active.auth_reference = Set(config.auth_reference.clone());
                active.tls_mode = Set(config.upstream.security.as_str().to_string());
                active.tls_server_name = Set(config.tls_server_name.clone());
                active.allow_plaintext = Set(config.allow_plaintext);
                active.connection_limit = Set(i32::from(config.connection_limit));
                active.backoff_seconds = Set(config.backoff.as_secs() as i64);
                active.lifecycle = Set(config.lifecycle.as_str().to_string());
                active.local_users = Set(local_users);
                active.cached_only_serving = Set(config.cached_only_serving);
                active.settings_json = Set(settings_json);
                active.updated_at = Set(now_epoch());
                active.update(self.connection()).await.map_err(db_error)?
            } else {
                account::ActiveModel {
                    uuid: Set(uuid),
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
                    lifecycle: Set(config.lifecycle.as_str().to_string()),
                    local_users: Set(local_users),
                    cached_only_serving: Set(config.cached_only_serving),
                    settings_json: Set(settings_json),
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

    async fn find_account_row_for_sync(
        &self,
        config: &AccountConfig,
        allow_remote_match: bool,
    ) -> Result<Option<account::Model>> {
        if !config.uuid.is_empty() {
            if let Some(row) = account::Entity::find()
                .filter(account::Column::Uuid.eq(&config.uuid))
                .one(self.connection())
                .await
                .map_err(db_error)?
            {
                return Ok(Some(row));
            }
        }
        if let Some(row) = account::Entity::find()
            .filter(account::Column::LocalName.eq(&config.name))
            .one(self.connection())
            .await
            .map_err(db_error)?
        {
            return Ok(Some(row));
        }
        if allow_remote_match {
            return account::Entity::find()
                .filter(account::Column::UpstreamHost.eq(&config.upstream.host))
                .filter(account::Column::UpstreamPort.eq(i32::from(config.upstream.port)))
                .filter(account::Column::Username.eq(&config.upstream.username))
                .one(self.connection())
                .await
                .map_err(db_error);
        }
        Ok(None)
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

    /// List stored account rows, including lifecycle and local access metadata.
    pub async fn list_account_models(&self) -> Result<Vec<account::Model>> {
        account::Entity::find()
            .order_by_asc(account::Column::LocalName)
            .all(self.connection())
            .await
            .map_err(db_error)
    }

    /// Reconstruct importable account definitions from stored rows.
    pub async fn account_configs(&self) -> Result<Vec<AccountConfig>> {
        self.list_account_models()
            .await?
            .into_iter()
            .map(account_config_from_model)
            .collect()
    }

    /// List account authentication records without secret material.
    pub async fn list_account_auth(&self) -> Result<Vec<AccountAuthRecord>> {
        let rows = self
            .connection()
            .query_all_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Sqlite,
                "SELECT a.local_name, a.uuid, a.lifecycle,
                        COALESCE(aa.auth_method, 'password') AS auth_method,
                        COALESCE(aa.auth_state, 'pending') AS auth_state,
                        EXISTS(SELECT 1 FROM vault_credentials vc
                               WHERE vc.account_uuid = a.uuid) AS has_secret
                 FROM accounts a
                 LEFT JOIN account_auth aa ON aa.account_uuid = a.uuid
                 ORDER BY a.local_name",
            ))
            .await
            .map_err(db_error)?;
        rows.into_iter()
            .map(|row| {
                Ok(AccountAuthRecord {
                    name: row.try_get("", "local_name").map_err(|error| {
                        Error::Database(format!("decode account name: {error}"))
                    })?,
                    uuid: row.try_get("", "uuid").map_err(|error| {
                        Error::Database(format!("decode account UUID: {error}"))
                    })?,
                    lifecycle: row
                        .try_get("", "lifecycle")
                        .map_err(|error| Error::Database(format!("decode lifecycle: {error}")))?,
                    method: row
                        .try_get("", "auth_method")
                        .map_err(|error| Error::Database(format!("decode auth method: {error}")))?,
                    state: row
                        .try_get("", "auth_state")
                        .map_err(|error| Error::Database(format!("decode auth state: {error}")))?,
                    has_secret: row
                        .try_get::<i64>("", "has_secret")
                        .map(|value| value != 0)
                        .map_err(|error| {
                            Error::Database(format!("decode secret state: {error}"))
                        })?,
                })
            })
            .collect()
    }

    /// Mark every account as locked when the vault locks.
    pub async fn mark_all_account_auth_locked(&self) -> Result<()> {
        self.connection()
            .execute_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Sqlite,
                "INSERT INTO account_auth (account_uuid, auth_method, auth_state, updated_at)
                 SELECT uuid, 'password', 'locked', ? FROM accounts
                 WHERE true
                 ON CONFLICT(account_uuid) DO UPDATE SET
                   auth_state = 'locked',
                   updated_at = excluded.updated_at",
                vec![now_epoch().into()],
            ))
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Restore per-account states after the vault unlocks.
    pub async fn restore_account_auth_states(&self) -> Result<()> {
        self.connection()
            .execute_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Sqlite,
                "INSERT INTO account_auth (account_uuid, auth_method, auth_state, updated_at)
                 SELECT a.uuid, COALESCE(aa.auth_method, 'password'),
                        CASE
                          WHEN COALESCE(aa.auth_state, 'pending') IN ('expired', 'failed')
                            THEN aa.auth_state
                          WHEN COALESCE(aa.auth_method, 'password') = 'kerberos'
                            OR EXISTS(
                              SELECT 1 FROM vault_credentials vc
                              WHERE vc.account_uuid = a.uuid
                            )
                            THEN 'authenticated'
                          ELSE 'pending'
                        END,
                        ?
                 FROM accounts a
                 LEFT JOIN account_auth aa ON aa.account_uuid = a.uuid
                 WHERE true
                 ON CONFLICT(account_uuid) DO UPDATE SET
                   auth_state = excluded.auth_state,
                   updated_at = excluded.updated_at",
                vec![now_epoch().into()],
            ))
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Find one account row by its credential reference.
    pub async fn find_account_model_by_auth_reference(
        &self,
        auth_reference: &str,
    ) -> Result<Option<account::Model>> {
        account::Entity::find()
            .filter(account::Column::AuthReference.eq(auth_reference))
            .one(self.connection())
            .await
            .map_err(db_error)
    }

    /// Read one account's stored authentication method.
    pub async fn account_auth_method(&self, name: &str) -> Result<crate::vault::AuthMethod> {
        let row = self
            .connection()
            .query_one_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Sqlite,
                "SELECT COALESCE(aa.auth_method, 'password') AS auth_method
                 FROM accounts a
                 LEFT JOIN account_auth aa ON aa.account_uuid = a.uuid
                 WHERE a.local_name = ?",
                vec![name.into()],
            ))
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("account {name}")))?;
        let method: String = row
            .try_get("", "auth_method")
            .map_err(|error| Error::Database(format!("decode auth method: {error}")))?;
        method.parse()
    }

    /// Set an account's authentication method and state.
    pub async fn set_account_auth(
        &self,
        name: &str,
        method: crate::vault::AuthMethod,
        state: crate::vault::AuthState,
    ) -> Result<()> {
        let row = account::Entity::find()
            .filter(account::Column::LocalName.eq(name))
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("account {name}")))?;
        self.connection()
            .execute_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Sqlite,
                "INSERT INTO account_auth (account_uuid, auth_method, auth_state, updated_at)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(account_uuid) DO UPDATE SET
                   auth_method = excluded.auth_method,
                   auth_state = excluded.auth_state,
                   updated_at = excluded.updated_at",
                vec![
                    row.uuid.into(),
                    method.as_str().into(),
                    state.as_str().into(),
                    now_epoch().into(),
                ],
            ))
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Load one account definition by local name.
    pub async fn account_config_by_name(&self, name: &str) -> Result<AccountConfig> {
        let row = account::Entity::find()
            .filter(account::Column::LocalName.eq(name))
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("account {name}")))?;
        account_config_from_model(row)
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

    /// Change an account lifecycle state.
    pub async fn set_account_lifecycle(
        &self,
        name: &str,
        lifecycle: AccountLifecycle,
    ) -> Result<()> {
        let row = account::Entity::find()
            .filter(account::Column::LocalName.eq(name))
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("account {name}")))?;
        let mut active: account::ActiveModel = row.into();
        active.lifecycle = Set(lifecycle.as_str().to_string());
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// Set the per-account cached-only serving opt-in.
    pub async fn set_cached_only_serving(&self, name: &str, enabled: bool) -> Result<()> {
        let row = account::Entity::find()
            .filter(account::Column::LocalName.eq(name))
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("account {name}")))?;
        let mut active: account::ActiveModel = row.into();
        active.cached_only_serving = Set(enabled);
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// Delete an account and all dependent rows through cascading foreign keys.
    pub async fn purge_account(&self, name: &str) -> Result<()> {
        let result = account::Entity::delete_many()
            .filter(account::Column::LocalName.eq(name))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        if result.rows_affected == 0 {
            return Err(Error::NotFound(format!("account {name}")));
        }
        Ok(())
    }
}

fn new_account_uuid() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredSettings {
    #[serde(default)]
    sync_policy: StoredSyncPolicy,
    #[serde(default)]
    local_move_policy: String,
    #[serde(default)]
    retention_days: Option<u64>,
    #[serde(default)]
    mailbox_policies: Vec<StoredMailboxPolicy>,
    #[serde(default)]
    smtp: Option<StoredSmtp>,
}

impl StoredSettings {
    fn from_config(config: &AccountConfig) -> Self {
        Self {
            sync_policy: StoredSyncPolicy {
                download_recent_days: config.sync_policy.download_recent_days,
                download_on_demand: config.sync_policy.download_on_demand,
            },
            local_move_policy: config.local_move_policy.as_str().to_string(),
            retention_days: config.retention.content_retention_days,
            mailbox_policies: config
                .mailbox_policies
                .iter()
                .map(|mailbox| StoredMailboxPolicy {
                    name: mailbox.name.clone(),
                    download_recent_days: mailbox.download_recent_days,
                    download_on_demand: mailbox.download_on_demand,
                    content_retention_days: mailbox.content_retention_days,
                    storage_limit_bytes: mailbox.storage_limit_bytes,
                })
                .collect(),
            smtp: config.smtp.as_ref().map(|smtp| StoredSmtp {
                host: smtp.host.clone(),
                port: smtp.port,
                security: smtp.security.as_str().to_string(),
                username: smtp.username.clone(),
                auth_reference: smtp.auth_reference.clone(),
                from: smtp.from.clone(),
                tls_server_name: smtp.tls_server_name.clone(),
                allow_plaintext: smtp.allow_plaintext,
                max_attempts: smtp.max_attempts,
                retry_backoff_seconds: smtp.retry_backoff.as_secs(),
            }),
        }
    }

    fn into_config(
        self,
    ) -> (
        SyncPolicyConfig,
        LocalDestinationMovePolicy,
        AccountRetentionConfig,
        Vec<MailboxPolicyConfig>,
        Option<SmtpConfig>,
    ) {
        let sync_policy = SyncPolicyConfig {
            download_recent_days: self.sync_policy.download_recent_days,
            download_on_demand: self.sync_policy.download_on_demand,
        };
        let local_move_policy = self
            .local_move_policy
            .parse()
            .unwrap_or(LocalDestinationMovePolicy::Reject);
        let retention = AccountRetentionConfig {
            content_retention_days: self.retention_days,
        };
        let mailbox_policies = self
            .mailbox_policies
            .into_iter()
            .map(|mailbox| MailboxPolicyConfig {
                name: mailbox.name,
                download_recent_days: mailbox.download_recent_days,
                download_on_demand: mailbox.download_on_demand,
                content_retention_days: mailbox.content_retention_days,
                storage_limit_bytes: mailbox.storage_limit_bytes,
            })
            .collect();
        let smtp = self.smtp.map(|smtp| SmtpConfig {
            host: smtp.host,
            port: smtp.port,
            security: parse_security(&smtp.security),
            username: smtp.username,
            auth_reference: smtp.auth_reference,
            from: smtp.from,
            tls_server_name: smtp.tls_server_name,
            allow_plaintext: smtp.allow_plaintext,
            max_attempts: smtp.max_attempts,
            retry_backoff: std::time::Duration::from_secs(smtp.retry_backoff_seconds),
        });
        (
            sync_policy,
            local_move_policy,
            retention,
            mailbox_policies,
            smtp,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredSyncPolicy {
    download_recent_days: Option<u64>,
    download_on_demand: bool,
}

impl Default for StoredSyncPolicy {
    fn default() -> Self {
        Self {
            download_recent_days: None,
            download_on_demand: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredMailboxPolicy {
    name: String,
    download_recent_days: Option<u64>,
    download_on_demand: Option<bool>,
    content_retention_days: Option<u64>,
    storage_limit_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredSmtp {
    host: String,
    port: u16,
    security: String,
    username: String,
    auth_reference: String,
    from: String,
    tls_server_name: Option<String>,
    allow_plaintext: bool,
    max_attempts: u32,
    retry_backoff_seconds: u64,
}

fn account_config_from_model(model: account::Model) -> Result<AccountConfig> {
    let settings: StoredSettings = serde_json::from_str(&model.settings_json).unwrap_or_default();
    let (sync_policy, local_move_policy, retention, mailbox_policies, smtp) =
        settings.into_config();
    let local_users: Vec<String> = serde_json::from_str(&model.local_users).unwrap_or_default();
    Ok(AccountConfig {
        uuid: model.uuid,
        lifecycle: model.lifecycle.parse().unwrap_or(AccountLifecycle::Active),
        name: model.local_name,
        upstream: UpstreamConfig {
            host: model.upstream_host,
            port: u16::try_from(model.upstream_port).map_err(|_| {
                Error::Database(format!("invalid upstream port {}", model.upstream_port))
            })?,
            security: parse_security(&model.tls_mode),
            username: model.username,
        },
        auth_reference: model.auth_reference,
        tls_server_name: model.tls_server_name,
        allow_plaintext: model.allow_plaintext,
        connection_limit: u16::try_from(model.connection_limit).map_err(|_| {
            Error::Database(format!(
                "invalid account connection limit {}",
                model.connection_limit
            ))
        })?,
        backoff: std::time::Duration::from_secs(u64::try_from(model.backoff_seconds).map_err(
            |_| Error::Database(format!("invalid account backoff {}", model.backoff_seconds)),
        )?),
        local_users,
        cached_only_serving: model.cached_only_serving,
        sync_policy,
        local_move_policy,
        retention,
        mailbox_policies,
        smtp,
    })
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

fn parse_security(value: &str) -> SecurityMode {
    match value {
        "plaintext" => SecurityMode::Plaintext,
        "starttls" => SecurityMode::StartTls,
        _ => SecurityMode::Tls,
    }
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
        assert!(!stored[0].uuid.is_empty());
        assert_eq!(stored[0].lifecycle, "active");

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
        assert_eq!(work.uuid, stored[0].uuid);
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

    #[tokio::test]
    async fn lifecycle_and_purge_are_persisted() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let stored = database
            .sync_accounts(&[account("work", "imap.work.example")])
            .await
            .unwrap();
        database
            .set_account_lifecycle("work", AccountLifecycle::CachedOnly)
            .await
            .unwrap();
        let rows = database.list_account_models().await.unwrap();
        assert_eq!(rows[0].lifecycle, "cached_only");
        assert_eq!(rows[0].uuid, stored[0].uuid);

        database.purge_account("work").await.unwrap();
        assert!(database.list_account_models().await.unwrap().is_empty());
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_configs_round_trip_policy_and_local_users() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let mut config = account("work", "imap.work.example");
        config.local_users = vec!["alice".to_string()];
        config.cached_only_serving = true;
        config.sync_policy.download_recent_days = Some(14);
        config.local_move_policy = LocalDestinationMovePolicy::CopyOnly;
        config.retention.content_retention_days = Some(7);
        config.mailbox_policies.push(MailboxPolicyConfig {
            name: "INBOX".to_string(),
            download_recent_days: Some(2),
            download_on_demand: Some(false),
            content_retention_days: Some(1),
            storage_limit_bytes: Some(1024),
        });
        database.sync_accounts(&[config]).await.unwrap();

        let loaded = database.account_config_by_name("work").await.unwrap();
        assert_eq!(loaded.local_users, vec!["alice".to_string()]);
        assert!(loaded.cached_only_serving);
        assert_eq!(loaded.sync_policy.download_recent_days, Some(14));
        assert_eq!(
            loaded.local_move_policy,
            LocalDestinationMovePolicy::CopyOnly
        );
        assert_eq!(loaded.retention.content_retention_days, Some(7));
        assert_eq!(loaded.mailbox_policies.len(), 1);
        assert_eq!(loaded.mailbox_policies[0].storage_limit_bytes, Some(1024));
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn import_reattaches_by_remote_tuple_and_preserves_uuid() {
        let dir = TestDir::new();
        let database = database(&dir).await;
        let stored = database
            .sync_accounts(&[account("work", "imap.work.example")])
            .await
            .unwrap();
        let original_uuid = stored[0].uuid.clone();

        let mut imported = account("work-renamed", "imap.work.example");
        imported.uuid.clear();
        imported.upstream.username = "work@example.com".to_string();
        let stored = database.import_accounts(&[imported]).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].uuid, original_uuid);
        assert_eq!(stored[0].local_name, "work-renamed");
        assert_eq!(database.list_account_models().await.unwrap().len(), 1);
        database.close().await.unwrap();
    }
}
