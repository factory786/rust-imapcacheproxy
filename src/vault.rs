//! Encrypted credential vault.
//!
//! Envelope encryption: Argon2id derives a key-encryption key from the vault
//! passphrase, and that key wraps a random data-encryption key per account.
//! Credential material uses XChaCha20-Poly1305 bound to the account UUID,
//! secret type, and key version.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::rngs::OsRng;
use rand::RngCore;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, TransactionTrait, Value};
use secrecy::{ExposeSecret, SecretString};
use zeroize::Zeroizing;

use crate::database::{now_epoch, Database};
use crate::error::{Error, Result};

const VERIFIER_PLAINTEXT: &[u8] = b"imapcacheproxy-vault-v1";
const KEY_LEN: usize = 32;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const DEFAULT_KEY_VERSION: i32 = 1;

/// Argon2id cost parameters for a vault user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultKdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl Default for VaultKdfParams {
    fn default() -> Self {
        Self {
            memory_kib: 19_456,
            iterations: 2,
            parallelism: 1,
        }
    }
}

impl VaultKdfParams {
    /// Low-cost parameters for unit tests only.
    pub fn testing() -> Self {
        Self {
            memory_kib: 32,
            iterations: 1,
            parallelism: 1,
        }
    }

    fn validate(self) -> Result<Self> {
        Params::new(
            self.memory_kib,
            self.iterations,
            self.parallelism,
            Some(KEY_LEN),
        )
        .map_err(|error| Error::Config(format!("invalid vault KDF parameters: {error}")))?;
        Ok(self)
    }
}

/// Kind of secret stored for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretType {
    Password,
    OAuthRefreshToken,
    OAuthTokenEndpoint,
    OAuthClientId,
    OAuthScope,
    ClientCertificatePrivateKey,
    ClientCertificate,
}

impl SecretType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::OAuthRefreshToken => "oauth_refresh_token",
            Self::OAuthTokenEndpoint => "oauth_token_endpoint",
            Self::OAuthClientId => "oauth_client_id",
            Self::OAuthScope => "oauth_scope",
            Self::ClientCertificatePrivateKey => "client_certificate_private_key",
            Self::ClientCertificate => "client_certificate",
        }
    }
}

impl std::str::FromStr for SecretType {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "password" => Ok(Self::Password),
            "oauth_refresh_token" | "oauth" => Ok(Self::OAuthRefreshToken),
            "oauth_token_endpoint" => Ok(Self::OAuthTokenEndpoint),
            "oauth_client_id" => Ok(Self::OAuthClientId),
            "oauth_scope" => Ok(Self::OAuthScope),
            "client_certificate_private_key" | "client-key" => {
                Ok(Self::ClientCertificatePrivateKey)
            }
            "client_certificate" | "client-certificate" => Ok(Self::ClientCertificate),
            other => Err(Error::InvalidData(format!(
                "unknown vault secret type {other}"
            ))),
        }
    }
}

/// Upstream authentication method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthMethod {
    #[default]
    Password,
    OAuth,
    ClientCertificate,
    Kerberos,
    /// Select the mechanism from the upstream CAPABILITY response.
    Auto,
}

impl AuthMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::OAuth => "oauth",
            Self::ClientCertificate => "client_certificate",
            Self::Kerberos => "kerberos",
            Self::Auto => "auto",
        }
    }
}

impl std::str::FromStr for AuthMethod {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "password" => Ok(Self::Password),
            "oauth" => Ok(Self::OAuth),
            "client_certificate" | "client-certificate" | "certificate" => {
                Ok(Self::ClientCertificate)
            }
            "kerberos" => Ok(Self::Kerberos),
            "auto" => Ok(Self::Auto),
            other => Err(Error::InvalidData(format!(
                "unknown authentication method {other}"
            ))),
        }
    }
}

/// Authentication lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthState {
    #[default]
    Pending,
    Authenticated,
    Expired,
    Failed,
    Locked,
}

impl AuthState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Authenticated => "authenticated",
            Self::Expired => "expired",
            Self::Failed => "failed",
            Self::Locked => "locked",
        }
    }
}

impl std::str::FromStr for AuthState {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "pending" => Ok(Self::Pending),
            "authenticated" => Ok(Self::Authenticated),
            "expired" => Ok(Self::Expired),
            "failed" => Ok(Self::Failed),
            "locked" => Ok(Self::Locked),
            other => Err(Error::InvalidData(format!(
                "unknown authentication state {other}"
            ))),
        }
    }
}

/// Public vault state. It never contains key material or secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultStatus {
    pub configured: bool,
    pub unlocked: bool,
    pub users: u64,
    pub credentials: u64,
}

/// One vault user without any key material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultUserInfo {
    pub id: i64,
    pub username: String,
    pub account_keys: u64,
}

struct UnlockedVault {
    user_id: i64,
    kek: Zeroizing<Vec<u8>>,
    account_keys: HashMap<String, Zeroizing<Vec<u8>>>,
    accounts: HashMap<String, VaultAccount>,
    secrets: HashMap<(String, SecretType), SecretString>,
}

struct VaultAccount {
    uuid: String,
    method: AuthMethod,
}

/// A resolved vault credential.
pub struct VaultCredential {
    pub account_uuid: String,
    pub method: AuthMethod,
    pub secret: SecretString,
    pub certificate: Option<SecretString>,
    pub oauth: Option<OAuthMetadata>,
}

/// Credential material available for automatic mechanism selection.
#[derive(Debug, Clone)]
pub struct VaultCredentialCandidates {
    pub account_uuid: String,
    pub password: Option<SecretString>,
    pub oauth: Option<(SecretString, OAuthMetadata)>,
    pub client_certificate: Option<(SecretString, SecretString)>,
}

/// Non-secret OAuth configuration stored alongside the refresh token.
#[derive(Debug, Clone, Default)]
pub struct OAuthMetadata {
    pub token_endpoint: Option<String>,
    pub client_id: Option<String>,
    pub scope: Option<String>,
}

/// Encrypted credential vault backed by the metadata database.
pub struct Vault {
    database: Arc<Database>,
    state: RwLock<Option<UnlockedVault>>,
    configured: AtomicBool,
    kdf_params: VaultKdfParams,
}

impl fmt::Debug for Vault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Vault")
            .field("unlocked", &self.is_unlocked())
            .finish_non_exhaustive()
    }
}

impl Vault {
    pub fn new(database: Arc<Database>) -> Self {
        Self {
            database,
            state: RwLock::new(None),
            configured: AtomicBool::new(false),
            kdf_params: VaultKdfParams::default(),
        }
    }

    pub fn with_kdf_params(mut self, params: VaultKdfParams) -> Self {
        self.kdf_params = params;
        self
    }

    /// Detect and cache whether a vault user exists.
    pub async fn detect(&self) -> Result<bool> {
        let configured = self.is_configured().await?;
        self.configured.store(configured, Ordering::SeqCst);
        Ok(configured)
    }

    pub fn is_configured_cached(&self) -> bool {
        self.configured.load(Ordering::SeqCst)
    }

    pub fn is_unlocked(&self) -> bool {
        self.state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }

