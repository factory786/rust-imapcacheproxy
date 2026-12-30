//! Authentication state and runtime-only upstream credentials.
//!
//! This module replaces the encrypted credential vault. Upstream secrets live
//! only in the server process memory, sealed with a process-local random key.
//! They are supplied by an interactive prompt, a protected file/descriptor, or
//! the environment compatibility fallback, and disappear when the process
//! exits. Password entries may additionally expire after a configured
//! retention period.

mod secret_memory;

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use secrecy::{ExposeSecret, SecretString};

use crate::error::{Error, Result};
use secret_memory::{SealedSecret, SecretCipher};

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
    /// Legacy state from databases created with the encrypted vault.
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
            "locked" => Ok(Self::Pending),
            other => Err(Error::InvalidData(format!(
                "unknown authentication state {other}"
            ))),
        }
    }
}

/// The secret material kind held for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    Password,
    OAuthRefreshToken,
    ClientCertificatePrivateKey,
}

/// Non-secret OAuth token endpoint metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthMetadata {
    pub token_endpoint: String,
    pub client_id: String,
    pub scope: Option<String>,
}

/// One runtime credential. It is never serialized or written to disk.
#[derive(Clone)]
pub struct StoredCredential {
    pub method: AuthMethod,
    pub kind: CredentialKind,
    pub secret: SecretString,
    pub certificate: Option<SecretString>,
    pub oauth: Option<OAuthMetadata>,
}

impl StoredCredential {
    pub fn password(method: AuthMethod, password: SecretString) -> Self {
        Self {
            method,
            kind: CredentialKind::Password,
            secret: password,
            certificate: None,
            oauth: None,
        }
    }

    /// A password is treated as one-use unless a retention period keeps it.
    pub fn is_one_use_password(&self) -> bool {
        self.kind == CredentialKind::Password
            && matches!(self.method, AuthMethod::Password | AuthMethod::Auto)
    }
}

#[derive(Clone)]
struct EncryptedCredential {
    method: AuthMethod,
    kind: CredentialKind,
    secret: SealedSecret,
    certificate: Option<SealedSecret>,
    oauth: Option<OAuthMetadata>,
    expires_at: Option<Instant>,
}

impl EncryptedCredential {
    fn seal(credential: &StoredCredential, cipher: &SecretCipher) -> Result<Self> {
        Ok(Self {
            method: credential.method,
            kind: credential.kind,
            secret: cipher.seal(credential.secret.expose_secret().as_bytes())?,
            certificate: credential
                .certificate
                .as_ref()
                .map(|certificate| cipher.seal(certificate.expose_secret().as_bytes()))
                .transpose()?,
            oauth: credential.oauth.clone(),
            expires_at: None,
        })
    }

    fn is_one_use_password(&self) -> bool {
        self.kind == CredentialKind::Password
            && matches!(self.method, AuthMethod::Password | AuthMethod::Auto)
    }

    fn open(&self, cipher: &SecretCipher) -> Result<StoredCredential> {
        Ok(StoredCredential {
            method: self.method,
            kind: self.kind,
            secret: open_string(cipher, &self.secret)?,
            certificate: self
                .certificate
                .as_ref()
                .map(|certificate| open_string(cipher, certificate))
                .transpose()?,
            oauth: self.oauth.clone(),
        })
    }
}

fn open_string(cipher: &SecretCipher, sealed: &SealedSecret) -> Result<SecretString> {
    let plaintext = cipher.open(sealed)?;
    let text = std::str::from_utf8(&plaintext)
        .map_err(|_| Error::Storage("in-memory credential is not valid UTF-8".to_string()))?;
    Ok(SecretString::from(text.to_owned()))
}

fn purge_expired_entries(credentials: &mut HashMap<String, EncryptedCredential>) {
    let now = Instant::now();
    credentials.retain(|_, credential| {
        credential
            .expires_at
            .is_none_or(|expires_at| expires_at > now)
    });
}

/// Shared in-memory credential map keyed by authentication reference.
///
/// Entries are encrypted with a random process-local key. Password entries
/// created with [`CredentialStore::set_with_ttl`] expire; other entries remain
/// until replaced or removed.
#[derive(Clone)]
pub struct CredentialStore {
    credentials: Arc<RwLock<HashMap<String, EncryptedCredential>>>,
    cipher: Arc<SecretCipher>,
}

impl Default for CredentialStore {
    fn default() -> Self {
        Self {
            credentials: Arc::new(RwLock::new(HashMap::new())),
            cipher: Arc::new(SecretCipher::new()),
        }
    }
}

