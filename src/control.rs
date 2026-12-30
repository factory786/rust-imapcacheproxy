//! Local Unix-domain control plane for runtime account management.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::auth::{
    AuthMethod, AuthState, CredentialKind, CredentialStore, OAuthMetadata, StoredCredential,
};
use crate::auth_attention::AuthAttention;
use crate::config::PolicyRegistry;
use crate::config::{
    AccountConfig, AccountLifecycle, Config, GlobalSyncPolicyConfig, SecurityMode,
    SyncPolicyConfig, UpstreamConfig,
};
use crate::database::Database;
use crate::error::{Error, Result};
use crate::keyring::PasswordVault;
use crate::mailbox::{AccountId, AuthReference};
use crate::server::EnvPasswordAuthenticator;
use crate::storage::{recover_storage, MessageStore};
use crate::sync::epoch_seconds;
use crate::upstream::scheduler::{SyncJobKind, SyncScheduler};
use crate::upstream::{
    AccountEndpointConfig, CredentialProvider, ImapUpstream, SessionPool, TlsConnectorFactory,
    UpstreamConnectionConfig, UpstreamCredential, DEFAULT_CONNECTION_TIMEOUT,
};

const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// Account definition accepted by the control socket.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSpec {
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_security")]
    pub security: String,
    pub username: String,
    pub auth_reference: String,
    #[serde(default)]
    pub tls_server_name: Option<String>,
    #[serde(default)]
    pub allow_plaintext: bool,
    #[serde(default = "default_connection_limit")]
    pub connection_limit: u16,
    #[serde(default = "default_backoff_seconds")]
    pub backoff_seconds: u64,
    #[serde(default = "default_lifecycle")]
    pub lifecycle: String,
    #[serde(default)]
    pub cached_only_serving: bool,
    #[serde(default = "default_auth_prompt")]
    pub auth_prompt: String,
}

fn default_port() -> u16 {
    993
}

fn default_security() -> String {
    "tls".to_string()
}

fn default_connection_limit() -> u16 {
    1
}

fn default_backoff_seconds() -> u64 {
    30
}

fn default_lifecycle() -> String {
    "active".to_string()
}

fn default_auth_prompt() -> String {
    "ask".to_string()
}

impl AccountSpec {
    pub fn into_config(self) -> Result<AccountConfig> {
        Ok(AccountConfig {
            uuid: String::new(),
            lifecycle: self.lifecycle.parse()?,
            name: self.name,
            upstream: UpstreamConfig {
                host: self.host,
                port: self.port,
                security: parse_security(&self.security)?,
                username: self.username,
            },
            auth_reference: self.auth_reference,
            tls_server_name: self.tls_server_name,
            allow_plaintext: self.allow_plaintext,
            connection_limit: self.connection_limit,
            backoff: Duration::from_secs(self.backoff_seconds),
            cached_only_serving: self.cached_only_serving,
            auth_prompt: self.auth_prompt.parse()?,
            sync_policy: SyncPolicyConfig::default(),
            local_move_policy: Default::default(),
            retention: Default::default(),
            mailbox_policies: Vec::new(),
            smtp: None,
        })
    }
}

fn parse_security(value: &str) -> Result<SecurityMode> {
    match value {
        "tls" | "implicit" => Ok(SecurityMode::Tls),
        "starttls" | "start_tls" => Ok(SecurityMode::StartTls),
        "plaintext" | "none" => Ok(SecurityMode::Plaintext),
        other => Err(Error::Config(format!(
            "unknown account security mode: {other}"
        ))),
    }
}

/// Request accepted by the control socket.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum ControlRequest {
    Status,
    Reload,
    AddAccount {
        account: AccountSpec,
    },
    SetLifecycle {
        name: String,
        lifecycle: String,
    },
    SetCachedOnlyServing {
        name: String,
        enabled: bool,
    },
    SetAuthPrompt {
        name: String,
        mode: String,
    },
    PurgeAccount {
        name: String,
    },
    SetCredential {
        name: String,
        method: String,
        secret: Option<String>,
        certificate: Option<String>,
        oauth_token_endpoint: Option<String>,
        oauth_client_id: Option<String>,
        oauth_scope: Option<String>,
        #[serde(default)]
        save_password: bool,
    },
    /// Save an already verified password in the system keyring.
    SavePassword {
        name: String,
        secret: String,
    },
    ClearCredential {
        name: String,
    },
    SetAccountAuth {
        name: String,
        method: String,
        state: String,
    },
    SyncNow {
        account: Option<String>,
    },
}

impl std::fmt::Debug for ControlRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Status => "Status",
            Self::Reload => "Reload",
            Self::AddAccount { .. } => "AddAccount",
            Self::SetLifecycle { .. } => "SetLifecycle",
            Self::SetCachedOnlyServing { .. } => "SetCachedOnlyServing",
            Self::SetAuthPrompt { .. } => "SetAuthPrompt",
            Self::PurgeAccount { .. } => "PurgeAccount",
            Self::SetCredential { .. } => "SetCredential(<redacted>)",
            Self::SavePassword { .. } => "SavePassword(<redacted>)",
            Self::ClearCredential { .. } => "ClearCredential",
            Self::SetAccountAuth { .. } => "SetAccountAuth",
            Self::SyncNow { .. } => "SyncNow",
        };
        formatter.write_str(name)
    }
}

/// Account state returned by a status request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountStatus {
    pub name: String,
    pub uuid: String,
    pub lifecycle: String,
    pub status: String,
    pub cached_only_serving: bool,
    pub credential_available: bool,
    /// A password for this account is stored in the system keyring.
    #[serde(default)]
    pub password_stored: bool,
}

/// Server state returned by a status request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlStatus {
    pub running: bool,
    pub pid: u32,
    pub local_user: String,
    pub cached_only_serving: bool,
    pub accounts: Vec<AccountStatus>,
    #[serde(default)]
    pub scheduler_running: bool,
    #[serde(default)]
    pub registered_accounts: usize,
    #[serde(default)]
    pub queued_jobs: usize,
    #[serde(default)]
    pub active_jobs: usize,
    #[serde(default)]
    pub sync_control_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_request: Option<SyncRequestStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_password: Option<bool>,
    /// The verified login used a password that is not saved yet, so the
    /// operator can be asked whether to save it.
    #[serde(default)]
    pub save_password_offer: bool,
}

/// Result of a manual synchronization request.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncRequestStatus {
    pub queued: usize,
    pub already_running: usize,
}

/// Response returned for every control request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<ControlStatus>,
}

impl ControlResponse {
    fn success(status: ControlStatus) -> Self {
        Self {
            ok: true,
            error: None,
            status: Some(status),
        }
    }

    fn error(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            status: None,
        }
    }
}

struct CredentialInput {
    name: String,
    method: String,
    secret: Option<String>,
    certificate: Option<String>,
    oauth_token_endpoint: Option<String>,
    oauth_client_id: Option<String>,
    oauth_scope: Option<String>,
    save_password: bool,
}

/// Shared runtime state updated by control requests.
#[allow(dead_code)]
pub struct ControlRuntime {
    database: Arc<Database>,
    store: Arc<dyn MessageStore>,
    auth: Arc<EnvPasswordAuthenticator>,
    scheduler: Option<Arc<SyncScheduler>>,
    policies: Arc<RwLock<PolicyRegistry>>,
    local_user: String,
    global_retention: Option<Duration>,
    reload_source: Option<std::path::PathBuf>,
    reload_source_is_config: bool,
    cached_only_serving_allowed: bool,
    credentials: Arc<dyn CredentialProvider>,
    credential_store: Arc<CredentialStore>,
    sessions: Arc<SessionPool>,
    tls: Arc<TlsConnectorFactory>,
    password_vault: Arc<dyn PasswordVault>,
    attention: Option<Arc<AuthAttention>>,
    secret_memory_ttl: AtomicU64,
}