    pub async fn is_configured(&self) -> Result<bool> {
        let row = self
            .database
            .connection()
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT COUNT(*) AS count FROM vault_users",
            ))
            .await
            .map_err(|error| Error::Database(format!("read vault state: {error}")))?;
        Ok(row
            .map(|row| row.try_get::<i64>("", "count").unwrap_or(0) > 0)
            .unwrap_or(false))
    }

    pub async fn status(&self) -> Result<VaultStatus> {
        let users = self.count("vault_users").await?;
        let credentials = self.count("vault_credentials").await?;
        Ok(VaultStatus {
            configured: users > 0,
            unlocked: self.is_unlocked(),
            users,
            credentials,
        })
    }

    async fn count(&self, table: &str) -> Result<u64> {
        let sql = format!("SELECT COUNT(*) AS count FROM {table}");
        let row = self
            .database
            .connection()
            .query_one_raw(Statement::from_string(DatabaseBackend::Sqlite, sql))
            .await
            .map_err(|error| Error::Database(format!("count vault records: {error}")))?;
        Ok(row
            .and_then(|row| row.try_get::<i64>("", "count").ok())
            .and_then(|count| u64::try_from(count).ok())
            .unwrap_or(0))
    }

    /// Create the initial local vault user.
    pub async fn initialize(&self, passphrase: &SecretString) -> Result<()> {
        self.initialize_user("local", passphrase).await
    }

    /// Create the initial named local vault user.
    pub async fn initialize_user(&self, username: &str, passphrase: &SecretString) -> Result<()> {
        let username = username.trim();
        validate_username(username)?;
        if passphrase.expose_secret().trim().is_empty() {
            return Err(Error::InvalidData(
                "vault passphrase must not be empty".to_string(),
            ));
        }
        if self.is_configured().await? {
            return Err(Error::Conflict(
                "credential vault is already initialized".to_string(),
            ));
        }
        let params = self.kdf_params.validate()?;
        let salt = random_bytes(SALT_LEN);
        let kek = derive_key(passphrase, &salt, params)?;
        let user_id = 1i64;
        let verifier_nonce = random_bytes(NONCE_LEN);
        let verifier = encrypt(
            &kek,
            &verifier_nonce,
            VERIFIER_PLAINTEXT,
            &verifier_aad(user_id, username),
        )?;
        self.database
            .connection()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO vault_users
                 (id, username, kdf_salt, kdf_memory_kib, kdf_iterations, kdf_parallelism,
                  verifier_nonce, verifier_ciphertext, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                vec![
                    user_id.into(),
                    username.into(),
                    Value::Bytes(Some(salt)),
                    i64::from(params.memory_kib).into(),
                    i64::from(params.iterations).into(),
                    i64::from(params.parallelism).into(),
                    Value::Bytes(Some(verifier_nonce)),
                    Value::Bytes(Some(verifier)),
                    now_epoch().into(),
                    now_epoch().into(),
                ],
            ))
            .await
            .map_err(|error| Error::Database(format!("create vault user: {error}")))?;
        self.configured.store(true, Ordering::SeqCst);
        self.install_unlocked(user_id, kek, HashMap::new(), HashMap::new(), HashMap::new());
        Ok(())
    }

    /// Unlock the vault as the first local user.
    pub async fn unlock(&self, passphrase: &SecretString) -> Result<()> {
        self.unlock_as(None, passphrase).await
    }

    /// Unlock the vault as a named user, or the first user when `username` is None.
    pub async fn unlock_as(&self, username: Option<&str>, passphrase: &SecretString) -> Result<()> {
        let user = match username {
            Some(username) => self
                .load_user_by_name(username.trim())
                .await?
                .ok_or_else(|| {
                    Error::Authentication("unknown vault user or invalid passphrase".to_string())
                })?,
            None => self.load_user().await?.ok_or_else(|| {
                Error::Config("credential vault is not initialized; run `auth init`".to_string())
            })?,
        };
        let kek = derive_key(passphrase, &user.salt, user.params)?;
        let verifier = decrypt(
            &kek,
            &user.verifier_nonce,
            &user.verifier_ciphertext,
            &verifier_aad(user.id, &user.username),
        )
        .map_err(|_| Error::Authentication("invalid vault passphrase".to_string()))?;
        if verifier.as_slice() != VERIFIER_PLAINTEXT {
            return Err(Error::Authentication(
                "invalid vault passphrase".to_string(),
            ));
        }
        let account_keys = self.unwrap_account_keys(user.id, &kek).await?;
        self.configured.store(true, Ordering::SeqCst);
        let accounts = self.load_accounts().await?;
        let secrets = self.load_all_secrets(&account_keys).await?;
        self.install_unlocked(user.id, kek, account_keys, accounts, secrets);
        Ok(())
    }

    /// List local vault users without exposing key material.
    pub async fn users(&self) -> Result<Vec<VaultUserInfo>> {
        let rows = self
            .database
            .connection()
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT u.id, u.username, COUNT(k.account_uuid) AS account_keys
                 FROM vault_users u
                 LEFT JOIN vault_account_keys k ON k.user_id = u.id
                 GROUP BY u.id, u.username
                 ORDER BY u.id",
            ))
            .await
            .map_err(|error| Error::Database(format!("list vault users: {error}")))?;
        rows.into_iter()
            .map(|row| {
                Ok(VaultUserInfo {
                    id: row
                        .try_get("", "id")
                        .map_err(|error| Error::Database(format!("decode user id: {error}")))?,
                    username: row
                        .try_get("", "username")
                        .map_err(|error| Error::Database(format!("decode username: {error}")))?,
                    account_keys: row
                        .try_get::<i64>("", "account_keys")
                        .map(|count| u64::try_from(count).unwrap_or(0))
                        .map_err(|error| {
                            Error::Database(format!("decode account key count: {error}"))
                        })?,
                })
            })
            .collect()
    }

    /// Add a local user and wrap every account key the current user can access.
    pub async fn add_user(&self, username: &str, passphrase: &SecretString) -> Result<()> {
        let username = username.trim();
        validate_username(username)?;
        if passphrase.expose_secret().trim().is_empty() {
            return Err(Error::InvalidData(
                "vault passphrase must not be empty".to_string(),
            ));
        }
        if self.load_user_by_name(username).await?.is_some() {
            return Err(Error::Conflict(format!(
                "vault user {username} already exists"
            )));
        }
        let account_keys = {
            let state = self
                .state
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(state) = state.as_ref() else {
                return Err(Error::Authentication(
                    "credential vault is locked".to_string(),
                ));
            };
            state.account_keys.clone()
        };
        let params = self.kdf_params.validate()?;
        let salt = random_bytes(SALT_LEN);
        let kek = derive_key(passphrase, &salt, params)?;
        let transaction = self
            .database
            .connection()
            .begin()
            .await
            .map_err(|error| Error::Database(format!("begin add vault user: {error}")))?;
        let row = transaction
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT COALESCE(MAX(id), 0) + 1 AS next_id FROM vault_users",
            ))
            .await
            .map_err(|error| Error::Database(format!("allocate vault user id: {error}")))?
            .ok_or_else(|| Error::Database("allocate vault user id failed".to_string()))?;
        let user_id: i64 = row
            .try_get("", "next_id")
            .map_err(|error| Error::Database(format!("decode vault user id: {error}")))?;
        let verifier_nonce = random_bytes(NONCE_LEN);
        let verifier = encrypt(
            &kek,
            &verifier_nonce,
            VERIFIER_PLAINTEXT,
            &verifier_aad(user_id, username),
        )?;
        transaction
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO vault_users
                 (id, username, kdf_salt, kdf_memory_kib, kdf_iterations, kdf_parallelism,
                  verifier_nonce, verifier_ciphertext, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                vec![
                    user_id.into(),
                    username.into(),
                    Value::Bytes(Some(salt)),
                    i64::from(params.memory_kib).into(),
                    i64::from(params.iterations).into(),
                    i64::from(params.parallelism).into(),
                    Value::Bytes(Some(verifier_nonce)),
                    Value::Bytes(Some(verifier)),
                    now_epoch().into(),
                    now_epoch().into(),
                ],
            ))
            .await
            .map_err(|error| Error::Database(format!("create vault user: {error}")))?;
        for (account_uuid, key) in &account_keys {
            self.rewrap_account_key_on(&transaction, user_id, account_uuid, &kek, key)
                .await?;
        }
        transaction
            .commit()
            .await
            .map_err(|error| Error::Database(format!("commit add vault user: {error}")))?;
        Ok(())
    }

    /// Remove one local user and only that user's key wraps.
    pub async fn remove_user(&self, username: &str) -> Result<()> {
        let username = username.trim();
        let user = self
            .load_user_by_name(username)
            .await?
            .ok_or_else(|| Error::NotFound(format!("vault user {username}")))?;
        let current_user_id = {
            let state = self
                .state
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.as_ref().map(|state| state.user_id)
        };
        let Some(current_user_id) = current_user_id else {
            return Err(Error::Authentication(
                "credential vault is locked".to_string(),
            ));
        };
        if current_user_id == user.id {
            return Err(Error::Conflict(
                "cannot remove the vault user that is currently unlocked".to_string(),
            ));
        }
        let transaction = self
            .database
            .connection()
            .begin()
            .await
            .map_err(|error| Error::Database(format!("begin remove vault user: {error}")))?;
        transaction
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM vault_account_keys WHERE user_id = ?",
                vec![user.id.into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("remove user key wraps: {error}")))?;
        transaction
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM vault_users WHERE id = ?",
                vec![user.id.into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("remove vault user: {error}")))?;
        transaction
            .commit()
            .await
            .map_err(|error| Error::Database(format!("commit remove vault user: {error}")))?;
        Ok(())
    }

    /// Grant one user access to one account, proving the target passphrase.
    pub async fn grant_account(
        &self,
        username: &str,
        account_uuid: &str,
        target_passphrase: &SecretString,
    ) -> Result<()> {
        let username = username.trim();
        let Some((_, key)) = self.account_key_if_present(account_uuid).await? else {
            return Err(Error::Authentication(
                "the current vault user is not authorized for this account".to_string(),
            ));
        };
        let user = self
            .load_user_by_name(username)
            .await?
            .ok_or_else(|| Error::NotFound(format!("vault user {username}")))?;
        let kek = derive_key(target_passphrase, &user.salt, user.params)?;
        let verifier = decrypt(
            &kek,
            &user.verifier_nonce,
            &user.verifier_ciphertext,
            &verifier_aad(user.id, &user.username),
        )
        .map_err(|_| Error::Authentication("invalid vault passphrase".to_string()))?;
        if verifier.as_slice() != VERIFIER_PLAINTEXT {
            return Err(Error::Authentication(
                "invalid vault passphrase".to_string(),
            ));
        }
        self.rewrap_account_key(user.id, account_uuid, &kek, &key)
            .await
    }

    /// Revoke one user's access to one account without affecting other users.
    pub async fn revoke_account(&self, username: &str, account_uuid: &str) -> Result<()> {
        let username = username.trim();
        let user = self
            .load_user_by_name(username)
            .await?
            .ok_or_else(|| Error::NotFound(format!("vault user {username}")))?;
        let current_user_id = self.current_kek()?.0;
        if current_user_id == user.id {
            return Err(Error::Conflict(
                "cannot revoke the current user's account access".to_string(),
            ));
        }
        self.database
            .connection()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM vault_account_keys WHERE user_id = ? AND account_uuid = ?",
                vec![user.id.into(), account_uuid.into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("revoke account access: {error}")))?;
        Ok(())
    }

    /// Change one user's passphrase and re-wrap only that user's keys.
    pub async fn change_user_passphrase(
        &self,
        username: &str,
        old_passphrase: &SecretString,
        new_passphrase: &SecretString,
    ) -> Result<()> {
        let username = username.trim();
        if new_passphrase.expose_secret().trim().is_empty() {
            return Err(Error::InvalidData(
                "vault passphrase must not be empty".to_string(),
            ));
        }
        let user = self
            .load_user_by_name(username)
            .await?
            .ok_or_else(|| Error::NotFound(format!("vault user {username}")))?;
        let old_kek = derive_key(old_passphrase, &user.salt, user.params)?;
        let verifier = decrypt(
            &old_kek,
            &user.verifier_nonce,
            &user.verifier_ciphertext,
            &verifier_aad(user.id, &user.username),
        )
        .map_err(|_| Error::Authentication("invalid vault passphrase".to_string()))?;
        if verifier.as_slice() != VERIFIER_PLAINTEXT {
            return Err(Error::Authentication(
                "invalid vault passphrase".to_string(),
            ));
        }
        let account_keys = self.unwrap_account_keys(user.id, &old_kek).await?;
        let new_salt = random_bytes(SALT_LEN);
        let new_kek = derive_key(new_passphrase, &new_salt, user.params)?;
        let verifier_nonce = random_bytes(NONCE_LEN);
        let verifier = encrypt(
            &new_kek,
            &verifier_nonce,
            VERIFIER_PLAINTEXT,
            &verifier_aad(user.id, &user.username),
        )?;
        let transaction = self
            .database
            .connection()
            .begin()
            .await
            .map_err(|error| Error::Database(format!("begin passphrase change: {error}")))?;
        for (account_uuid, key) in &account_keys {
            self.rewrap_account_key_on(&transaction, user.id, account_uuid, &new_kek, key)
                .await?;
        }
        transaction
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE vault_users SET kdf_salt = ?, verifier_nonce = ?,
                 verifier_ciphertext = ?, updated_at = ? WHERE id = ?",
                vec![
                    Value::Bytes(Some(new_salt)),
                    Value::Bytes(Some(verifier_nonce)),
                    Value::Bytes(Some(verifier)),
                    now_epoch().into(),
                    user.id.into(),
                ],
            ))
            .await
            .map_err(|error| Error::Database(format!("update vault passphrase: {error}")))?;
        transaction
            .commit()
            .await
            .map_err(|error| Error::Database(format!("commit passphrase change: {error}")))?;
        let is_current = {
            let state = self
                .state
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.as_ref().map(|state| state.user_id) == Some(user.id)
        };
        if is_current {
            let accounts = self.load_accounts().await?;
            let secrets = self.load_all_secrets(&account_keys).await?;
            self.install_unlocked(user.id, new_kek, account_keys, accounts, secrets);
        }
        Ok(())
    }

    pub fn lock(&self) {
        *self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    /// Store or replace one account secret.
    pub async fn store_secret(
        &self,
        account_uuid: &str,
        secret_type: SecretType,
        secret: &SecretString,
    ) -> Result<()> {
        if account_uuid.trim().is_empty() {
            return Err(Error::InvalidData(
                "account UUID must not be empty".to_string(),
            ));
        }
        self.ensure_account_authorized(account_uuid).await?;
        let (key_version, key) = self.account_key(account_uuid).await?;
        let nonce = random_bytes(NONCE_LEN);
        let ciphertext = encrypt(
            &key,
            &nonce,
            secret.expose_secret().as_bytes(),
            &secret_aad(account_uuid, secret_type, key_version),
        )?;
        self.database
            .connection()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO vault_credentials
                 (account_uuid, secret_type, key_version, nonce, ciphertext, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?)
                 ON CONFLICT(account_uuid, secret_type) DO UPDATE SET
                   key_version = excluded.key_version,
                   nonce = excluded.nonce,
                   ciphertext = excluded.ciphertext,
                   updated_at = excluded.updated_at",
                vec![
                    account_uuid.into(),
                    secret_type.as_str().into(),
                    i64::from(key_version).into(),
                    Value::Bytes(Some(nonce)),
                    Value::Bytes(Some(ciphertext)),
                    now_epoch().into(),
                ],
            ))
            .await
            .map_err(|error| Error::Database(format!("store vault credential: {error}")))?;
        if let Some(state) = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
        {
            state
                .secrets
                .insert((account_uuid.to_string(), secret_type), secret.clone());
        }
        Ok(())
    }

    /// Load one account secret from the unlocked cache.
    pub async fn load_secret(
        &self,
        account_uuid: &str,
        secret_type: SecretType,
    ) -> Result<Option<SecretString>> {
        self.secret(account_uuid, secret_type)
    }

    fn secret(&self, account_uuid: &str, secret_type: SecretType) -> Result<Option<SecretString>> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(state) = state.as_ref() else {
            return Err(Error::Authentication(
                "credential vault is locked".to_string(),
            ));
        };
        Ok(state
            .secrets
            .get(&(account_uuid.to_string(), secret_type))
            .cloned())
    }

    /// Resolve a credential reference using the unlocked snapshot.
    pub fn credential_for_reference(&self, reference: &str) -> Result<Option<VaultCredential>> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(state) = state.as_ref() else {
            return Err(Error::Authentication(
                "credential vault is locked".to_string(),
            ));
        };
        let Some(account) = state.accounts.get(reference) else {
            return Ok(None);
        };
        let secret_type = match account.method {
            AuthMethod::Password => SecretType::Password,
            AuthMethod::OAuth => SecretType::OAuthRefreshToken,
            AuthMethod::ClientCertificate => SecretType::ClientCertificatePrivateKey,
            AuthMethod::Kerberos => {
                return Err(Error::Unsupported(
                    "Kerberos uses the system credential cache and is not stored in the vault"
                        .to_string(),
                ))
            }
            AuthMethod::Auto => {
                return Err(Error::InvalidData(
                    "auto authentication requires credential candidates".to_string(),
                ))
            }
        };
        let Some(secret) = state
            .secrets
            .get(&(account.uuid.clone(), secret_type))
            .cloned()
        else {
            return Ok(None);
        };
        let certificate = if account.method == AuthMethod::ClientCertificate {
            state
                .secrets
                .get(&(account.uuid.clone(), SecretType::ClientCertificate))
                .cloned()
        } else {
            None
        };
        let oauth = (account.method == AuthMethod::OAuth).then(|| OAuthMetadata {
            token_endpoint: state
                .secrets
                .get(&(account.uuid.clone(), SecretType::OAuthTokenEndpoint))
                .map(|value| value.expose_secret().to_string()),
            client_id: state
                .secrets
                .get(&(account.uuid.clone(), SecretType::OAuthClientId))
                .map(|value| value.expose_secret().to_string()),
            scope: state
                .secrets
                .get(&(account.uuid.clone(), SecretType::OAuthScope))
                .map(|value| value.expose_secret().to_string()),
        });
        Ok(Some(VaultCredential {
            account_uuid: account.uuid.clone(),
            method: account.method,
            secret,
            certificate,
            oauth,
        }))
    }

    /// Return the stored authentication method for one credential reference.
    pub fn auth_method_for_reference(&self, reference: &str) -> Result<Option<AuthMethod>> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(state) = state.as_ref() else {
            return Err(Error::Authentication(
                "credential vault is locked".to_string(),
            ));
        };
        Ok(state.accounts.get(reference).map(|account| account.method))
    }

    /// Resolve every stored credential candidate for an auto-authenticated account.
    pub fn credential_candidates(
        &self,
        reference: &str,
    ) -> Result<Option<VaultCredentialCandidates>> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(state) = state.as_ref() else {
            return Err(Error::Authentication(
                "credential vault is locked".to_string(),
            ));
        };
        let Some(account) = state.accounts.get(reference) else {
            return Ok(None);
        };
        if account.method != AuthMethod::Auto {
            return Err(Error::InvalidData(
                "credential candidates require auto authentication".to_string(),
            ));
        }
        let secret = |secret_type| {
            state
                .secrets
                .get(&(account.uuid.clone(), secret_type))
                .cloned()
        };
        let password = secret(SecretType::Password);
        let oauth = secret(SecretType::OAuthRefreshToken).map(|refresh_token| {
            let metadata = OAuthMetadata {
                token_endpoint: secret(SecretType::OAuthTokenEndpoint)
                    .map(|value| value.expose_secret().to_string()),
                client_id: secret(SecretType::OAuthClientId)
                    .map(|value| value.expose_secret().to_string()),
                scope: secret(SecretType::OAuthScope)
                    .map(|value| value.expose_secret().to_string()),
            };
            (refresh_token, metadata)
        });
        let certificate = secret(SecretType::ClientCertificate);
        let private_key = secret(SecretType::ClientCertificatePrivateKey);
        let client_certificate = match (certificate, private_key) {
            (Some(certificate), Some(private_key)) => Some((certificate, private_key)),
            (None, None) => None,
            _ => return Err(Error::InvalidData(
                "client certificate authentication requires both the certificate and private key"
                    .to_string(),
            )),
        };
        if password.is_none() && oauth.is_none() && client_certificate.is_none() {
            return Ok(None);
        }
        Ok(Some(VaultCredentialCandidates {
            account_uuid: account.uuid.clone(),
            password,
            oauth,
            client_certificate,
        }))
    }

    /// Reload account metadata and secrets under the current key.
    pub async fn refresh(&self) -> Result<()> {
        let (_user_id, kek) = self.current_kek()?;
        let accounts = self.load_accounts().await?;
        let account_keys = self.unwrap_account_keys_for_kek(&kek).await?;
        let secrets = self.load_all_secrets(&account_keys).await?;
        if let Some(state) = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
        {
            state.accounts = accounts;
            state.account_keys = account_keys;
            state.secrets = secrets;
        }
        Ok(())
    }

    /// Remove one secret.
    pub async fn delete_secret(&self, account_uuid: &str, secret_type: SecretType) -> Result<()> {
        self.ensure_account_authorized(account_uuid).await?;
        self.database
            .connection()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM vault_credentials WHERE account_uuid = ? AND secret_type = ?",
                vec![account_uuid.into(), secret_type.as_str().into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("delete vault credential: {error}")))?;
        if let Some(state) = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
        {
            state
                .secrets
                .remove(&(account_uuid.to_string(), secret_type));
        }
        Ok(())
    }

    /// Remove all vault records for an account.
    pub async fn delete_account(&self, account_uuid: &str) -> Result<()> {
        self.ensure_account_authorized(account_uuid).await?;
        let transaction = self
            .database
            .connection()
            .begin()
            .await
            .map_err(|error| Error::Database(format!("begin account deletion: {error}")))?;
        transaction
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM vault_credentials WHERE account_uuid = ?",
                vec![account_uuid.into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("delete account credentials: {error}")))?;
        transaction
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM vault_account_keys WHERE account_uuid = ?",
                vec![account_uuid.into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("delete account key: {error}")))?;
        transaction
            .commit()
            .await
            .map_err(|error| Error::Database(format!("commit account deletion: {error}")))?;
        if let Some(state) = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
        {
            state.account_keys.remove(account_uuid);
            state
                .accounts
                .retain(|_, account| account.uuid != account_uuid);
            state.secrets.retain(|(uuid, _), _| uuid != account_uuid);
        }
        Ok(())
    }

    /// Re-wrap account keys under a new passphrase without re-encrypting secrets.
    pub async fn rotate_passphrase(
        &self,
        old_passphrase: &SecretString,
        new_passphrase: &SecretString,
    ) -> Result<()> {
        let user_id = self.current_kek()?.0;
        let user = self
            .load_user_by_id(user_id)
            .await?
            .ok_or_else(|| Error::Config("credential vault user is missing".to_string()))?;
        self.change_user_passphrase(&user.username, old_passphrase, new_passphrase)
            .await
    }

    async fn ensure_account_authorized(&self, account_uuid: &str) -> Result<()> {
        if self.account_key_if_present(account_uuid).await?.is_some() {
            return Ok(());
        }
        if self.account_has_any_key(account_uuid).await? {
            return Err(Error::Authentication(
                "the current vault user is not authorized for this account".to_string(),
            ));
        }
        Ok(())
    }

    async fn account_has_any_key(&self, account_uuid: &str) -> Result<bool> {
        let row = self
            .database
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT COUNT(*) AS count FROM vault_account_keys WHERE account_uuid = ?",
                vec![account_uuid.into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("read account key wraps: {error}")))?;
        Ok(row
            .and_then(|row| row.try_get::<i64>("", "count").ok())
            .is_some_and(|count| count > 0))
    }

    async fn account_key(&self, account_uuid: &str) -> Result<(i32, Zeroizing<Vec<u8>>)> {
        if let Some((key_version, key)) = self.account_key_if_present(account_uuid).await? {
            return Ok((key_version, key));
        }
        if self.account_has_any_key(account_uuid).await? {
            return Err(Error::Authentication(
                "the current vault user is not authorized for this account".to_string(),
            ));
        }
        let (user_id, kek) = self.current_kek()?;
        let key = Zeroizing::new(random_bytes(KEY_LEN));
        self.rewrap_account_key(user_id, account_uuid, &kek, &key)
            .await?;
        if let Some(state) = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
        {
            state
                .account_keys
                .insert(account_uuid.to_string(), key.clone());
        }
        Ok((DEFAULT_KEY_VERSION, key))
    }

    async fn account_key_if_present(
        &self,
        account_uuid: &str,
    ) -> Result<Option<(i32, Zeroizing<Vec<u8>>)>> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(state) = state.as_ref() else {
            return Err(Error::Authentication(
                "credential vault is locked".to_string(),
            ));
        };
        let Some(key) = state.account_keys.get(account_uuid) else {
            return Ok(None);
        };
        Ok(Some((DEFAULT_KEY_VERSION, key.clone())))
    }

    fn current_kek(&self) -> Result<(i64, Zeroizing<Vec<u8>>)> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(state) = state.as_ref() else {
            return Err(Error::Authentication(
                "credential vault is locked".to_string(),
            ));
        };
        Ok((state.user_id, state.kek.clone()))
    }

    async fn rewrap_account_key(
        &self,
        user_id: i64,
        account_uuid: &str,
        kek: &[u8],
        key: &[u8],
    ) -> Result<()> {
        self.rewrap_account_key_on(self.database.connection(), user_id, account_uuid, kek, key)
            .await
    }

    async fn rewrap_account_key_on<C>(
        &self,
        connection: &C,
        user_id: i64,
        account_uuid: &str,
        kek: &[u8],
        key: &[u8],
    ) -> Result<()>
    where
        C: ConnectionTrait,
    {
        let nonce = random_bytes(NONCE_LEN);
        let wrapped = encrypt(
            kek,
            &nonce,
            key,
            &account_key_aad(user_id, account_uuid, DEFAULT_KEY_VERSION),
        )?;
        connection
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO vault_account_keys
                 (user_id, account_uuid, key_version, nonce, wrapped_key, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?)
                 ON CONFLICT(user_id, account_uuid) DO UPDATE SET
                   key_version = excluded.key_version,
                   nonce = excluded.nonce,
                   wrapped_key = excluded.wrapped_key,
                   updated_at = excluded.updated_at",
                vec![
                    user_id.into(),
                    account_uuid.into(),
                    i64::from(DEFAULT_KEY_VERSION).into(),
                    Value::Bytes(Some(nonce)),
                    Value::Bytes(Some(wrapped)),
                    now_epoch().into(),
                ],
            ))
            .await
            .map_err(|error| Error::Database(format!("wrap account key: {error}")))?;
        Ok(())
    }

    async fn unwrap_account_keys(
        &self,
        user_id: i64,
        kek: &[u8],
    ) -> Result<HashMap<String, Zeroizing<Vec<u8>>>> {
        let rows = self
            .database
            .connection()
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT account_uuid, key_version, nonce, wrapped_key
                 FROM vault_account_keys WHERE user_id = ?",
                vec![user_id.into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("load account keys: {error}")))?;
        let mut keys = HashMap::new();
        for row in rows {
            let account_uuid: String = row
                .try_get("", "account_uuid")
                .map_err(|error| Error::Database(format!("decode account UUID: {error}")))?;
            let key_version: i64 = row
                .try_get("", "key_version")
                .map_err(|error| Error::Database(format!("decode key version: {error}")))?;
            let key_version = i32::try_from(key_version).map_err(|_| {
                Error::InvalidData("vault account key version does not fit".to_string())
            })?;
            let nonce: Vec<u8> = row
                .try_get("", "nonce")
                .map_err(|error| Error::Database(format!("decode key nonce: {error}")))?;
            let wrapped: Vec<u8> = row
                .try_get("", "wrapped_key")
                .map_err(|error| Error::Database(format!("decode wrapped key: {error}")))?;
            let key = decrypt(
                kek,
                &nonce,
                &wrapped,
                &account_key_aad(user_id, &account_uuid, key_version),
            )
            .map_err(|_| Error::InvalidData("vault account key is corrupt".to_string()))?;
            if key.len() != KEY_LEN {
                return Err(Error::InvalidData(
                    "vault account key has an invalid length".to_string(),
                ));
            }
            keys.insert(account_uuid, key);
        }
        Ok(keys)
    }

    fn install_unlocked(
        &self,
        user_id: i64,
        kek: Zeroizing<Vec<u8>>,
        account_keys: HashMap<String, Zeroizing<Vec<u8>>>,
        accounts: HashMap<String, VaultAccount>,
        secrets: HashMap<(String, SecretType), SecretString>,
    ) {
        *self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(UnlockedVault {
            user_id,
            kek,
            account_keys,
            accounts,
            secrets,
        });
    }

    async fn load_accounts(&self) -> Result<HashMap<String, VaultAccount>> {
        let rows = self
            .database
            .connection()
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT a.uuid, a.auth_reference,
                        COALESCE(aa.auth_method, 'password') AS auth_method
                 FROM accounts a
                 LEFT JOIN account_auth aa ON aa.account_uuid = a.uuid",
            ))
            .await
            .map_err(|error| Error::Database(format!("load vault account metadata: {error}")))?;
        let mut accounts = HashMap::new();
        for row in rows {
            let reference: String = row
                .try_get("", "auth_reference")
                .map_err(|error| Error::Database(format!("decode auth reference: {error}")))?;
            let method: String = row
                .try_get("", "auth_method")
                .map_err(|error| Error::Database(format!("decode auth method: {error}")))?;
            let account = VaultAccount {
                uuid: row
                    .try_get("", "uuid")
                    .map_err(|error| Error::Database(format!("decode account UUID: {error}")))?,
                method: method.parse()?,
            };
            if accounts.insert(reference.clone(), account).is_some() {
                return Err(Error::Conflict(format!(
                    "multiple accounts use the auth reference {reference}"
                )));
            }
        }
        Ok(accounts)
    }

    async fn load_all_secrets(
        &self,
        account_keys: &HashMap<String, Zeroizing<Vec<u8>>>,
    ) -> Result<HashMap<(String, SecretType), SecretString>> {
        let rows = self
            .database
            .connection()
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT account_uuid, secret_type, key_version, nonce, ciphertext
                 FROM vault_credentials",
            ))
            .await
            .map_err(|error| Error::Database(format!("load vault credentials: {error}")))?;
        let mut secrets = HashMap::new();
        for row in rows {
            let account_uuid: String = row
                .try_get("", "account_uuid")
                .map_err(|error| Error::Database(format!("decode account UUID: {error}")))?;
            let secret_type: String = row
                .try_get("", "secret_type")
                .map_err(|error| Error::Database(format!("decode secret type: {error}")))?;
            let secret_type: SecretType = secret_type.parse()?;
            let key_version: i64 = row
                .try_get("", "key_version")
                .map_err(|error| Error::Database(format!("decode key version: {error}")))?;
            let key_version = i32::try_from(key_version).map_err(|_| {
                Error::InvalidData("vault credential key version does not fit".to_string())
            })?;
            let Some(key) = account_keys.get(&account_uuid) else {
                continue;
            };
            let nonce: Vec<u8> = row
                .try_get("", "nonce")
                .map_err(|error| Error::Database(format!("decode vault nonce: {error}")))?;
            let ciphertext: Vec<u8> = row
                .try_get("", "ciphertext")
                .map_err(|error| Error::Database(format!("decode vault ciphertext: {error}")))?;
            let plaintext = decrypt(
                key,
                &nonce,
                &ciphertext,
                &secret_aad(&account_uuid, secret_type, key_version),
            )
            .map_err(|_| {
                Error::InvalidData("vault credential authentication failed".to_string())
            })?;
            let value = std::str::from_utf8(&plaintext)
                .map_err(|_| Error::InvalidData("vault credential is not UTF-8".to_string()))?;
            secrets.insert(
                (account_uuid, secret_type),
                SecretString::from(value.to_string()),
            );
        }
        Ok(secrets)
    }

    async fn unwrap_account_keys_for_kek(
        &self,
        kek: &[u8],
    ) -> Result<HashMap<String, Zeroizing<Vec<u8>>>> {
        let (user_id, _) = self.current_kek()?;
        self.unwrap_account_keys(user_id, kek).await
    }

    async fn load_user(&self) -> Result<Option<VaultUser>> {
        let row = self
            .database
            .connection()
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT id, username, kdf_salt, kdf_memory_kib, kdf_iterations,
                        kdf_parallelism, verifier_nonce, verifier_ciphertext
                 FROM vault_users ORDER BY id LIMIT 1",
            ))
            .await
            .map_err(|error| Error::Database(format!("load vault user: {error}")))?;
        row.map(user_from_row).transpose()
    }

    async fn load_user_by_name(&self, username: &str) -> Result<Option<VaultUser>> {
        let username = username.trim();
        let row = self
            .database
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT id, username, kdf_salt, kdf_memory_kib, kdf_iterations,
                        kdf_parallelism, verifier_nonce, verifier_ciphertext
                 FROM vault_users WHERE username = ?",
                vec![username.into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("load vault user: {error}")))?;
        row.map(user_from_row).transpose()
    }

    async fn load_user_by_id(&self, user_id: i64) -> Result<Option<VaultUser>> {
        let row = self
            .database
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT id, username, kdf_salt, kdf_memory_kib, kdf_iterations,
                        kdf_parallelism, verifier_nonce, verifier_ciphertext
                 FROM vault_users WHERE id = ?",
                vec![user_id.into()],
            ))
            .await
            .map_err(|error| Error::Database(format!("load vault user: {error}")))?;
        row.map(user_from_row).transpose()
    }
}

