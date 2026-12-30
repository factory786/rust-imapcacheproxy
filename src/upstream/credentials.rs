//! Credential lookup for upstream accounts.
//!
//! Account records contain only an opaque reference. The secret is supplied at
//! runtime and is never persisted by this crate.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use secrecy::SecretString;
use tokio::sync::Mutex;

use crate::auth::{AuthMethod, CredentialKind, CredentialStore, StoredCredential};
use crate::error::{Error, Result};
use crate::keyring::{NoPasswordVault, PasswordVault};
use crate::mailbox::AuthReference;

/// Credential material resolved for an upstream account.
#[derive(Debug, Clone)]
pub enum UpstreamCredential {
    Password(SecretString),
    OAuthAccessToken(SecretString),
    ClientCertificate {
        certificate: SecretString,
        private_key: SecretString,
    },
    /// Credentials whose mechanism is selected from the server CAPABILITY response.
    Auto {
        password: Option<SecretString>,
        oauth: Option<SecretString>,
        client_certificate: Option<(SecretString, SecretString)>,
    },
}

impl UpstreamCredential {
    /// Return the configured client certificate and key, if present.
    pub fn client_certificate(&self) -> Option<(&SecretString, &SecretString)> {
        match self {
            Self::ClientCertificate {
                certificate,
                private_key,
            } => Some((certificate, private_key)),
            Self::Auto {
                client_certificate: Some((certificate, private_key)),
                ..
            } => Some((certificate, private_key)),
            _ => None,
        }
    }

    /// Resolve an auto credential against the server's advertised capabilities.
    pub fn select_auto(self, capabilities: &crate::upstream::UpstreamCapabilities) -> Result<Self> {
        let Self::Auto {
            password,
            oauth,
            client_certificate,
        } = self
        else {
            return Ok(self);
        };
        if let Some((certificate, private_key)) = client_certificate {
            return Ok(Self::ClientCertificate {
                certificate,
                private_key,
            });
        }
        if let Some(token) = oauth {
            if capabilities.xoauth2 || capabilities.oauthbearer {
                return Ok(Self::OAuthAccessToken(token));
            }
            if password.is_none() {
                return Err(Error::Authentication(
                    "upstream server does not advertise OAuth authentication".to_string(),
                ));
            }
        }
        if let Some(password) = password {
            if capabilities.login_disabled {
                return Err(Error::Authentication(
                    "upstream server disabled LOGIN and no usable OAuth credential is stored"
                        .to_string(),
                ));
            }
            return Ok(Self::Password(password));
        }
        Err(Error::Authentication(
            "no credential is stored for auto authentication".to_string(),
        ))
    }
}

/// Resolves an account's credential reference to secret material.
#[async_trait::async_trait]
pub trait CredentialProvider: Send + Sync {
    async fn password(&self, reference: &AuthReference) -> Result<SecretString>;

    async fn credential(&self, reference: &AuthReference) -> Result<UpstreamCredential> {
        self.password(reference)
            .await
            .map(UpstreamCredential::Password)
    }

    async fn is_available(&self, reference: &AuthReference) -> bool {
        self.credential(reference).await.is_ok()
    }

    /// Whether the account can authenticate right now, including a live
    /// authenticated session that does not require the password again.
    async fn is_authenticated(&self, reference: &AuthReference) -> bool {
        self.is_available(reference).await
    }

    /// Remember that upstream rejected the credential so a saved password is
    /// not offered again until the operator supplies a new one.
    async fn note_authentication_failure(&self, _reference: &AuthReference) {}

    /// Drop cached tokens after credentials change.
    async fn invalidate(&self) {}
}

/// Read passwords from `IMAPCACHEPROXY_PASSWORD_<NORMALIZED_REFERENCE>`.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnvironmentCredentialProvider;