impl CredentialStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, reference: impl Into<String>, credential: StoredCredential) -> Result<()> {
        self.set_with_ttl(reference, credential, None)
    }

    /// Store a credential. A non-zero `ttl` limits how long the entry stays
    /// available; `None` or zero keeps it until replaced or removed.
    pub fn set_with_ttl(
        &self,
        reference: impl Into<String>,
        credential: StoredCredential,
        ttl: Option<Duration>,
    ) -> Result<()> {
        let mut encrypted = EncryptedCredential::seal(&credential, &self.cipher)?;
        let now = Instant::now();
        encrypted.expires_at = ttl
            .filter(|ttl| !ttl.is_zero())
            .map(|ttl| now.checked_add(ttl).unwrap_or(now));
        let mut credentials = self
            .credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        purge_expired_entries(&mut credentials);
        credentials.insert(reference.into(), encrypted);
        Ok(())
    }

    pub fn get(&self, reference: &str) -> Option<StoredCredential> {
        let encrypted = {
            let mut credentials = self
                .credentials
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            purge_expired_entries(&mut credentials);
            credentials.get(reference).cloned()
        }?;
        self.open(reference, &encrypted)
    }

    pub fn remove(&self, reference: &str) -> bool {
        self.credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(reference)
            .is_some()
    }

    /// Remove every credential that has a finite retention period.
    pub fn clear_expiring(&self) {
        self.credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|_, credential| credential.expires_at.is_none());
    }

    /// Remove and return a password credential. A retained password stays
    /// available until its retention period ends; a one-use password is
    /// removed on the first lookup.
    pub fn take_one_use_password(&self, reference: &str) -> Option<StoredCredential> {
        let encrypted = {
            let mut credentials = self
                .credentials
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            purge_expired_entries(&mut credentials);
            let take = match credentials.get(reference) {
                Some(credential) if credential.is_one_use_password() => {
                    if credential.expires_at.is_some() {
                        Some(credential.clone())
                    } else {
                        credentials.remove(reference)
                    }
                }
                _ => None,
            };
            take
        }?;
        self.open(reference, &encrypted)
    }

    pub fn purge_expired(&self) {
        let mut credentials = self
            .credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        purge_expired_entries(&mut credentials);
    }

    pub fn clear(&self) {
        self.credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    pub fn len(&self) -> usize {
        let mut credentials = self
            .credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        purge_expired_entries(&mut credentials);
        credentials.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn open(&self, reference: &str, encrypted: &EncryptedCredential) -> Option<StoredCredential> {
        match encrypted.open(&self.cipher) {
            Ok(credential) => Some(credential),
            Err(error) => {
                log::warn!("could not open runtime credential for {reference}: {error}");
                self.remove(reference);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    fn password(value: &str) -> StoredCredential {
        StoredCredential::password(AuthMethod::Password, SecretString::from(value))
    }

    #[test]
    fn store_round_trips_and_removes_credentials() {
        let store = CredentialStore::new();
        assert!(store.is_empty());
        store.set("work", password("secret")).unwrap();
        assert_eq!(store.len(), 1);
        assert_eq!(store.get("work").unwrap().secret.expose_secret(), "secret");
        assert!(store.remove("work"));
        assert!(store.get("work").is_none());
        assert!(!store.remove("work"));
    }

    #[test]
    fn one_use_password_is_taken_once_and_other_methods_remain() {
        let store = CredentialStore::new();
        store.set("work", password("secret")).unwrap();
        assert_eq!(
            store
                .take_one_use_password("work")
                .unwrap()
                .secret
                .expose_secret(),
            "secret"
        );
        assert!(store.take_one_use_password("work").is_none());
        assert!(store.get("work").is_none());

        let mut oauth = password("refresh");
        oauth.method = AuthMethod::OAuth;
        oauth.kind = CredentialKind::OAuthRefreshToken;
        store.set("work", oauth).unwrap();
        assert!(store.take_one_use_password("work").is_none());
        assert!(store.get("work").is_some());
    }

    #[test]
    fn retained_password_is_available_until_expiry() {
        let store = CredentialStore::new();
        store
            .set_with_ttl("work", password("secret"), Some(Duration::from_millis(25)))
            .unwrap();
        assert_eq!(
            store
                .take_one_use_password("work")
                .unwrap()
                .secret
                .expose_secret(),
            "secret"
        );
        assert_eq!(store.get("work").unwrap().secret.expose_secret(), "secret");
        std::thread::sleep(Duration::from_millis(40));
        assert!(store.get("work").is_none());
        assert!(store.is_empty());
    }

    #[test]
    fn zero_retention_keeps_the_password_one_use() {
        let store = CredentialStore::new();
        store
            .set_with_ttl("work", password("secret"), Some(Duration::ZERO))
            .unwrap();
        assert!(store.take_one_use_password("work").is_some());
        assert!(store.get("work").is_none());
    }

    #[test]
    fn clear_expiring_keeps_non_expiring_credentials() {
        let store = CredentialStore::new();
        store
            .set_with_ttl(
                "retained",
                password("secret"),
                Some(Duration::from_secs(60)),
            )
            .unwrap();
        store.set("permanent", password("other")).unwrap();
        store.clear_expiring();
        assert!(store.get("retained").is_none());
        assert!(store.get("permanent").is_some());
    }

    #[test]
    fn methods_and_states_parse_legacy_values() {
        assert_eq!("auto".parse::<AuthMethod>().unwrap(), AuthMethod::Auto);
        assert_eq!("locked".parse::<AuthState>().unwrap(), AuthState::Pending);
        assert_eq!(AuthState::Authenticated.as_str(), "authenticated");
    }
}