fn user_from_row(row: sea_orm::QueryResult) -> Result<VaultUser> {
    let salt: Vec<u8> = row
        .try_get("", "kdf_salt")
        .map_err(|error| Error::Database(format!("decode vault salt: {error}")))?;
    let verifier_nonce: Vec<u8> = row
        .try_get("", "verifier_nonce")
        .map_err(|error| Error::Database(format!("decode verifier nonce: {error}")))?;
    let verifier_ciphertext: Vec<u8> = row
        .try_get("", "verifier_ciphertext")
        .map_err(|error| Error::Database(format!("decode verifier: {error}")))?;
    Ok(VaultUser {
        id: row
            .try_get("", "id")
            .map_err(|error| Error::Database(format!("decode vault user id: {error}")))?,
        username: row
            .try_get("", "username")
            .map_err(|error| Error::Database(format!("decode vault username: {error}")))?,
        salt,
        params: VaultKdfParams {
            memory_kib: u32::try_from(
                row.try_get::<i64>("", "kdf_memory_kib")
                    .map_err(|error| Error::Database(format!("decode KDF memory: {error}")))?,
            )
            .map_err(|_| Error::InvalidData("invalid KDF memory cost".to_string()))?,
            iterations: u32::try_from(
                row.try_get::<i64>("", "kdf_iterations")
                    .map_err(|error| Error::Database(format!("decode KDF iterations: {error}")))?,
            )
            .map_err(|_| Error::InvalidData("invalid KDF iteration count".to_string()))?,
            parallelism: u32::try_from(
                row.try_get::<i64>("", "kdf_parallelism")
                    .map_err(|error| Error::Database(format!("decode KDF parallelism: {error}")))?,
            )
            .map_err(|_| Error::InvalidData("invalid KDF parallelism".to_string()))?,
        },
        verifier_nonce,
        verifier_ciphertext,
    })
}