#[async_trait::async_trait]
impl CredentialProvider for EnvironmentCredentialProvider {
    async fn password(&self, reference: &AuthReference) -> Result<SecretString> {
        let key = environment_key(reference.as_str());
        std::env::var(&key)
            .map(SecretString::from)
            .map_err(|_| Error::Config(format!("credential environment variable {key} is not set")))
    }
}

/// Resolve non-password credentials from memory and passwords from the keyring.
#[derive(Clone)]
pub struct PromptCredentialProvider {
    store: Arc<CredentialStore>,
    fallback: EnvironmentCredentialProvider,
    vault: Arc<dyn PasswordVault>,
    sessions: Option<Arc<crate::upstream::session_pool::SessionPool>>,
    tokens: Arc<Mutex<HashMap<String, CachedAccessToken>>>,
    rejected: Arc<StdMutex<HashSet<String>>>,
}

struct CachedAccessToken {
    token: SecretString,
    expires_at: Instant,
}

impl PromptCredentialProvider {
    pub fn new(store: Arc<CredentialStore>) -> Self {
        Self::with_vault(store, Arc::new(NoPasswordVault))
    }

    pub fn with_vault(store: Arc<CredentialStore>, vault: Arc<dyn PasswordVault>) -> Self {
        Self {
            store,
            fallback: EnvironmentCredentialProvider,
            vault,
            sessions: None,
            tokens: Arc::new(Mutex::new(HashMap::new())),
            rejected: Arc::new(StdMutex::new(HashSet::new())),
        }
    }

    pub fn with_vault_and_pool(
        store: Arc<CredentialStore>,
        vault: Arc<dyn PasswordVault>,
        sessions: Arc<crate::upstream::session_pool::SessionPool>,
    ) -> Self {
        Self {
            sessions: Some(sessions),
            ..Self::with_vault(store, vault)
        }
    }

    fn is_rejected(&self, reference: &AuthReference) -> bool {
        self.rejected
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(reference.as_str())
    }

    async fn access_token(
        &self,
        reference: &AuthReference,
        credential: &StoredCredential,
    ) -> Result<SecretString> {
        let key = reference.as_str().to_string();
        if let Some(cached) = self.tokens.lock().await.get(&key) {
            if cached.expires_at > Instant::now() {
                return Ok(cached.token.clone());
            }
        }
        let oauth = credential.oauth.as_ref().ok_or_else(|| {
            Error::Authentication("OAuth token endpoint metadata is not stored".to_string())
        })?;
        let access = crate::oauth::refresh_access_token(
            &oauth.token_endpoint,
            &oauth.client_id,
            &credential.secret,
            oauth.scope.as_deref(),
        )
        .await?;
        if let Some(rotated) = access.refresh_token {
            let mut updated = credential.clone();
            updated.secret = rotated;
            self.store.set(key.clone(), updated)?;
        }
        let ttl = access
            .expires_in
            .saturating_sub(Duration::from_secs(60))
            .max(Duration::from_secs(1));
        self.tokens.lock().await.insert(
            key,
            CachedAccessToken {
                token: access.token.clone(),
                expires_at: Instant::now() + ttl,
            },
        );
        Ok(access.token)
    }