/// Dependencies supplied to the runtime control plane.
pub struct ControlRuntimeConfig {
    pub database: Arc<Database>,
    pub store: Arc<dyn MessageStore>,
    pub auth: Arc<EnvPasswordAuthenticator>,
    pub scheduler: Option<Arc<SyncScheduler>>,
    pub policies: Arc<RwLock<PolicyRegistry>>,
    pub local_user: String,
    pub global_retention: Option<Duration>,
    /// Configuration source used to refresh global policy defaults on reload.
    pub reload_source: Option<std::path::PathBuf>,
    pub reload_source_is_config: bool,
    pub cached_only_serving_allowed: bool,
    pub credentials: Arc<dyn CredentialProvider>,
    pub credential_store: Arc<CredentialStore>,
    pub sessions: Arc<SessionPool>,
    pub tls: Arc<TlsConnectorFactory>,
    pub password_vault: Arc<dyn PasswordVault>,
    pub attention: Option<Arc<AuthAttention>>,
    pub secret_memory_ttl: Duration,
}

impl ControlRuntime {
    pub fn new(config: ControlRuntimeConfig) -> Self {
        Self {
            database: config.database,
            store: config.store,
            auth: config.auth,
            scheduler: config.scheduler,
            policies: config.policies,
            local_user: config.local_user,
            global_retention: config.global_retention,
            reload_source: config.reload_source,
            reload_source_is_config: config.reload_source_is_config,
            cached_only_serving_allowed: config.cached_only_serving_allowed,
            credentials: config.credentials,
            credential_store: config.credential_store,
            sessions: config.sessions,
            tls: config.tls,
            password_vault: config.password_vault,
            attention: config.attention,
            secret_memory_ttl: AtomicU64::new(config.secret_memory_ttl.as_secs()),
        }
    }

    pub fn secret_memory_ttl(&self) -> Duration {
        Duration::from_secs(self.secret_memory_ttl.load(Ordering::SeqCst))
    }

    pub async fn handle(&self, request: ControlRequest) -> ControlResponse {
        match self.apply(request).await {
            Ok(status) => ControlResponse::success(status),
            Err(error) => ControlResponse::error(error.to_string()),
        }
    }

    async fn apply(&self, request: ControlRequest) -> Result<ControlStatus> {
        match request {
            ControlRequest::Status => self.status().await,
            ControlRequest::Reload => self.reload().await,
            ControlRequest::AddAccount { account } => {
                self.database
                    .sync_accounts(&[account.into_config()?])
                    .await?;
                self.reload().await
            }
            ControlRequest::SetLifecycle { name, lifecycle } => {
                let lifecycle: AccountLifecycle = lifecycle.parse()?;
                self.database
                    .set_account_lifecycle(&name, lifecycle)
                    .await?;
                self.reload().await
            }
            ControlRequest::SetCachedOnlyServing { name, enabled } => {
                self.database
                    .set_cached_only_serving(&name, enabled)
                    .await?;
                self.reload().await
            }
            ControlRequest::SetAuthPrompt { name, mode } => {
                self.database.set_auth_prompt(&name, mode.parse()?).await?;
                self.reload().await
            }
            ControlRequest::SetCredential {
                name,
                method,
                secret,
                certificate,
                oauth_token_endpoint,
                oauth_client_id,
                oauth_scope,
                save_password,
            } => {
                let status_name = name.clone();
                let result = self
                    .store_credential(CredentialInput {
                        name,
                        method,
                        secret,
                        certificate,
                        oauth_token_endpoint,
                        oauth_client_id,
                        oauth_scope,
                        save_password,
                    })
                    .await;
                if let Err(error) = &result {
                    if let Some(attention) = &self.attention {
                        attention
                            .credential_store_failed(&status_name, &error.to_string())
                            .await;
                    }
                }
                result
            }
            ControlRequest::SavePassword { name, secret } => {
                self.save_verified_password(&name, secret).await
            }
            ControlRequest::ClearCredential { name } => {
                let account = self.database.account_config_by_name(&name).await?;
                let reference = AuthReference::new(account.auth_reference)?
                    .as_str()
                    .to_string();
                self.credential_store.remove(&reference);
                if let Ok(account_id) = self.account_id(&name).await {
                    self.sessions.invalidate(account_id);
                }
                let method = self.database.account_auth_method(&name).await?;
                let mut warnings = Vec::new();
                if matches!(method, AuthMethod::Password | AuthMethod::Auto) {
                    if let Err(error) = self.password_vault.remove(&reference).await {
                        warnings.push(format!(
                            "saved password could not be removed from the system keyring: {error}"
                        ));
                    }
                }
                self.database
                    .set_account_auth(&name, method, AuthState::Pending)
                    .await?;
                self.credentials.invalidate().await;
                let mut status = self.reload().await?;
                status.warnings = warnings;
                Ok(status)
            }
            ControlRequest::SetAccountAuth {
                name,
                method,
                state,
            } => {
                self.database
                    .set_account_auth(&name, method.parse()?, state.parse()?)
                    .await?;
                if let Ok(account_id) = self.account_id(&name).await {
                    self.sessions.invalidate(account_id);
                }
                self.credentials.invalidate().await;
                self.reload().await
            }
            ControlRequest::PurgeAccount { name } => {
                self.database.purge_account(&name).await?;
                recover_storage(self.store.as_ref(), self.database.as_ref()).await?;
                self.reload().await
            }
            ControlRequest::SyncNow { account } => {
                let Some(scheduler) = &self.scheduler else {
                    return Err(Error::Config(
                        "synchronization scheduler is not running; restart the server and check its startup log"
                            .to_string(),
                    ));
                };
                let configs = self.database.account_configs().await?;
                let models = self.database.list_account_models().await?;
                let ids: Vec<(String, AccountId)> = models
                    .iter()
                    .map(|model| (model.local_name.clone(), AccountId::new(model.id as u64)))
                    .collect();
                let targets: Vec<&AccountConfig> = configs
                    .iter()
                    .filter(|config| {
                        matches!(config.lifecycle, AccountLifecycle::Active)
                            && account.as_ref().is_none_or(|name| name == &config.name)
                    })
                    .collect();
                if targets.is_empty() {
                    return Err(Error::NotFound(match account {
                        Some(name) => format!("no active account named {name}"),
                        None => "no active accounts are configured".to_string(),
                    }));
                }
                let now = epoch_seconds();
                let mut request = SyncRequestStatus::default();
                for config in targets {
                    let Some((_, id)) = ids.iter().find(|(name, _)| name == &config.name) else {
                        continue;
                    };
                    let Ok(reference) = AuthReference::new(&config.auth_reference) else {
                        continue;
                    };
                    if !self.credentials.is_authenticated(&reference).await {
                        if account.is_some() {
                            return Err(Error::Authentication(format!(
                                "account {} has no upstream credential; run auth start {}",
                                config.name, config.name
                            )));
                        }
                        continue;
                    }
                    if !scheduler.registered_accounts().contains(id) {
                        scheduler.register_account_with_backoff(
                            *id,
                            now,
                            config.backoff.as_secs().max(1),
                        );
                        request.queued += 1;
                    } else if scheduler.enqueue(*id, SyncJobKind::Manual, now) {
                        request.queued += 1;
                    } else {
                        request.already_running += 1;
                    }
                }
                if request.queued == 0 && request.already_running == 0 {
                    return Err(Error::Authentication(
                        "no account with an available credential was selected".to_string(),
                    ));
                }
                let mut status = self.status().await?;
                status.sync_request = Some(request);
                Ok(status)
            }
        }
    }