fn validate_username(username: &str) -> Result<()> {
    let username = username.trim();
    if username.is_empty() || username.len() > 64 {
        return Err(Error::InvalidData(
            "vault username must contain 1 to 64 characters".to_string(),
        ));
    }
    if !username.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | '@')
    }) {
        return Err(Error::InvalidData(
            "vault username contains unsupported characters".to_string(),
        ));
    }
    Ok(())
}

struct VaultUser {
    id: i64,
    username: String,
    salt: Vec<u8>,
    params: VaultKdfParams,
    verifier_nonce: Vec<u8>,
    verifier_ciphertext: Vec<u8>,
}

fn random_bytes(length: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; length];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

fn derive_key(
    passphrase: &SecretString,
    salt: &[u8],
    params: VaultKdfParams,
) -> Result<Zeroizing<Vec<u8>>> {
    let params = Params::new(
        params.memory_kib,
        params.iterations,
        params.parallelism,
        Some(KEY_LEN),
    )
    .map_err(|error| Error::Config(format!("invalid vault KDF parameters: {error}")))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new(vec![0u8; KEY_LEN]);
    argon
        .hash_password_into(passphrase.expose_secret().as_bytes(), salt, &mut key)
        .map_err(|error| Error::Config(format!("derive vault key: {error}")))?;
    Ok(key)
}

