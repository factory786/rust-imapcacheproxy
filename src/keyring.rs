//! Operator-approved Secret Service storage for upstream passwords.
//!
//! Passwords are looked up on demand and are never copied into the proxy's
//! database, configuration, or runtime credential cache.

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use secrecy::SecretString;
use zeroize::Zeroizing;

use crate::error::{Error, Result};

const SERVICE_NAME: &str = "imapcacheproxy";
const REFERENCE_ATTRIBUTE: &str = "reference";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Persistent password storage outside the proxy.
#[async_trait]
pub trait PasswordVault: Send + Sync {
    /// Missing, locked, or unavailable storage is an ordinary miss.
    async fn load(&self, reference: &str) -> Result<Option<SecretString>>;

    /// Check whether a usable saved password exists without decrypting it.
    async fn contains(&self, reference: &str) -> bool;

    /// Store a password after upstream accepted it.
    async fn store(&self, reference: &str, password: SecretString) -> Result<()>;

    /// Remove a saved password during revocation.
    async fn remove(&self, reference: &str) -> Result<()>;
}

/// A vault that never provides a password.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPasswordVault;

#[async_trait]
impl PasswordVault for NoPasswordVault {
    async fn load(&self, _reference: &str) -> Result<Option<SecretString>> {
        Ok(None)
    }

    async fn contains(&self, _reference: &str) -> bool {
        false
    }

    async fn store(&self, _reference: &str, _password: SecretString) -> Result<()> {
        Err(Error::Unavailable(
            "system keyring is not configured".to_string(),
        ))
    }

    async fn remove(&self, _reference: &str) -> Result<()> {
        Ok(())
    }
}

/// FreeDesktop Secret Service implementation.
#[derive(Debug, Clone)]
pub struct SecretServiceVault {
    timeout: Duration,
}

impl Default for SecretServiceVault {
    fn default() -> Self {
        Self::with_timeout(DEFAULT_TIMEOUT)
    }
}

impl SecretServiceVault {
    pub fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }
}

fn vault_error(error: secret_service::Error) -> Error {
    match error {
        secret_service::Error::Locked
        | secret_service::Error::NoResult
        | secret_service::Error::Prompt
        | secret_service::Error::PromptDisconnected
        | secret_service::Error::Unavailable => {
            Error::Unavailable("system keyring is unavailable or locked".to_string())
        }
        other => Error::Unavailable(format!("system keyring error: {other}")),
    }
}

fn attributes(reference: &str) -> HashMap<&'static str, &str> {
    let mut attributes = HashMap::new();
    attributes.insert("service", SERVICE_NAME);
    attributes.insert(REFERENCE_ATTRIBUTE, reference);
    attributes
}

async fn connect_service(timeout: Duration) -> Result<secret_service::SecretService<'static>> {
    tokio::time::timeout(
        timeout,
        secret_service::SecretService::connect(secret_service::EncryptionType::Dh),
    )
    .await
    .map_err(|_| Error::Unavailable("system keyring timed out".to_string()))?
    .map_err(vault_error)
}

#[async_trait]
impl PasswordVault for SecretServiceVault {
    async fn load(&self, reference: &str) -> Result<Option<SecretString>> {
        let service = connect_service(self.timeout).await?;
        let items = tokio::time::timeout(self.timeout, service.search_items(attributes(reference)))
            .await
            .map_err(|_| Error::Unavailable("system keyring timed out".to_string()))?
            .map_err(vault_error)?;
        let Some(item) = items.unlocked.first() else {
            return Ok(None);
        };
        let bytes = Zeroizing::new(
            tokio::time::timeout(self.timeout, item.get_secret())
                .await
                .map_err(|_| Error::Unavailable("system keyring timed out".to_string()))?
                .map_err(vault_error)?,
        );
        let password = std::str::from_utf8(&bytes)
            .map_err(|_| Error::Authentication("saved password is not valid UTF-8".to_string()))?;
        Ok(Some(SecretString::from(password)))
    }

    async fn contains(&self, reference: &str) -> bool {
        let Ok(service) = connect_service(self.timeout).await else {
            return false;
        };
        let Ok(items) =
            tokio::time::timeout(self.timeout, service.search_items(attributes(reference)))
                .await
                .unwrap_or_else(|_| Err(secret_service::Error::Unavailable))
        else {
            return false;
        };
        !items.unlocked.is_empty()
    }

    async fn store(&self, reference: &str, password: SecretString) -> Result<()> {
        use secrecy::ExposeSecret;

        let service = connect_service(self.timeout).await?;
        let collection = tokio::time::timeout(self.timeout, service.get_default_collection())
            .await
            .map_err(|_| Error::Unavailable("system keyring timed out".to_string()))?
            .map_err(vault_error)?;
        let label = format!("imapcacheproxy upstream password ({reference})");
        let bytes = password.expose_secret().as_bytes();
        tokio::time::timeout(
            self.timeout,
            collection.create_item(&label, attributes(reference), bytes, true, "text/plain"),
        )
        .await
        .map_err(|_| Error::Unavailable("system keyring timed out".to_string()))?
        .map_err(vault_error)?;
        Ok(())
    }

    async fn remove(&self, reference: &str) -> Result<()> {
        let service = connect_service(self.timeout).await?;
        let items = tokio::time::timeout(self.timeout, service.search_items(attributes(reference)))
            .await
            .map_err(|_| Error::Unavailable("system keyring timed out".to_string()))?
            .map_err(vault_error)?;
        if !items.locked.is_empty() {
            return Err(Error::Unavailable(
                "system keyring is unavailable or locked".to_string(),
            ));
        }
        for item in items.unlocked {
            tokio::time::timeout(self.timeout, item.delete())
                .await
                .map_err(|_| Error::Unavailable("system keyring timed out".to_string()))?
                .map_err(vault_error)?;
        }
        Ok(())
    }
}