    async fn resolve_stored(
        &self,
        reference: &AuthReference,
        credential: StoredCredential,
    ) -> Result<UpstreamCredential> {
        if credential.method == AuthMethod::Kerberos {
            return Err(Error::Unsupported(
                "Kerberos uses the system credential cache and is not stored".to_string(),
            ));
        }
        match credential.method {
            AuthMethod::Auto => match credential.kind {
                CredentialKind::Password => Ok(UpstreamCredential::Auto {
                    password: Some(credential.secret),
                    oauth: None,
                    client_certificate: None,
                }),
                CredentialKind::OAuthRefreshToken => {
                    let token = self.access_token(reference, &credential).await?;
                    Ok(UpstreamCredential::Auto {
                        password: None,
                        oauth: Some(token),
                        client_certificate: None,
                    })
                }
                CredentialKind::ClientCertificatePrivateKey => {
                    let certificate = credential.certificate.ok_or_else(|| {
                        Error::Authentication(
                            "client certificate metadata is not available".to_string(),
                        )
                    })?;
                    Ok(UpstreamCredential::Auto {
                        password: None,
                        oauth: None,
                        client_certificate: Some((certificate, credential.secret)),
                    })
                }
            },
            AuthMethod::Password => {
                if credential.kind != CredentialKind::Password {
                    return Err(Error::Authentication(
                        "account authentication method is not password".to_string(),
                    ));
                }
                Ok(UpstreamCredential::Password(credential.secret))
            }
            AuthMethod::OAuth => Ok(UpstreamCredential::OAuthAccessToken(
                self.access_token(reference, &credential).await?,
            )),
            AuthMethod::ClientCertificate => {
                let certificate = credential.certificate.ok_or_else(|| {
                    Error::Authentication(
                        "client certificate metadata is not available".to_string(),
                    )
                })?;
                Ok(UpstreamCredential::ClientCertificate {
                    certificate,
                    private_key: credential.secret,
                })
            }
            AuthMethod::Kerberos => Err(Error::Unsupported(
                "Kerberos uses the system credential cache and is not stored".to_string(),
            )),
        }
    }
}

#[async_trait::async_trait]
impl CredentialProvider for PromptCredentialProvider {
    async fn password(&self, reference: &AuthReference) -> Result<SecretString> {
        match self.credential(reference).await? {
            UpstreamCredential::Password(password) => Ok(password),
            _ => Err(Error::Authentication(
                "account authentication method is not password".to_string(),
            )),
        }
    }

    async fn credential(&self, reference: &AuthReference) -> Result<UpstreamCredential> {
        if self.is_rejected(reference) {
            return Err(Error::Authentication(
                "upstream rejected the previous credential; supply a new one".to_string(),
            ));
        }
        if let Some(credential) = self.store.take_one_use_password(reference.as_str()) {
            return self.resolve_stored(reference, credential).await;
        }
        if let Some(credential) = self.store.get(reference.as_str()) {
            return self.resolve_stored(reference, credential).await;
        }
        match self.vault.load(reference.as_str()).await {
            Ok(Some(password)) => return Ok(UpstreamCredential::Password(password)),
            Ok(None) => {}
            Err(error) => log::debug!("could not read system keyring: {error}"),
        }
        self.fallback.credential(reference).await.map_err(|_| {
            Error::Authentication(
                "upstream credential is not available; run `auth start` while the server is running or set its environment variable"
                    .to_string(),
            )
        })
    }

    async fn is_available(&self, reference: &AuthReference) -> bool {
        if self.is_rejected(reference) {
            return false;
        }
        self.store.get(reference.as_str()).is_some()
            || self.vault.contains(reference.as_str()).await
            || std::env::var_os(environment_key(reference.as_str())).is_some()
    }

    async fn is_authenticated(&self, reference: &AuthReference) -> bool {
        if self.is_rejected(reference) {
            return false;
        }
        if self.is_available(reference).await {
            return true;
        }
        self.sessions
            .as_ref()
            .is_some_and(|sessions| sessions.has_authenticated_session(reference.as_str()))
    }

    async fn note_authentication_failure(&self, reference: &AuthReference) {
        self.rejected
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(reference.as_str().to_string());
        self.tokens.lock().await.clear();
    }

    async fn invalidate(&self) {
        self.tokens.lock().await.clear();
        self.rejected
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }
}

/// Build the environment variable name for an authentication reference.
///
/// Non-alphanumeric characters become underscores and letters are uppercased,
/// so `work-credentials` maps to
/// `IMAPCACHEPROXY_PASSWORD_WORK_CREDENTIALS`.
pub fn environment_key(reference: &str) -> String {
    let mut key = String::from("IMAPCACHEPROXY_PASSWORD_");
    for character in reference.chars() {
        if character.is_ascii_alphanumeric() {
            key.push(character.to_ascii_uppercase());
        } else {
            key.push('_');
        }
    }
    key
}