fn encrypt(key: &[u8], nonce: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|_| Error::Config("invalid vault encryption key".to_string()))?;
    cipher
        .encrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| Error::InvalidData("vault encryption failed".to_string()))
}

fn decrypt(key: &[u8], nonce: &[u8], ciphertext: &[u8], aad: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|_| Error::Config("invalid vault encryption key".to_string()))?;
    let plaintext = cipher
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| Error::InvalidData("vault decryption failed".to_string()))?;
    Ok(Zeroizing::new(plaintext))
}

fn verifier_aad(user_id: i64, username: &str) -> Vec<u8> {
    format!("imapcacheproxy:vault:user:{user_id}:{username}").into_bytes()
}

fn account_key_aad(user_id: i64, account_uuid: &str, key_version: i32) -> Vec<u8> {
    format!("imapcacheproxy:vault:key:{user_id}:{account_uuid}:{key_version}").into_bytes()
}

fn secret_aad(account_uuid: &str, secret_type: SecretType, key_version: i32) -> Vec<u8> {
    format!(
        "imapcacheproxy:vault:secret:{account_uuid}:{}:{key_version}",
        secret_type.as_str()
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::database::DatabaseConfig;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-vault-{}-{}",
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

    async fn vault() -> (Vault, TestDir) {
        let dir = TestDir::new();
        let database = Arc::new(
            Database::connect(&DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap())
                .await
                .unwrap(),
        );
        database.run_migrations().await.unwrap();
        (
            Vault::new(database).with_kdf_params(VaultKdfParams::testing()),
            dir,
        )
    }

    #[tokio::test]
    async fn multi_user_unlock_isolation_removal_and_rotation() {
        let dir = TestDir::new();
        let database = Arc::new(
            Database::connect(&DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap())
                .await
                .unwrap(),
        );
        database.run_migrations().await.unwrap();
        let vault = Vault::new(Arc::clone(&database)).with_kdf_params(VaultKdfParams::testing());
        let alice = SecretString::from("alice-passphrase");
        let bob = SecretString::from("bob-passphrase");
        vault.initialize_user("alice", &alice).await.unwrap();
        vault
            .store_secret(
                "account-a",
                SecretType::Password,
                &SecretString::from("alice-secret-a"),
            )
            .await
            .unwrap();
        vault.add_user("bob", &bob).await.unwrap();
        assert_eq!(vault.users().await.unwrap().len(), 2);
        vault
            .store_secret(
                "account-b",
                SecretType::Password,
                &SecretString::from("alice-secret-b"),
            )
            .await
            .unwrap();

        vault.lock();
        vault.unlock_as(Some("bob"), &bob).await.unwrap();
        assert_eq!(
            vault
                .load_secret("account-a", SecretType::Password)
                .await
                .unwrap()
                .unwrap()
                .expose_secret(),
            "alice-secret-a"
        );
        assert!(vault
            .load_secret("account-b", SecretType::Password)
            .await
            .unwrap()
            .is_none());
        assert!(matches!(
            vault
                .store_secret(
                    "account-b",
                    SecretType::Password,
                    &SecretString::from("bob-secret-b"),
                )
                .await,
            Err(Error::Authentication(_))
        ));
        assert!(matches!(
            vault.delete_account("account-b").await,
            Err(Error::Authentication(_))
        ));

        vault.lock();
        vault.unlock_as(Some("alice"), &alice).await.unwrap();
        vault.revoke_account("bob", "account-a").await.unwrap();
        vault.lock();
        vault.unlock_as(Some("bob"), &bob).await.unwrap();
        assert!(vault
            .load_secret("account-a", SecretType::Password)
            .await
            .unwrap()
            .is_none());
        vault.lock();
        vault.unlock_as(Some("alice"), &alice).await.unwrap();
        vault.grant_account("bob", "account-a", &bob).await.unwrap();
        vault.lock();
        vault.unlock_as(Some("bob"), &bob).await.unwrap();
        assert_eq!(
            vault
                .load_secret("account-a", SecretType::Password)
                .await
                .unwrap()
                .unwrap()
                .expose_secret(),
            "alice-secret-a"
        );

        vault.lock();
        vault.unlock_as(Some("alice"), &alice).await.unwrap();
        vault.remove_user("bob").await.unwrap();
        assert_eq!(vault.users().await.unwrap().len(), 1);
        vault.lock();
        assert!(vault.unlock_as(Some("bob"), &bob).await.is_err());

        vault.unlock_as(Some("alice"), &alice).await.unwrap();
        vault.add_user("bob", &bob).await.unwrap();
        let new_bob = SecretString::from("new-bob-passphrase");
        vault
            .change_user_passphrase("bob", &bob, &new_bob)
            .await
            .unwrap();
        vault.lock();
        assert!(vault.unlock_as(Some("bob"), &bob).await.is_err());
        vault.unlock_as(Some("bob"), &new_bob).await.unwrap();
        assert_eq!(
            vault
                .load_secret("account-b", SecretType::Password)
                .await
                .unwrap()
                .unwrap()
                .expose_secret(),
            "alice-secret-b"
        );

        vault.lock();
        vault.unlock_as(Some("alice"), &alice).await.unwrap();
        assert_eq!(
            vault
                .load_secret("account-b", SecretType::Password)
                .await
                .unwrap()
                .unwrap()
                .expose_secret(),
            "alice-secret-b"
        );
    }

    #[tokio::test]
    async fn account_secrets_are_unrecoverable_without_any_key_wrap() {
        let dir = TestDir::new();
        let database = Arc::new(
            Database::connect(&DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap())
                .await
                .unwrap(),
        );
        database.run_migrations().await.unwrap();
        let vault = Vault::new(Arc::clone(&database)).with_kdf_params(VaultKdfParams::testing());
        let passphrase = SecretString::from("passphrase");
        vault.initialize_user("alice", &passphrase).await.unwrap();
        vault
            .store_secret(
                "account-a",
                SecretType::Password,
                &SecretString::from("old-secret"),
            )
            .await
            .unwrap();
        database
            .connection()
            .execute_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "DELETE FROM vault_account_keys WHERE account_uuid = 'account-a'",
            ))
            .await
            .unwrap();
        vault.lock();
        vault.unlock_as(Some("alice"), &passphrase).await.unwrap();
        assert!(vault
            .load_secret("account-a", SecretType::Password)
            .await
            .unwrap()
            .is_none());
        vault
            .store_secret(
                "account-a",
                SecretType::Password,
                &SecretString::from("new-secret"),
            )
            .await
            .unwrap();
        assert_eq!(
            vault
                .load_secret("account-a", SecretType::Password)
                .await
                .unwrap()
                .unwrap()
                .expose_secret(),
            "new-secret"
        );
    }

    #[tokio::test]
    async fn refresh_loads_keys_created_by_another_vault_instance() {
        let dir = TestDir::new();
        let database = Arc::new(
            Database::connect(&DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap())
                .await
                .unwrap(),
        );
        database.run_migrations().await.unwrap();
        let first = Vault::new(Arc::clone(&database)).with_kdf_params(VaultKdfParams::testing());
        let second = Vault::new(database).with_kdf_params(VaultKdfParams::testing());
        let passphrase = SecretString::from("passphrase");
        first.initialize(&passphrase).await.unwrap();
        second.unlock(&passphrase).await.unwrap();

        first
            .store_secret(
                "account-uuid",
                SecretType::Password,
                &SecretString::from("first-secret"),
            )
            .await
            .unwrap();
        second.refresh().await.unwrap();
        second
            .store_secret(
                "account-uuid",
                SecretType::Password,
                &SecretString::from("second-secret"),
            )
            .await
            .unwrap();

        first.lock();
        first.unlock(&passphrase).await.unwrap();
        let loaded = first
            .load_secret("account-uuid", SecretType::Password)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.expose_secret(), "second-secret");
    }

    #[tokio::test]
    async fn plaintext_secrets_are_not_written_to_database_files() {
        let (vault, dir) = vault().await;
        let passphrase = SecretString::from("passphrase-marker-12345");
        vault.initialize(&passphrase).await.unwrap();
        let secret = SecretString::from("plaintext-secret-marker-67890");
        vault
            .store_secret("account-uuid", SecretType::Password, &secret)
            .await
            .unwrap();
        for entry in fs::read_dir(&dir.0).unwrap() {
            let path = entry.unwrap().path();
            if !path.is_file() {
                continue;
            }
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes
                    .windows(secret.expose_secret().len())
                    .any(|window| window == secret.expose_secret().as_bytes()),
                "plaintext secret found in {}",
                path.display()
            );
            assert!(
                !bytes
                    .windows(passphrase.expose_secret().len())
                    .any(|window| window == passphrase.expose_secret().as_bytes()),
                "plaintext passphrase found in {}",
                path.display()
            );
        }
    }

    #[tokio::test]
    async fn round_trip_wrong_passphrase_and_lock() {
        let (vault, _dir) = vault().await;
        let passphrase = SecretString::from("correct horse battery staple");
        vault.initialize(&passphrase).await.unwrap();
        assert!(vault.is_unlocked());

        let secret = SecretString::from("upstream-password");
        vault
            .store_secret("account-uuid", SecretType::Password, &secret)
            .await
            .unwrap();
        let loaded = vault
            .load_secret("account-uuid", SecretType::Password)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.expose_secret(), "upstream-password");

        vault.lock();
        assert!(matches!(
            vault
                .load_secret("account-uuid", SecretType::Password)
                .await,
            Err(Error::Authentication(_))
        ));
        assert!(matches!(
            vault.unlock(&SecretString::from("wrong passphrase")).await,
            Err(Error::Authentication(_))
        ));
        vault.unlock(&passphrase).await.unwrap();
        let loaded = vault
            .load_secret("account-uuid", SecretType::Password)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.expose_secret(), "upstream-password");
    }

    #[tokio::test]
    async fn tampered_ciphertext_is_rejected() {
        let (vault, _dir) = vault().await;
        let passphrase = SecretString::from("passphrase");
        vault.initialize(&passphrase).await.unwrap();
        vault
            .store_secret(
                "account-uuid",
                SecretType::Password,
                &SecretString::from("secret"),
            )
            .await
            .unwrap();
        vault
            .database
            .connection()
            .execute_unprepared(
                "UPDATE vault_credentials SET ciphertext = X'00' WHERE account_uuid = 'account-uuid'",
            )
            .await
            .unwrap();
        vault.lock();
        assert!(matches!(
            vault.unlock(&passphrase).await,
            Err(Error::InvalidData(_))
        ));
    }

    #[tokio::test]
    async fn passphrase_rotation_rewraps_keys_without_reencrypting_secrets() {
        let (vault, _dir) = vault().await;
        let old = SecretString::from("old passphrase");
        let new = SecretString::from("new passphrase");
        vault.initialize(&old).await.unwrap();
        vault
            .store_secret(
                "account-uuid",
                SecretType::Password,
                &SecretString::from("secret"),
            )
            .await
            .unwrap();
        let before = vault
            .database
            .connection()
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT ciphertext FROM vault_credentials WHERE account_uuid = 'account-uuid'",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<Vec<u8>>("", "ciphertext")
            .unwrap();

        vault.rotate_passphrase(&old, &new).await.unwrap();
        let after = vault
            .database
            .connection()
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT ciphertext FROM vault_credentials WHERE account_uuid = 'account-uuid'",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<Vec<u8>>("", "ciphertext")
            .unwrap();
        assert_eq!(before, after);

        vault.lock();
        assert!(vault.unlock(&old).await.is_err());
        vault.unlock(&new).await.unwrap();
        assert_eq!(
            vault
                .load_secret("account-uuid", SecretType::Password)
                .await
                .unwrap()
                .unwrap()
                .expose_secret(),
            "secret"
        );
    }

    #[tokio::test]
    async fn status_never_contains_secret_material() {
        let (vault, _dir) = vault().await;
        vault
            .initialize(&SecretString::from("passphrase"))
            .await
            .unwrap();
        vault
            .store_secret(
                "account-uuid",
                SecretType::Password,
                &SecretString::from("super-secret-value"),
            )
            .await
            .unwrap();
        let status = vault.status().await.unwrap();
        let debug = format!("{status:?}");
        assert!(!debug.contains("super-secret-value"));
        assert!(status.configured);
        assert!(status.unlocked);
        assert_eq!(status.users, 1);
        assert_eq!(status.credentials, 1);
    }
}