    pub async fn status(&self) -> Result<ControlStatus> {
        let models = self.database.list_account_models().await?;
        let mut accounts = Vec::with_capacity(models.len());
        for model in models {
            let reference = AuthReference::new(model.auth_reference.clone()).ok();
            let credential_available = match &reference {
                Some(reference) => self.credentials.is_authenticated(reference).await,
                None => false,
            };
            let password_stored = match &reference {
                Some(reference) => self.password_vault.contains(reference.as_str()).await,
                None => false,
            };
            accounts.push(AccountStatus {
                name: model.local_name,
                uuid: model.uuid,
                lifecycle: model.lifecycle,
                status: model.status,
                cached_only_serving: model.cached_only_serving,
                credential_available,
                password_stored,
            });
        }
        Ok(ControlStatus {
            running: true,
            pid: std::process::id(),
            local_user: self.local_user.clone(),
            cached_only_serving: self.cached_only_serving_allowed,
            accounts,
            scheduler_running: self.scheduler.is_some(),
            registered_accounts: self
                .scheduler
                .as_ref()
                .map_or(0, |scheduler| scheduler.registered_accounts().len()),
            queued_jobs: self
                .scheduler
                .as_ref()
                .map_or(0, |scheduler| scheduler.pending()),
            active_jobs: self
                .scheduler
                .as_ref()
                .map_or(0, |scheduler| scheduler.active_jobs()),
            sync_control_version: 1,
            sync_request: None,
            warnings: Vec::new(),
            saved_password: None,
            save_password_offer: false,
        })
    }

    async fn store_credential(&self, input: CredentialInput) -> Result<ControlStatus> {
        let CredentialInput {
            name,
            method,
            secret,
            certificate,
            oauth_token_endpoint,
            oauth_client_id,
            oauth_scope,
            save_password,
        } = input;
        let method: AuthMethod = method.parse()?;
        if method == AuthMethod::Kerberos {
            self.database
                .set_account_auth(&name, method, AuthState::Authenticated)
                .await?;
            self.database
                .set_account_lifecycle(&name, crate::config::AccountLifecycle::Active)
                .await?;
            let status = self.reload().await?;
            if let Some(attention) = &self.attention {
                attention.credential_stored(&name, method).await;
            }
            return Ok(status);
        }
        let secret =
            secrecy::SecretString::from(secret.ok_or_else(|| {
                Error::Authentication("an upstream secret is required".to_string())
            })?);
        let kind = if certificate.is_some() {
            CredentialKind::ClientCertificatePrivateKey
        } else if oauth_token_endpoint.is_some() || oauth_client_id.is_some() {
            CredentialKind::OAuthRefreshToken
        } else {
            CredentialKind::Password
        };
        let oauth = if kind == CredentialKind::OAuthRefreshToken {
            Some(OAuthMetadata {
                token_endpoint: oauth_token_endpoint
                    .ok_or_else(|| Error::Config("OAuth token endpoint is required".to_string()))?,
                client_id: oauth_client_id
                    .ok_or_else(|| Error::Config("OAuth client id is required".to_string()))?,
                scope: oauth_scope,
            })
        } else {
            None
        };
        let account = self.database.account_config_by_name(&name).await?;
        let reference = AuthReference::new(account.auth_reference.clone())?;
        let reference_string = reference.as_str().to_string();

        if kind == CredentialKind::Password
            && matches!(method, AuthMethod::Password | AuthMethod::Auto)
        {
            return self
                .adopt_verified_password(&name, &account, method, secret, save_password)
                .await;
        }

        self.credential_store.set(
            reference_string,
            StoredCredential {
                method,
                kind,
                secret,
                certificate: certificate.map(secrecy::SecretString::from),
                oauth,
            },
        )?;
        if let Ok(account_id) = self.account_id(&name).await {
            self.sessions.invalidate(account_id);
        }
        self.database
            .set_account_auth(&name, method, AuthState::Authenticated)
            .await?;
        self.database
            .set_account_lifecycle(&name, crate::config::AccountLifecycle::Active)
            .await?;
        self.credentials.invalidate().await;
        let status = self.reload().await?;
        if let Some(attention) = &self.attention {
            attention.credential_stored(&name, method).await;
        }
        Ok(status)
    }

    /// Verify a submitted password with one real login and keep only the
    /// authenticated session. The password is not put in the credential store.
    async fn adopt_verified_password(
        &self,
        name: &str,
        account: &AccountConfig,
        method: AuthMethod,
        secret: secrecy::SecretString,
        save_password: bool,
    ) -> Result<ControlStatus> {
        let reference = AuthReference::new(account.auth_reference.clone())?;
        let account_id = self.account_id(name).await?;
        let endpoint = endpoint_config(account);
        let connection = upstream_connection_config(account);
        let credential = match method {
            AuthMethod::Auto => UpstreamCredential::Auto {
                password: Some(secret.clone()),
                oauth: None,
                client_certificate: None,
            },
            _ => UpstreamCredential::Password(secret.clone()),
        };
        let session = match ImapUpstream::connect_with_credential(
            &connection,
            &account.upstream.username,
            credential,
            self.tls.as_ref(),
        )
        .await
        {
            Ok(session) => session,
            Err(error) => {
                if matches!(error, Error::Authentication(_)) {
                    self.credentials
                        .note_authentication_failure(&reference)
                        .await;
                    self.sessions.invalidate(account_id);
                    self.database
                        .set_account_auth(name, method, AuthState::Failed)
                        .await?;
                }
                return Err(error);
            }
        };
        self.sessions
            .adopt_authenticated(account_id, account.connection_limit, &endpoint, session)
            .await?;
        let mut warnings = Vec::new();
        let saved_password = if save_password {
            match self
                .password_vault
                .store(reference.as_str(), secret.clone())
                .await
            {
                Ok(()) => Some(true),
                Err(error) => {
                    warnings.push(format!(
                        "authentication succeeded, but the password could not be saved in the system keyring: {error}"
                    ));
                    Some(false)
                }
            }
        } else {
            None
        };
        let secret_memory_ttl = self.secret_memory_ttl();
        if secret_memory_ttl.is_zero() {
            self.credential_store.remove(reference.as_str());
        } else if let Err(error) = self.credential_store.set_with_ttl(
            reference.as_str(),
            StoredCredential::password(method, secret),
            Some(secret_memory_ttl),
        ) {
            warnings.push(format!(
                "authentication succeeded, but the password could not be retained in memory: {error}"
            ));
        }
        self.database
            .set_account_auth(name, method, AuthState::Authenticated)
            .await?;
        self.database
            .set_account_lifecycle(name, crate::config::AccountLifecycle::Active)
            .await?;
        self.credentials.invalidate().await;
        let mut status = self.reload().await?;
        status.save_password_offer = saved_password.is_none()
            && matches!(method, AuthMethod::Password | AuthMethod::Auto)
            && !self.password_vault.contains(reference.as_str()).await;
        status.warnings = warnings;
        status.saved_password = saved_password;
        if let Some(attention) = &self.attention {
            attention.credential_accepted(name, method).await;
        }
        Ok(status)
    }

