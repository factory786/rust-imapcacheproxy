//! Authentication state and runtime-only upstream credentials.
//!
//! This module replaces the encrypted credential vault. Upstream secrets live
//! only in the server process memory. They are supplied by an interactive
//! prompt, a protected file/descriptor, or the environment compatibility
//! fallback, and disappear when the process exits.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use secrecy::SecretString;

use crate::error::{Error, Result};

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

    /// A password supplied for one login attempt is never reused.
    pub fn is_one_use_password(&self) -> bool {
        self.kind == CredentialKind::Password
            && matches!(self.method, AuthMethod::Password | AuthMethod::Auto)
    }
}

/// Shared in-memory credential map keyed by authentication reference.
#[derive(Clone, Default)]
pub struct CredentialStore {
    credentials: Arc<RwLock<HashMap<String, StoredCredential>>>,
}

impl CredentialStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, reference: impl Into<String>, credential: StoredCredential) {
        let mut credentials = self
            .credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        credentials.insert(reference.into(), credential);
    }

    pub fn get(&self, reference: &str) -> Option<StoredCredential> {
        self.credentials
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(reference)
            .cloned()
    }

    pub fn remove(&self, reference: &str) -> bool {
        self.credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(reference)
            .is_some()
    }

    /// Remove and return a password credential. Non-password credentials stay
    /// available for later connections.
    pub fn take_one_use_password(&self, reference: &str) -> Option<StoredCredential> {
        let mut credentials = self
            .credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if credentials
            .get(reference)
            .is_some_and(StoredCredential::is_one_use_password)
        {
            credentials.remove(reference)
        } else {
            None
        }
    }

    pub fn clear(&self) {
        self.credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    pub fn len(&self) -> usize {
        self.credentials
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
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
        store.set("work", password("secret"));
        assert_eq!(store.len(), 1);
        assert_eq!(store.get("work").unwrap().secret.expose_secret(), "secret");
        assert!(store.remove("work"));
        assert!(store.get("work").is_none());
        assert!(!store.remove("work"));
    }

    #[test]
    fn one_use_password_is_taken_once_and_other_methods_remain() {
        let store = CredentialStore::new();
        store.set("work", password("secret"));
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
        store.set("work", oauth);
        assert!(store.take_one_use_password("work").is_none());
        assert!(store.get("work").is_some());
    }

    #[test]
    fn methods_and_states_parse_legacy_values() {
        assert_eq!("auto".parse::<AuthMethod>().unwrap(), AuthMethod::Auto);
        assert_eq!("locked".parse::<AuthState>().unwrap(), AuthState::Pending);
        assert_eq!(AuthState::Authenticated.as_str(), "authenticated");
    }
}