#[cfg(test)]
pub(crate) struct StaticCredentialProvider {
    password: SecretString,
}

#[cfg(test)]
impl StaticCredentialProvider {
    pub(crate) fn new(password: impl Into<String>) -> Self {
        Self {
            password: SecretString::from(password.into()),
        }
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl CredentialProvider for StaticCredentialProvider {
    async fn password(&self, _reference: &AuthReference) -> Result<SecretString> {
        Ok(self.password.clone())
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    #[test]
    fn environment_key_normalizes_reference() {
        assert_eq!(
            environment_key("work-credentials"),
            "IMAPCACHEPROXY_PASSWORD_WORK_CREDENTIALS"
        );
        assert_eq!(
            environment_key("Personal.Mail"),
            "IMAPCACHEPROXY_PASSWORD_PERSONAL_MAIL"
        );
    }

    #[test]
    fn auto_selection_prefers_client_certificate() {
        let capabilities = crate::upstream::UpstreamCapabilities {
            xoauth2: true,
            ..crate::upstream::UpstreamCapabilities::default()
        };
        let credential = UpstreamCredential::Auto {
            password: Some(SecretString::from("password")),
            oauth: Some(SecretString::from("oauth")),
            client_certificate: Some((
                SecretString::from("certificate"),
                SecretString::from("private-key"),
            )),
        }
        .select_auto(&capabilities)
        .unwrap();
        assert!(matches!(
            credential,
            UpstreamCredential::ClientCertificate { .. }
        ));
    }

    #[test]
    fn auto_selection_accepts_oauthbearer_capability() {
        let capabilities = crate::upstream::UpstreamCapabilities {
            oauthbearer: true,
            ..crate::upstream::UpstreamCapabilities::default()
        };
        let credential = UpstreamCredential::Auto {
            password: None,
            oauth: Some(SecretString::from("oauth")),
            client_certificate: None,
        }
        .select_auto(&capabilities)
        .unwrap();
        assert!(matches!(
            credential,
            UpstreamCredential::OAuthAccessToken(_)
        ));
    }

    #[test]
    fn auto_selection_falls_back_to_password_without_oauth_capability() {
        let credential = UpstreamCredential::Auto {
            password: Some(SecretString::from("password")),
            oauth: Some(SecretString::from("oauth")),
            client_certificate: None,
        }
        .select_auto(&crate::upstream::UpstreamCapabilities::default())
        .unwrap();
        assert!(matches!(credential, UpstreamCredential::Password(_)));
    }

    #[tokio::test]
    async fn memory_credentials_take_precedence_over_environment() {
        let store = Arc::new(CredentialStore::new());
        store
            .set(
                "memory",
                StoredCredential::password(AuthMethod::Password, SecretString::from("memory")),
            )
            .unwrap();
        let provider = PromptCredentialProvider::new(store);
        let reference = AuthReference::new("memory").unwrap();
        let credential = provider.credential(&reference).await.unwrap();
        let UpstreamCredential::Password(password) = credential else {
            panic!("expected a password");
        };
        assert_eq!(password.expose_secret(), "memory");
    }

    #[tokio::test]
    async fn missing_environment_variable_does_not_leak_secret() {
        let reference = AuthReference::new("missing-credential-test").unwrap();
        let error = EnvironmentCredentialProvider
            .password(&reference)
            .await
            .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("IMAPCACHEPROXY_PASSWORD_MISSING_CREDENTIAL_TEST"));
        assert!(!message.to_ascii_lowercase().contains("secret"));
    }

    #[tokio::test]
    async fn reads_password_from_environment_when_memory_is_empty() {
        let reference_name = format!(
            "env-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let reference = AuthReference::new(&reference_name).unwrap();
        let key = environment_key(reference.as_str());
        std::env::set_var(&key, "from-environment");
        let provider = PromptCredentialProvider::new(Arc::new(CredentialStore::new()));
        let credential = provider.credential(&reference).await.unwrap();
        std::env::remove_var(&key);
        let UpstreamCredential::Password(password) = credential else {
            panic!("expected a password");
        };
        assert_eq!(password.expose_secret(), "from-environment");
    }

    #[tokio::test]
    async fn retained_password_is_offered_to_multiple_connections() {
        let store = Arc::new(CredentialStore::new());
        store
            .set_with_ttl(
                "retained",
                StoredCredential::password(AuthMethod::Password, SecretString::from("kept")),
                Some(Duration::from_secs(60)),
            )
            .unwrap();
        let provider = PromptCredentialProvider::new(Arc::clone(&store));
        let reference = AuthReference::new("retained").unwrap();
        for _ in 0..2 {
            let credential = provider.credential(&reference).await.unwrap();
            let UpstreamCredential::Password(password) = credential else {
                panic!("expected a password");
            };
            assert_eq!(password.expose_secret(), "kept");
        }
        assert!(store.get("retained").is_some());
    }

    #[tokio::test]
    async fn one_use_password_is_consumed_by_the_first_lookup() {
        let store = Arc::new(CredentialStore::new());
        store
            .set(
                "one-use-test",
                StoredCredential::password(AuthMethod::Password, SecretString::from("one-use")),
            )
            .unwrap();
        let provider = PromptCredentialProvider::new(Arc::clone(&store));
        let reference = AuthReference::new("one-use-test").unwrap();
        assert!(provider.is_available(&reference).await);
        assert!(provider.is_authenticated(&reference).await);
        let credential = provider.credential(&reference).await.unwrap();
        let UpstreamCredential::Password(password) = credential else {
            panic!("expected a password");
        };
        assert_eq!(password.expose_secret(), "one-use");
        assert!(store.get("one-use-test").is_none());
        assert!(!provider.is_available(&reference).await);
        assert!(provider.credential(&reference).await.is_err());
    }

    #[tokio::test]
    async fn rejected_credential_is_not_offered_again_until_invalidated() {
        let store = Arc::new(CredentialStore::new());
        store
            .set(
                "rejected-test",
                StoredCredential::password(AuthMethod::Password, SecretString::from("stale")),
            )
            .unwrap();
        let provider = PromptCredentialProvider::new(Arc::clone(&store));
        let reference = AuthReference::new("rejected-test").unwrap();
        provider.note_authentication_failure(&reference).await;
        assert!(!provider.is_authenticated(&reference).await);
        let error = provider.credential(&reference).await.unwrap_err();
        assert!(error.to_string().contains("rejected"));
        assert!(store.get("rejected-test").is_some());

        provider.invalidate().await;
        assert!(provider.is_authenticated(&reference).await);
        assert!(provider.credential(&reference).await.is_ok());
    }

    #[tokio::test]
    async fn client_certificate_credentials_round_trip_from_memory() {
        let store = Arc::new(CredentialStore::new());
        store
            .set(
                "cert",
                StoredCredential {
                    method: AuthMethod::ClientCertificate,
                    kind: CredentialKind::ClientCertificatePrivateKey,
                    secret: SecretString::from("private-key"),
                    certificate: Some(SecretString::from("certificate")),
                    oauth: None,
                },
            )
            .unwrap();
        let provider = PromptCredentialProvider::new(store);
        let credential = provider
            .credential(&AuthReference::new("cert").unwrap())
            .await
            .unwrap();
        let UpstreamCredential::ClientCertificate {
            certificate,
            private_key,
        } = credential
        else {
            panic!("expected a client certificate");
        };
        assert_eq!(certificate.expose_secret(), "certificate");
        assert_eq!(private_key.expose_secret(), "private-key");
    }
}