    /// Save a password that a verified login already accepted.
    ///
    /// The operator answers the save offer after the login returns, so the
    /// client that still holds the credential sends it here. With retention
    /// disabled the server keeps no copy beyond the keyring write; with a
    /// positive TTL the verified password remains sealed until it expires.
    async fn save_verified_password(&self, name: &str, secret: String) -> Result<ControlStatus> {
        let account = self.database.account_config_by_name(name).await?;
        let method = self.database.account_auth_method(name).await?;
        if !matches!(method, AuthMethod::Password | AuthMethod::Auto) {
            return Err(Error::InvalidData(format!(
                "account {name} does not authenticate with a password"
            )));
        }
        let authenticated = self
            .database
            .list_account_auth()
            .await?
            .into_iter()
            .find(|record| record.name == name)
            .is_some_and(|record| record.state == AuthState::Authenticated.as_str());
        if !authenticated {
            return Err(Error::Authentication(format!(
                "account {name} has no verified login; run auth start {name} first"
            )));
        }
        let reference = AuthReference::new(account.auth_reference.clone())?;
        let stored = self
            .password_vault
            .store(reference.as_str(), secrecy::SecretString::from(secret))
            .await;
        let mut status = self.reload().await?;
        match stored {
            Ok(()) => status.saved_password = Some(true),
            Err(error) => {
                status.saved_password = Some(false);
                status.warnings.push(format!(
                    "the password could not be saved in the system keyring: {error}"
                ));
            }
        }
        Ok(status)
    }

    async fn account_id(&self, name: &str) -> Result<AccountId> {
        self.database
            .list_account_models()
            .await?
            .into_iter()
            .find(|model| model.local_name == name)
            .map(|model| AccountId::new(model.id as u64))
            .ok_or_else(|| Error::NotFound(format!("no account named {name}")))
    }

    async fn reload(&self) -> Result<ControlStatus> {
        let configs = self.database.account_configs().await?;
        let models = self.database.list_account_models().await?;
        let account_ids: Vec<(String, AccountId)> = models
            .iter()
            .map(|model| (model.local_name.clone(), AccountId::new(model.id as u64)))
            .collect();
        let allowed = configs
            .iter()
            .filter(|config| match config.lifecycle {
                AccountLifecycle::Active => true,
                AccountLifecycle::CachedOnly => {
                    self.cached_only_serving_allowed && config.cached_only_serving
                }
                AccountLifecycle::PendingAuth | AccountLifecycle::Disabled => false,
            })
            .filter_map(|config| {
                account_ids
                    .iter()
                    .find(|(name, _)| name == &config.name)
                    .map(|(_, id)| *id)
            })
            .collect::<Vec<_>>();
        self.auth.update_accounts(allowed);

        let configured: std::collections::HashSet<AccountId> =
            account_ids.iter().map(|(_, id)| *id).collect();
        self.sessions.retain_accounts(&configured);
        for config in &configs {
            let Some((_, id)) = account_ids.iter().find(|(name, _)| name == &config.name) else {
                continue;
            };
            self.sessions
                .retain_if_current(*id, config.connection_limit, &endpoint_config(config));
        }

        if let Some(scheduler) = &self.scheduler {
            for account in scheduler.registered_accounts() {
                scheduler.unregister_account(account);
            }
            for config in &configs {
                if !matches!(config.lifecycle, AccountLifecycle::Active) {
                    continue;
                }
                let Some((_, id)) = account_ids.iter().find(|(name, _)| name == &config.name)
                else {
                    continue;
                };
                let Ok(reference) = AuthReference::new(&config.auth_reference) else {
                    continue;
                };
                if !self.credentials.is_authenticated(&reference).await {
                    continue;
                }
                scheduler.register_account_with_backoff(
                    *id,
                    epoch_seconds(),
                    config.backoff.as_secs().max(1),
                );
            }
        }

        let (global_sync_policy, global_retention, secret_memory_ttl) = self.global_defaults()?;
        if let Some(ttl) = secret_memory_ttl {
            self.secret_memory_ttl
                .store(ttl.as_secs(), Ordering::SeqCst);
            if ttl.is_zero() {
                self.credential_store.clear_expiring();
            }
        }
        let updated = PolicyRegistry::from_account_configs_with_policy(
            &configs,
            &account_ids,
            global_sync_policy,
            global_retention,
        )?;
        *self
            .policies
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = updated;
        self.status().await
    }

    fn global_defaults(
        &self,
    ) -> Result<(GlobalSyncPolicyConfig, Option<Duration>, Option<Duration>)> {
        if self.reload_source_is_config {
            if let Some(source) = &self.reload_source {
                let config = crate::config::load_config_file(source)?;
                return Ok((
                    config.sync_policy,
                    config.retention.content_retention,
                    Some(config.secret_memory_ttl),
                ));
            }
        }
        let sync_policy = self
            .policies
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .global_sync_policy();
        Ok((sync_policy, self.global_retention, None))
    }
}

fn endpoint_config(account: &AccountConfig) -> AccountEndpointConfig {
    AccountEndpointConfig {
        host: account.upstream.host.clone(),
        port: account.upstream.port,
        username: account.upstream.username.clone(),
        auth_reference: account.auth_reference.clone(),
        tls_server_name: account.tls_server_name.clone(),
    }
}

fn upstream_connection_config(account: &AccountConfig) -> UpstreamConnectionConfig {
    UpstreamConnectionConfig {
        host: account.upstream.host.clone(),
        port: account.upstream.port,
        security: match account.upstream.security {
            SecurityMode::Tls => crate::mailbox::TlsMode::Implicit,
            SecurityMode::StartTls => crate::mailbox::TlsMode::StartTls,
            SecurityMode::Plaintext => crate::mailbox::TlsMode::Plaintext,
        },
        tls_server_name: account.tls_server_name.clone(),
        allow_plaintext: account.allow_plaintext,
        connection_timeout: DEFAULT_CONNECTION_TIMEOUT,
    }
}

/// Default control socket path.
pub fn default_socket_path(config: &Config) -> PathBuf {
    if let Some(path) = &config.control_socket {
        return path.clone();
    }
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(runtime_dir)
            .join("imapcacheproxy")
            .join("control.sock");
    }
    config
        .database_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("control.sock")
}

/// Create and restrict the control socket before the server starts serving.
pub fn bind(path: &Path) -> Result<UnixListener> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            Error::Config(format!(
                "create control socket directory {}: {error}",
                parent.display()
            ))
        })?;
    }
    if path.exists() {
        std::fs::remove_file(path).map_err(|error| {
            Error::Config(format!(
                "remove stale control socket {}: {error}",
                path.display()
            ))
        })?;
    }
    let listener = UnixListener::bind(path).map_err(|error| {
        Error::Config(format!("bind control socket {}: {error}", path.display()))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(
            |error| {
                Error::Config(format!(
                    "restrict control socket {}: {error}",
                    path.display()
                ))
            },
        )?;
    }
    Ok(listener)
}

/// Serve control requests until the task is aborted.
pub async fn serve(path: PathBuf, runtime: Arc<ControlRuntime>) -> Result<()> {
    let listener = bind(&path)?;
    serve_listener(listener, runtime).await
}

/// Accept control connections on an already-bound socket.
pub async fn serve_listener(listener: UnixListener, runtime: Arc<ControlRuntime>) -> Result<()> {
    loop {
        let (stream, _) = listener
            .accept()
            .await
            .map_err(|error| Error::Network(format!("accept control connection: {error}")))?;
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            if !same_user(&stream) {
                log::warn!("rejected control connection from a different user");
                return;
            }
            if let Err(error) = handle_connection(stream, runtime).await {
                log::warn!("control connection failed: {error}");
            }
        });
    }
}

async fn handle_connection(stream: UnixStream, runtime: Arc<ControlRuntime>) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|error| Error::Network(format!("read control request: {error}")))?
    {
        if line.len() > MAX_REQUEST_BYTES {
            let response = ControlResponse::error("control request is too large");
            write_response(&mut write, &response).await?;
            continue;
        }
        let response = match serde_json::from_str::<ControlRequest>(&line) {
            Ok(request) => runtime.handle(request).await,
            Err(error) => ControlResponse::error(format!("invalid control request: {error}")),
        };
        write_response(&mut write, &response).await?;
    }
    Ok(())
}

async fn write_response(
    write: &mut tokio::net::unix::OwnedWriteHalf,
    response: &ControlResponse,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(response)
        .map_err(|error| Error::InvalidData(format!("serialize control response: {error}")))?;
    bytes.push(b'\n');
    write
        .write_all(&bytes)
        .await
        .map_err(|error| Error::Network(format!("write control response: {error}")))
}

/// Send one request and read one response.
pub async fn request(path: &Path, request: &ControlRequest) -> Result<ControlResponse> {
    let mut stream = UnixStream::connect(path).await.map_err(|error| {
        Error::Network(format!(
            "connect control socket {}: {error}",
            path.display()
        ))
    })?;
    let mut bytes = serde_json::to_vec(request)
        .map_err(|error| Error::InvalidData(format!("serialize control request: {error}")))?;
    bytes.push(b'\n');
    stream
        .write_all(&bytes)
        .await
        .map_err(|error| Error::Network(format!("write control request: {error}")))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .map_err(|_| Error::Network("control request timed out".to_string()))?
        .map_err(|error| Error::Network(format!("read control response: {error}")))?;
    serde_json::from_str(&line)
        .map_err(|error| Error::InvalidData(format!("parse control response: {error}")))
}

/// Send a request when the socket exists, otherwise return `None`.
pub async fn try_request(path: &Path, request: &ControlRequest) -> Result<Option<ControlResponse>> {
    if !path.exists() {
        return Ok(None);
    }
    crate::control::request(path, request).await.map(Some)
}

fn same_user(stream: &UnixStream) -> bool {
    let Ok(credentials) = stream.peer_cred() else {
        return false;
    };
    // SAFETY: geteuid has no preconditions and does not dereference pointers.
    let uid = unsafe { libc::geteuid() };
    peer_is_allowed(credentials.uid(), uid)
}

fn peer_is_allowed(peer_uid: u32, current_uid: u32) -> bool {
    peer_uid == current_uid
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::config::PolicyRegistry;
    use crate::database::DatabaseConfig;
    use crate::server::LocalAuthenticator;
    use crate::upstream::scheduler::SchedulerConfig;

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-control-{}-{}",
                std::process::id(),
                nonce
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn runtime(dir: &TestDir) -> Arc<ControlRuntime> {
        runtime_with_reload_source(dir, None).await
    }

    async fn runtime_with_reload_source(
        dir: &TestDir,
        reload_source: Option<PathBuf>,
    ) -> Arc<ControlRuntime> {
        let reload_source_is_config = reload_source.is_some();
        let database =
            Database::connect(&DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap())
                .await
                .unwrap();
        database.run_migrations().await.unwrap();
        let database = Arc::new(database);
        let auth = Arc::new(EnvPasswordAuthenticator::new("local", "secret", Vec::new()).unwrap());
        let scheduler = Arc::new(SyncScheduler::new(SchedulerConfig::default()));
        let store: Arc<dyn MessageStore> =
            Arc::new(crate::storage::FilesystemMessageStore::open(dir.0.join("messages")).unwrap());
        let policies = Arc::new(RwLock::new(
            PolicyRegistry::from_account_configs(&[], &[], None).unwrap(),
        ));
        let credential_store = Arc::new(CredentialStore::new());
        Arc::new(ControlRuntime::new(ControlRuntimeConfig {
            database: Arc::clone(&database),
            store,
            auth,
            scheduler: Some(scheduler),
            policies,
            local_user: "local".to_string(),
            global_retention: None,
            reload_source,
            reload_source_is_config,
            cached_only_serving_allowed: false,
            credentials: Arc::new(crate::upstream::PromptCredentialProvider::new(Arc::clone(
                &credential_store,
            ))),
            credential_store,
            sessions: Arc::new(SessionPool::new()),
            tls: Arc::new(TlsConnectorFactory::from_system(None).unwrap()),
            password_vault: Arc::new(crate::keyring::NoPasswordVault),
            attention: None,
            secret_memory_ttl: Duration::ZERO,
        }))
    }

    async fn runtime_without_scheduler(dir: &TestDir) -> Arc<ControlRuntime> {
        let database =
            Database::connect(&DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap())
                .await
                .unwrap();
        database.run_migrations().await.unwrap();
        let database = Arc::new(database);
        let auth = Arc::new(EnvPasswordAuthenticator::new("local", "secret", Vec::new()).unwrap());
        let store: Arc<dyn MessageStore> =
            Arc::new(crate::storage::FilesystemMessageStore::open(dir.0.join("messages")).unwrap());
        let policies = Arc::new(RwLock::new(
            PolicyRegistry::from_account_configs(&[], &[], None).unwrap(),
        ));
        let credential_store = Arc::new(CredentialStore::new());
        Arc::new(ControlRuntime::new(ControlRuntimeConfig {
            database: Arc::clone(&database),
            store,
            auth,
            scheduler: None,
            policies,
            local_user: "local".to_string(),
            global_retention: None,
            reload_source: None,
            reload_source_is_config: false,
            cached_only_serving_allowed: false,
            credentials: Arc::new(crate::upstream::PromptCredentialProvider::new(Arc::clone(
                &credential_store,
            ))),
            credential_store,
            sessions: Arc::new(SessionPool::new()),
            tls: Arc::new(TlsConnectorFactory::from_system(None).unwrap()),
            password_vault: Arc::new(crate::keyring::NoPasswordVault),
            attention: None,
            secret_memory_ttl: Duration::ZERO,
        }))
    }

    fn spec(name: &str) -> AccountSpec {
        AccountSpec {
            name: name.to_string(),
            host: "imap.example.com".to_string(),
            port: 993,
            security: "tls".to_string(),
            username: format!("{name}@example.com"),
            auth_reference: format!("{name}-credentials"),
            tls_server_name: None,
            allow_plaintext: false,
            connection_limit: 1,
            backoff_seconds: 30,
            lifecycle: "active".to_string(),
            cached_only_serving: false,
            auth_prompt: "ask".to_string(),
        }
    }

    #[tokio::test]
    async fn reload_reads_global_policy_from_the_config_source() {
        let dir = TestDir::new();
        let config_path = dir.0.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                "user = \"local\"\ndatabase-path = \"{}\"\nstorage-path = \"{}\"\n\
                 secret_memory_ttl_seconds = 120\n\
                 [sync_policy]\nheaders_recent_days = 7\n",
                dir.0.join("metadata.db").display(),
                dir.0.join("messages").display()
            ),
        )
        .unwrap();
        let runtime = runtime_with_reload_source(&dir, Some(config_path.clone())).await;

        let response = runtime.handle(ControlRequest::Reload).await;
        assert!(response.ok, "{:?}", response.error);
        let policy = runtime
            .policies
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .global_policy();
        assert_eq!(policy.header_window_days(), Some(7));
        assert_eq!(runtime.secret_memory_ttl(), Duration::from_secs(120));

        std::fs::write(
            &config_path,
            format!(
                "user = \"local\"\ndatabase-path = \"{}\"\nstorage-path = \"{}\"\n\
                 secret_memory_ttl_seconds = 300\n\
                 [sync_policy]\nheaders_recent_days = 11\n",
                dir.0.join("metadata.db").display(),
                dir.0.join("messages").display()
            ),
        )
        .unwrap();
        let response = runtime.handle(ControlRequest::Reload).await;
        assert!(response.ok, "{:?}", response.error);
        let policy = runtime
            .policies
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .global_policy();
        assert_eq!(policy.header_window_days(), Some(11));
        assert_eq!(runtime.secret_memory_ttl(), Duration::from_secs(300));

        runtime
            .credential_store
            .set_with_ttl(
                "retained",
                StoredCredential::password(AuthMethod::Password, "kept".into()),
                Some(Duration::from_secs(60)),
            )
            .unwrap();
        assert!(runtime.credential_store.get("retained").is_some());
        std::fs::write(
            &config_path,
            format!(
                "user = \"local\"\ndatabase-path = \"{}\"\nstorage-path = \"{}\"\n\
                 secret_memory_ttl_seconds = 0\n\
                 [sync_policy]\nheaders_recent_days = 11\n",
                dir.0.join("metadata.db").display(),
                dir.0.join("messages").display()
            ),
        )
        .unwrap();
        let response = runtime.handle(ControlRequest::Reload).await;
        assert!(response.ok, "{:?}", response.error);
        assert_eq!(runtime.secret_memory_ttl(), Duration::ZERO);
        assert!(runtime.credential_store.get("retained").is_none());
    }

    #[tokio::test]
    async fn control_socket_adds_disables_and_purges_accounts() {
        let dir = TestDir::new();
        let runtime = runtime(&dir).await;
        let socket = dir.0.join("control.sock");
        let handle = tokio::spawn(serve(socket.clone(), Arc::clone(&runtime)));
        tokio::time::sleep(Duration::from_millis(20)).await;

        let response = request(
            &socket,
            &ControlRequest::AddAccount {
                account: spec("work"),
            },
        )
        .await
        .unwrap();
        assert!(response.ok, "{:?}", response.error);
        assert_eq!(response.status.unwrap().accounts.len(), 1);
        assert_eq!(
            runtime.auth.authenticate("local", "secret").unwrap().len(),
            1
        );
        let response = request(
            &socket,
            &ControlRequest::SetCredential {
                name: "work".to_string(),
                method: "oauth".to_string(),
                secret: Some("runtime-secret".to_string()),
                certificate: None,
                oauth_token_endpoint: Some("https://example.invalid/token".to_string()),
                oauth_client_id: Some("client".to_string()),
                oauth_scope: None,
                save_password: false,
            },
        )
        .await
        .unwrap();
        assert!(response.ok, "{:?}", response.error);
        assert_eq!(
            runtime
                .scheduler
                .as_ref()
                .unwrap()
                .registered_accounts()
                .len(),
            1
        );

        let response = request(
            &socket,
            &ControlRequest::SetLifecycle {
                name: "work".to_string(),
                lifecycle: "disabled".to_string(),
            },
        )
        .await
        .unwrap();
        assert!(response.ok);
        assert_eq!(response.status.unwrap().accounts[0].lifecycle, "disabled");
        assert!(runtime
            .auth
            .authenticate("local", "secret")
            .unwrap()
            .is_empty());
        assert!(runtime
            .scheduler
            .as_ref()
            .unwrap()
            .registered_accounts()
            .is_empty());

        let response = request(
            &socket,
            &ControlRequest::PurgeAccount {
                name: "work".to_string(),
            },
        )
        .await
        .unwrap();
        assert!(response.ok);
        assert!(response.status.unwrap().accounts.is_empty());
        handle.abort();
    }

    #[tokio::test]
    async fn control_socket_handles_concurrent_requests_and_rejects_malformed_input() {
        let dir = TestDir::new();
        let runtime = runtime(&dir).await;
        let socket = dir.0.join("control.sock");
        let handle = tokio::spawn(serve(socket.clone(), Arc::clone(&runtime)));
        tokio::time::sleep(Duration::from_millis(20)).await;

        let mut tasks = Vec::new();
        for _ in 0..8 {
            let socket = socket.clone();
            tasks.push(tokio::spawn(async move {
                request(&socket, &ControlRequest::Status).await.unwrap()
            }));
        }
        for task in tasks {
            assert!(task.await.unwrap().ok);
        }

        let mut stream = UnixStream::connect(&socket).await.unwrap();
        stream.write_all(b"not json\n").await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let response: ControlResponse = serde_json::from_str(&line).unwrap();
        assert!(!response.ok);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        handle.abort();
    }

    #[tokio::test]
    async fn zero_account_status_is_reported() {
        let dir = TestDir::new();
        let runtime = runtime(&dir).await;
        let status = runtime.status().await.unwrap();
        assert!(status.running);
        assert!(status.accounts.is_empty());
    }

    #[test]
    fn peer_uid_check_rejects_other_users() {
        assert!(peer_is_allowed(1000, 1000));
        assert!(!peer_is_allowed(1001, 1000));
    }

    #[test]
    fn default_socket_uses_database_directory_without_xdg() {
        let config = Config {
            database_path: PathBuf::from("/tmp/example/metadata.db"),
            control_socket: None,
            ..Config::default()
        };
        let previous = std::env::var_os("XDG_RUNTIME_DIR");
        std::env::remove_var("XDG_RUNTIME_DIR");
        assert_eq!(
            default_socket_path(&config),
            PathBuf::from("/tmp/example/control.sock")
        );
        if let Some(previous) = previous {
            std::env::set_var("XDG_RUNTIME_DIR", previous);
        }
    }

    #[tokio::test]
    async fn control_sets_and_clears_runtime_credentials() {
        let dir = TestDir::new();
        let runtime = runtime(&dir).await;
        let mut account = spec("work");
        account.auth_reference = "runtime-credentials".to_string();
        let response = runtime.handle(ControlRequest::AddAccount { account }).await;
        assert!(response.ok, "{:?}", response.error);
        assert!(!response.status.unwrap().accounts[0].credential_available);

        let response = runtime
            .handle(ControlRequest::SetCredential {
                name: "work".to_string(),
                method: "oauth".to_string(),
                secret: Some("runtime-secret".to_string()),
                certificate: None,
                oauth_token_endpoint: Some("https://example.invalid/token".to_string()),
                oauth_client_id: Some("client".to_string()),
                oauth_scope: None,
                save_password: false,
            })
            .await;
        assert!(response.ok, "{:?}", response.error);
        let status = response.status.unwrap();
        assert!(status.accounts[0].credential_available);
        assert_eq!(
            runtime
                .scheduler
                .as_ref()
                .unwrap()
                .registered_accounts()
                .len(),
            1
        );
        assert!(!format!(
            "{:?}",
            ControlRequest::SetCredential {
                name: "work".to_string(),
                method: "oauth".to_string(),
                secret: Some("runtime-secret".to_string()),
                certificate: None,
                oauth_token_endpoint: Some("https://example.invalid/token".to_string()),
                oauth_client_id: Some("client".to_string()),
                oauth_scope: None,
                save_password: false,
            }
        )
        .contains("runtime-secret"));

        let response = runtime
            .handle(ControlRequest::ClearCredential {
                name: "work".to_string(),
            })
            .await;
        assert!(response.ok, "{:?}", response.error);
        assert!(!response.status.unwrap().accounts[0].credential_available);
        assert!(runtime
            .scheduler
            .as_ref()
            .unwrap()
            .registered_accounts()
            .is_empty());
    }

    #[tokio::test]
    async fn manual_sync_queues_a_job_and_reports_scheduler_state() {
        let dir = TestDir::new();
        let runtime = runtime(&dir).await;
        let mut account = spec("work");
        account.auth_reference = "manual-sync-credentials".to_string();
        assert!(
            runtime
                .handle(ControlRequest::AddAccount {
                    account: account.clone()
                })
                .await
                .ok
        );
        let response = runtime
            .handle(ControlRequest::SetCredential {
                name: "work".to_string(),
                method: "oauth".to_string(),
                secret: Some("runtime-secret".to_string()),
                certificate: None,
                oauth_token_endpoint: Some("https://example.invalid/token".to_string()),
                oauth_client_id: Some("client".to_string()),
                oauth_scope: None,
                save_password: false,
            })
            .await;
        assert!(response.ok, "{:?}", response.error);
        let initial = runtime.scheduler.as_ref().unwrap().next_job().unwrap();
        assert!(runtime.scheduler.as_ref().unwrap().complete(&initial));

        let response = runtime
            .handle(ControlRequest::SyncNow {
                account: Some("work".to_string()),
            })
            .await;
        assert!(response.ok, "{:?}", response.error);
        let status = response.status.unwrap();
        assert!(status.scheduler_running);
        assert_eq!(status.registered_accounts, 1);
        let request = status.sync_request.unwrap();
        assert_eq!(request.queued, 1);
        assert_eq!(request.already_running, 0);
        let job = runtime.scheduler.as_ref().unwrap().next_job().unwrap();
        assert_eq!(job.kind, SyncJobKind::Manual);
        assert!(runtime.scheduler.as_ref().unwrap().complete(&job));
    }

    #[tokio::test]
    async fn manual_sync_reports_missing_scheduler_or_credential() {
        let dir = TestDir::new();
        let without_scheduler = runtime_without_scheduler(&dir).await;
        let response = without_scheduler
            .handle(ControlRequest::SyncNow { account: None })
            .await;
        assert!(!response.ok);
        assert!(response
            .error
            .as_deref()
            .is_some_and(|error| error.contains("scheduler is not running")));

        let runtime = runtime(&dir).await;
        let mut account = spec("work");
        account.auth_reference = format!("missing-credential-{}", uuid::Uuid::new_v4());
        let response = runtime.handle(ControlRequest::AddAccount { account }).await;
        assert!(response.ok, "{:?}", response.error);
        let response = runtime
            .handle(ControlRequest::SyncNow {
                account: Some("work".to_string()),
            })
            .await;
        assert!(!response.ok);
        assert!(response
            .error
            .as_deref()
            .is_some_and(|error| error.contains("no upstream credential")));
    }

    #[tokio::test]
    async fn one_use_password_is_verified_and_never_stored() {
        use crate::keyring::NoPasswordVault;
        use crate::upstream::test_server::{spawn_tls, TestServerOptions};
        use crate::upstream::PromptCredentialProvider;

        let server = spawn_tls(TestServerOptions::default()).await;
        let dir = TestDir::new();
        let database =
            Database::connect(&DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap())
                .await
                .unwrap();
        database.run_migrations().await.unwrap();
        let database = Arc::new(database);
        let auth = Arc::new(EnvPasswordAuthenticator::new("local", "secret", Vec::new()).unwrap());
        let scheduler = Arc::new(SyncScheduler::new(SchedulerConfig::default()));
        let store: Arc<dyn MessageStore> =
            Arc::new(crate::storage::FilesystemMessageStore::open(dir.0.join("messages")).unwrap());
        let policies = Arc::new(RwLock::new(
            PolicyRegistry::from_account_configs(&[], &[], None).unwrap(),
        ));
        let credential_store = Arc::new(CredentialStore::new());
        let sessions = Arc::new(SessionPool::new());
        let credentials: Arc<dyn CredentialProvider> =
            Arc::new(PromptCredentialProvider::with_vault_and_pool(
                Arc::clone(&credential_store),
                Arc::new(NoPasswordVault),
                Arc::clone(&sessions),
            ));
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();
        let runtime = Arc::new(ControlRuntime::new(ControlRuntimeConfig {
            database: Arc::clone(&database),
            store,
            auth,
            scheduler: Some(scheduler),
            policies,
            local_user: "local".to_string(),
            global_retention: None,
            reload_source: None,
            reload_source_is_config: false,
            cached_only_serving_allowed: false,
            credentials,
            credential_store: Arc::clone(&credential_store),
            sessions: Arc::clone(&sessions),
            tls: Arc::new(tls),
            password_vault: Arc::new(NoPasswordVault),
            attention: None,
            secret_memory_ttl: Duration::ZERO,
        }));
        let mut account = spec("work");
        account.host = "localhost".to_string();
        account.port = server.addr.port();
        account.username = "user@example.com".to_string();
        account.tls_server_name = Some("localhost".to_string());
        let response = runtime.handle(ControlRequest::AddAccount { account }).await;
        assert!(response.ok, "{:?}", response.error);

        let response = runtime
            .handle(ControlRequest::SetCredential {
                name: "work".to_string(),
                method: "password".to_string(),
                secret: Some("secret".to_string()),
                certificate: None,
                oauth_token_endpoint: None,
                oauth_client_id: None,
                oauth_scope: None,
                save_password: false,
            })
            .await;
        assert!(response.ok, "{:?}", response.error);
        let status = response.status.unwrap();
        assert!(status.accounts[0].credential_available);
        assert_eq!(status.saved_password, None);
        assert!(status.warnings.is_empty());
        assert!(credential_store.get("work-credentials").is_none());
        assert!(sessions.has_authenticated_session("work-credentials"));
        assert_eq!(
            runtime
                .scheduler
                .as_ref()
                .unwrap()
                .registered_accounts()
                .len(),
            1
        );

        let response = runtime
            .handle(ControlRequest::ClearCredential {
                name: "work".to_string(),
            })
            .await;
        assert!(response.ok, "{:?}", response.error);
        assert!(response.status.unwrap().warnings.is_empty());
        assert!(!sessions.has_authenticated_session("work-credentials"));
        database.close().await.unwrap();
    }

    struct MemoryVault {
        secret: std::sync::Mutex<Option<String>>,
        fail: bool,
    }

    impl MemoryVault {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                secret: std::sync::Mutex::new(None),
                fail: false,
            })
        }

        fn failing() -> Arc<Self> {
            Arc::new(Self {
                secret: std::sync::Mutex::new(None),
                fail: true,
            })
        }

        fn stored(&self) -> Option<String> {
            self.secret.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl crate::keyring::PasswordVault for MemoryVault {
        async fn load(&self, _reference: &str) -> Result<Option<secrecy::SecretString>> {
            Ok(self.stored().map(secrecy::SecretString::from))
        }

        async fn contains(&self, _reference: &str) -> bool {
            self.stored().is_some()
        }

        async fn store(&self, _reference: &str, password: secrecy::SecretString) -> Result<()> {
            use secrecy::ExposeSecret;
            if self.fail {
                return Err(Error::Unavailable("keyring is locked".to_string()));
            }
            *self.secret.lock().unwrap() = Some(password.expose_secret().to_string());
            Ok(())
        }

        async fn remove(&self, _reference: &str) -> Result<()> {
            *self.secret.lock().unwrap() = None;
            Ok(())
        }
    }

    async fn runtime_with_vault(
        dir: &TestDir,
        vault: Arc<dyn crate::keyring::PasswordVault>,
    ) -> (
        Arc<ControlRuntime>,
        crate::upstream::test_server::TestServer,
    ) {
        runtime_with_vault_and_ttl(dir, vault, Duration::ZERO).await
    }

    async fn runtime_with_vault_and_ttl(
        dir: &TestDir,
        vault: Arc<dyn crate::keyring::PasswordVault>,
        secret_memory_ttl: Duration,
    ) -> (
        Arc<ControlRuntime>,
        crate::upstream::test_server::TestServer,
    ) {
        use crate::upstream::test_server::{spawn_tls, TestServerOptions};
        use crate::upstream::PromptCredentialProvider;

        let server = spawn_tls(TestServerOptions::default()).await;
        let database =
            Database::connect(&DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap())
                .await
                .unwrap();
        database.run_migrations().await.unwrap();
        let database = Arc::new(database);
        let auth = Arc::new(EnvPasswordAuthenticator::new("local", "secret", Vec::new()).unwrap());
        let scheduler = Arc::new(SyncScheduler::new(SchedulerConfig::default()));
        let store: Arc<dyn MessageStore> =
            Arc::new(crate::storage::FilesystemMessageStore::open(dir.0.join("messages")).unwrap());
        let policies = Arc::new(RwLock::new(
            PolicyRegistry::from_account_configs(&[], &[], None).unwrap(),
        ));
        let credential_store = Arc::new(CredentialStore::new());
        let sessions = Arc::new(SessionPool::new());
        let credentials: Arc<dyn CredentialProvider> =
            Arc::new(PromptCredentialProvider::with_vault_and_pool(
                Arc::clone(&credential_store),
                Arc::clone(&vault),
                Arc::clone(&sessions),
            ));
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();
        let runtime = Arc::new(ControlRuntime::new(ControlRuntimeConfig {
            database,
            store,
            auth,
            scheduler: Some(scheduler),
            policies,
            local_user: "local".to_string(),
            global_retention: None,
            reload_source: None,
            reload_source_is_config: false,
            cached_only_serving_allowed: false,
            credentials,
            credential_store,
            sessions,
            tls: Arc::new(tls),
            password_vault: vault,
            attention: None,
            secret_memory_ttl,
        }));
        (runtime, server)
    }

    async fn add_local_account(
        runtime: &ControlRuntime,
        server: &crate::upstream::test_server::TestServer,
    ) {
        let mut account = spec("work");
        account.host = "localhost".to_string();
        account.port = server.addr.port();
        account.username = "user@example.com".to_string();
        account.tls_server_name = Some("localhost".to_string());
        let response = runtime.handle(ControlRequest::AddAccount { account }).await;
        assert!(response.ok, "{:?}", response.error);
    }

    async fn verify_password(runtime: &ControlRuntime, save_password: bool) -> ControlStatus {
        let response = runtime
            .handle(ControlRequest::SetCredential {
                name: "work".to_string(),
                method: "password".to_string(),
                secret: Some("secret".to_string()),
                certificate: None,
                oauth_token_endpoint: None,
                oauth_client_id: None,
                oauth_scope: None,
                save_password,
            })
            .await;
        assert!(response.ok, "{:?}", response.error);
        response.status.unwrap()
    }

    #[tokio::test]
    async fn verified_password_can_be_saved_after_login() {
        let dir = TestDir::new();
        let vault = MemoryVault::new();
        let (runtime, server) = runtime_with_vault(&dir, vault.clone()).await;
        add_local_account(&runtime, &server).await;

        let status = verify_password(&runtime, false).await;
        assert_eq!(status.saved_password, None);
        assert!(status.save_password_offer);
        assert!(!status.accounts[0].password_stored);
        assert!(vault.stored().is_none());

        let response = runtime
            .handle(ControlRequest::SavePassword {
                name: "work".to_string(),
                secret: "secret".to_string(),
            })
            .await;
        assert!(response.ok, "{:?}", response.error);
        let status = response.status.unwrap();
        assert_eq!(status.saved_password, Some(true));
        assert!(status.accounts[0].password_stored);
        assert!(status.warnings.is_empty());
        assert_eq!(vault.stored().as_deref(), Some("secret"));

        let status = verify_password(&runtime, false).await;
        assert!(!status.save_password_offer);
        assert!(status.accounts[0].password_stored);
    }

    #[tokio::test]
    async fn verified_password_is_retained_only_for_the_configured_ttl() {
        let dir = TestDir::new();
        let vault = MemoryVault::new();
        let (runtime, server) =
            runtime_with_vault_and_ttl(&dir, vault.clone(), Duration::from_secs(60)).await;
        add_local_account(&runtime, &server).await;

        let status = verify_password(&runtime, false).await;
        assert_eq!(status.saved_password, None);
        use secrecy::ExposeSecret;
        assert_eq!(
            runtime
                .credential_store
                .get("work-credentials")
                .unwrap()
                .secret
                .expose_secret(),
            "secret"
        );
        assert!(vault.stored().is_none());

        runtime.credential_store.purge_expired();
        assert!(runtime.credential_store.get("work-credentials").is_some());
    }

    #[tokio::test]
    async fn save_password_requires_a_verified_login() {
        let dir = TestDir::new();
        let vault = MemoryVault::new();
        let (runtime, server) = runtime_with_vault(&dir, vault.clone()).await;
        add_local_account(&runtime, &server).await;

        let response = runtime
            .handle(ControlRequest::SavePassword {
                name: "work".to_string(),
                secret: "secret".to_string(),
            })
            .await;
        assert!(!response.ok);
        assert!(response
            .error
            .as_deref()
            .is_some_and(|error| error.contains("no verified login")));
        assert!(vault.stored().is_none());
    }

    #[tokio::test]
    async fn save_password_reports_keyring_failure() {
        let dir = TestDir::new();
        let vault = MemoryVault::failing();
        let (runtime, server) = runtime_with_vault(&dir, vault.clone()).await;
        add_local_account(&runtime, &server).await;
        let status = verify_password(&runtime, false).await;
        assert!(status.save_password_offer);

        let response = runtime
            .handle(ControlRequest::SavePassword {
                name: "work".to_string(),
                secret: "secret".to_string(),
            })
            .await;
        assert!(response.ok, "{:?}", response.error);
        let status = response.status.unwrap();
        assert_eq!(status.saved_password, Some(false));
        assert!(!status.accounts[0].password_stored);
        assert!(status
            .warnings
            .iter()
            .any(|warning| warning.contains("could not be saved")));
        assert!(vault.stored().is_none());
    }

    #[test]
    fn account_spec_converts_to_config() {
        let spec = AccountSpec {
            name: "work".to_string(),
            host: "imap.example.com".to_string(),
            port: 993,
            security: "tls".to_string(),
            username: "alice".to_string(),
            auth_reference: "work-credentials".to_string(),
            tls_server_name: None,
            allow_plaintext: false,
            connection_limit: 2,
            backoff_seconds: 10,
            lifecycle: "active".to_string(),
            cached_only_serving: false,
            auth_prompt: "ask".to_string(),
        };
        let config = spec.into_config().unwrap();
        assert_eq!(config.name, "work");
        assert_eq!(config.connection_limit, 2);
        assert_eq!(config.lifecycle, AccountLifecycle::Active);
    }
}
