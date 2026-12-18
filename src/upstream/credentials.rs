//! Credential lookup for upstream accounts.
//!
//! Account records contain only an opaque reference. The secret is supplied at
//! runtime and is never persisted by this crate.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use secrecy::SecretString;
use tokio::sync::Mutex;

use crate::error::{Error, Result};
use crate::mailbox::AuthReference;
use crate::vault::{AuthMethod, SecretType, Vault, VaultCredential};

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

    /// Drop cached tokens after credentials change or the vault locks.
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

/// Resolve credentials from the encrypted vault with an environment fallback.
#[derive(Clone)]
pub struct VaultCredentialProvider {
    vault: Arc<Vault>,
    fallback: EnvironmentCredentialProvider,
    tokens: Arc<Mutex<HashMap<String, CachedAccessToken>>>,
}

struct CachedAccessToken {
    token: SecretString,
    expires_at: Instant,
}

impl VaultCredentialProvider {
    pub fn new(vault: Arc<Vault>) -> Self {
        Self {
            vault,
            fallback: EnvironmentCredentialProvider,
            tokens: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn fallback_or_missing(&self, reference: &AuthReference) -> Result<UpstreamCredential> {
        self.fallback
            .credential(reference)
            .await
            .map_err(|_| Error::Authentication("upstream credential is not available".to_string()))
    }

    async fn auto_credential(&self, reference: &AuthReference) -> Result<UpstreamCredential> {
        let Some(candidates) = self.vault.credential_candidates(reference.as_str())? else {
            return Err(Error::Authentication(
                "no credential is stored for auto authentication".to_string(),
            ));
        };
        let mut oauth = None;
        if let Some((refresh_token, metadata)) = candidates.oauth {
            let credential = VaultCredential {
                account_uuid: candidates.account_uuid.clone(),
                method: AuthMethod::OAuth,
                secret: refresh_token,
                certificate: None,
                oauth: Some(metadata),
            };
            match self.access_token(reference, credential).await {
                Ok(token) => oauth = Some(token),
                Err(error) => {
                    if candidates.password.is_none() && candidates.client_certificate.is_none() {
                        return Err(error);
                    }
                    log::warn!(
                        "OAuth token refresh failed during auto authentication; trying another stored credential"
                    );
                }
            }
        }
        Ok(UpstreamCredential::Auto {
            password: candidates.password,
            oauth,
            client_certificate: candidates.client_certificate,
        })
    }

    async fn access_token(
        &self,
        reference: &AuthReference,
        credential: crate::vault::VaultCredential,
    ) -> Result<SecretString> {
        let key = reference.as_str().to_string();
        if let Some(cached) = self.tokens.lock().await.get(&key) {
            if cached.expires_at > Instant::now() {
                return Ok(cached.token.clone());
            }
        }
        let oauth = credential.oauth.unwrap_or_default();
        let token_endpoint = oauth.token_endpoint.ok_or_else(|| {
            Error::Authentication("OAuth token endpoint metadata is not stored".to_string())
        })?;
        let client_id = oauth.client_id.ok_or_else(|| {
            Error::Authentication("OAuth client id metadata is not stored".to_string())
        })?;
        let access = crate::oauth::refresh_access_token(
            &token_endpoint,
            &client_id,
            &credential.secret,
            oauth.scope.as_deref(),
        )
        .await?;
        if let Some(rotated) = access.refresh_token {
            if let Err(error) = self
                .vault
                .store_secret(
                    &credential.account_uuid,
                    SecretType::OAuthRefreshToken,
                    &rotated,
                )
                .await
            {
                log::warn!("failed to persist rotated OAuth refresh token: {error}");
            }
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
}

#[async_trait::async_trait]
impl CredentialProvider for VaultCredentialProvider {
    async fn password(&self, reference: &AuthReference) -> Result<SecretString> {
        match self.credential(reference).await? {
            UpstreamCredential::Password(password) => Ok(password),
            _ => Err(Error::Authentication(
                "account authentication method is not password".to_string(),
            )),
        }
    }

    async fn credential(&self, reference: &AuthReference) -> Result<UpstreamCredential> {
        if !self.vault.is_configured_cached() {
            return self.fallback_or_missing(reference).await;
        }
        if !self.vault.is_unlocked() {
            return Err(Error::Authentication(
                "credential vault is locked".to_string(),
            ));
        }
        let method = self
            .vault
            .auth_method_for_reference(reference.as_str())?
            .ok_or_else(|| {
                Error::Authentication("upstream credential is not stored in the vault".to_string())
            })?;
        if method == AuthMethod::Auto {
            return self.auto_credential(reference).await;
        }
        let Some(credential) = self.vault.credential_for_reference(reference.as_str())? else {
            return Err(Error::Authentication(
                "upstream credential is not stored in the vault".to_string(),
            ));
        };
        match credential.method {
            AuthMethod::Password => Ok(UpstreamCredential::Password(credential.secret)),
            AuthMethod::OAuth => Ok(UpstreamCredential::OAuthAccessToken(
                self.access_token(reference, credential).await?,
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
                "Kerberos uses the system credential cache and is not stored in the vault"
                    .to_string(),
            )),
            AuthMethod::Auto => Err(Error::InvalidData(
                "auto authentication requires credential candidates".to_string(),
            )),
        }
    }

    async fn is_available(&self, reference: &AuthReference) -> bool {
        self.credential(reference).await.is_ok()
    }

    async fn invalidate(&self) {
        self.tokens.lock().await.clear();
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
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
    use crate::database::{Database, DatabaseConfig};
    use crate::vault::{AuthMethod, AuthState, SecretType, VaultKdfParams};

    use super::*;

    static VAULT_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct VaultTestDir(std::path::PathBuf);

    impl Drop for VaultTestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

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

    #[test]
    fn auto_selection_requires_a_credential() {
        let error = UpstreamCredential::Auto {
            password: None,
            oauth: None,
            client_certificate: None,
        }
        .select_auto(&crate::upstream::UpstreamCapabilities::default())
        .unwrap_err();
        assert!(matches!(error, Error::Authentication(_)));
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
    async fn reads_password_from_environment() {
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
        std::env::set_var(&key, "test-secret");
        let secret = EnvironmentCredentialProvider
            .password(&reference)
            .await
            .unwrap();
        std::env::remove_var(&key);
        use secrecy::ExposeSecret;
        assert_eq!(secret.expose_secret(), "test-secret");
    }

    #[tokio::test]
    async fn vault_provider_is_unavailable_while_locked() {
        let nonce = VAULT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "imapcacheproxy-vault-provider-{}-{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&dir).unwrap();
        let _dir = VaultTestDir(dir.clone());
        let database = Arc::new(
            Database::connect(&DatabaseConfig::sqlite(dir.join("metadata.db")).unwrap())
                .await
                .unwrap(),
        );
        database.run_migrations().await.unwrap();
        database
            .sync_accounts(&[AccountConfig {
                name: "work".to_string(),
                upstream: UpstreamConfig {
                    host: "imap.example.test".to_string(),
                    port: 993,
                    security: SecurityMode::Tls,
                    username: "alice".to_string(),
                },
                auth_reference: "WORK_CREDENTIALS".to_string(),
                ..AccountConfig::default()
            }])
            .await
            .unwrap();
        let account = database
            .find_account_model_by_auth_reference("WORK_CREDENTIALS")
            .await
            .unwrap()
            .unwrap();
        let vault =
            Arc::new(Vault::new(Arc::clone(&database)).with_kdf_params(VaultKdfParams::testing()));
        vault.detect().await.unwrap();
        vault
            .initialize(&SecretString::from("passphrase"))
            .await
            .unwrap();
        vault
            .store_secret(
                &account.uuid,
                SecretType::Password,
                &SecretString::from("vault-password"),
            )
            .await
            .unwrap();
        vault.refresh().await.unwrap();
        let provider = VaultCredentialProvider::new(Arc::clone(&vault));
        let reference = AuthReference::new("WORK_CREDENTIALS").unwrap();
        let credential = provider.credential(&reference).await.unwrap();
        let UpstreamCredential::Password(password) = credential else {
            panic!("expected a password credential");
        };
        use secrecy::ExposeSecret;
        assert_eq!(password.expose_secret(), "vault-password");

        vault.lock();
        assert!(!provider.is_available(&reference).await);
        assert!(matches!(
            provider.credential(&reference).await,
            Err(Error::Authentication(_))
        ));
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn vault_provider_resolves_auto_password_candidates() {
        let nonce = VAULT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "imapcacheproxy-vault-auto-{}-{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&dir).unwrap();
        let _dir = VaultTestDir(dir.clone());
        let database = Arc::new(
            Database::connect(&DatabaseConfig::sqlite(dir.join("metadata.db")).unwrap())
                .await
                .unwrap(),
        );
        database.run_migrations().await.unwrap();
        database
            .sync_accounts(&[AccountConfig {
                name: "auto".to_string(),
                upstream: UpstreamConfig {
                    host: "imap.example.test".to_string(),
                    port: 993,
                    security: SecurityMode::Tls,
                    username: "alice".to_string(),
                },
                auth_reference: "AUTO_REF".to_string(),
                ..AccountConfig::default()
            }])
            .await
            .unwrap();
        let account = database
            .find_account_model_by_auth_reference("AUTO_REF")
            .await
            .unwrap()
            .unwrap();
        database
            .set_account_auth("auto", AuthMethod::Auto, AuthState::Authenticated)
            .await
            .unwrap();
        let vault =
            Arc::new(Vault::new(Arc::clone(&database)).with_kdf_params(VaultKdfParams::testing()));
        vault.detect().await.unwrap();
        vault
            .initialize(&SecretString::from("passphrase"))
            .await
            .unwrap();
        vault
            .store_secret(
                &account.uuid,
                SecretType::Password,
                &SecretString::from("vault-password"),
            )
            .await
            .unwrap();
        vault.refresh().await.unwrap();
        let provider = VaultCredentialProvider::new(Arc::clone(&vault));
        let reference = AuthReference::new("AUTO_REF").unwrap();
        let credential = provider.credential(&reference).await.unwrap();
        let UpstreamCredential::Auto {
            password: Some(password),
            oauth: None,
            client_certificate: None,
        } = credential
        else {
            panic!("expected auto password candidates");
        };
        use secrecy::ExposeSecret;
        assert_eq!(password.expose_secret(), "vault-password");
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn vault_provider_refreshes_and_caches_oauth_access_tokens() {
        use secrecy::ExposeSecret;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let nonce = VAULT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "imapcacheproxy-vault-oauth-{}-{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&dir).unwrap();
        let _dir = VaultTestDir(dir.clone());
        let database = Arc::new(
            Database::connect(&DatabaseConfig::sqlite(dir.join("metadata.db")).unwrap())
                .await
                .unwrap(),
        );
        database.run_migrations().await.unwrap();
        database
            .sync_accounts(&[AccountConfig {
                name: "oauth".to_string(),
                upstream: UpstreamConfig {
                    host: "imap.example.test".to_string(),
                    port: 993,
                    security: SecurityMode::Tls,
                    username: "oauth".to_string(),
                },
                auth_reference: "OAUTH_REF".to_string(),
                ..AccountConfig::default()
            }])
            .await
            .unwrap();
        let account = database
            .find_account_model_by_auth_reference("OAUTH_REF")
            .await
            .unwrap()
            .unwrap();
        let vault =
            Arc::new(Vault::new(Arc::clone(&database)).with_kdf_params(VaultKdfParams::testing()));
        vault.detect().await.unwrap();
        vault
            .initialize(&SecretString::from("passphrase"))
            .await
            .unwrap();
        database
            .set_account_auth("oauth", AuthMethod::OAuth, AuthState::Authenticated)
            .await
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 4096];
            let _ = stream.read(&mut request).await.unwrap();
            let body =
                r#"{"access_token":"access-token","expires_in":3600,"refresh_token":"rotated"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        });
        vault
            .store_secret(
                &account.uuid,
                SecretType::OAuthRefreshToken,
                &SecretString::from("refresh-token"),
            )
            .await
            .unwrap();
        vault
            .store_secret(
                &account.uuid,
                SecretType::OAuthTokenEndpoint,
                &SecretString::from(format!("http://{address}/token")),
            )
            .await
            .unwrap();
        vault
            .store_secret(
                &account.uuid,
                SecretType::OAuthClientId,
                &SecretString::from("client"),
            )
            .await
            .unwrap();
        vault.refresh().await.unwrap();

        let provider = VaultCredentialProvider::new(Arc::clone(&vault));
        let reference = AuthReference::new("OAUTH_REF").unwrap();
        let credential = provider.credential(&reference).await.unwrap();
        let UpstreamCredential::OAuthAccessToken(token) = credential else {
            panic!("expected an OAuth access token");
        };
        assert_eq!(token.expose_secret(), "access-token");
        server.await.unwrap();
        let rotated = vault
            .load_secret(&account.uuid, SecretType::OAuthRefreshToken)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rotated.expose_secret(), "rotated");
        let cached = provider.credential(&reference).await.unwrap();
        let UpstreamCredential::OAuthAccessToken(token) = cached else {
            panic!("expected a cached OAuth access token");
        };
        assert_eq!(token.expose_secret(), "access-token");
        database.close().await.unwrap();
    }

    #[tokio::test]
    async fn vault_provider_maps_oauth_and_client_certificate_credentials() {
        let nonce = VAULT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "imapcacheproxy-vault-methods-{}-{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&dir).unwrap();
        let _dir = VaultTestDir(dir.clone());
        let database = Arc::new(
            Database::connect(&DatabaseConfig::sqlite(dir.join("metadata.db")).unwrap())
                .await
                .unwrap(),
        );
        database.run_migrations().await.unwrap();
        database
            .sync_accounts(&[
                AccountConfig {
                    name: "oauth".to_string(),
                    upstream: UpstreamConfig {
                        host: "imap.example.test".to_string(),
                        port: 993,
                        security: SecurityMode::Tls,
                        username: "oauth".to_string(),
                    },
                    auth_reference: "OAUTH_REF".to_string(),
                    ..AccountConfig::default()
                },
                AccountConfig {
                    name: "cert".to_string(),
                    upstream: UpstreamConfig {
                        host: "imap.example.test".to_string(),
                        port: 993,
                        security: SecurityMode::Tls,
                        username: "cert".to_string(),
                    },
                    auth_reference: "CERT_REF".to_string(),
                    ..AccountConfig::default()
                },
            ])
            .await
            .unwrap();
        let oauth = database
            .find_account_model_by_auth_reference("OAUTH_REF")
            .await
            .unwrap()
            .unwrap();
        let cert = database
            .find_account_model_by_auth_reference("CERT_REF")
            .await
            .unwrap()
            .unwrap();
        let vault =
            Arc::new(Vault::new(Arc::clone(&database)).with_kdf_params(VaultKdfParams::testing()));
        vault.detect().await.unwrap();
        vault
            .initialize(&SecretString::from("passphrase"))
            .await
            .unwrap();
        vault
            .store_secret(
                &oauth.uuid,
                SecretType::OAuthRefreshToken,
                &SecretString::from("refresh-token"),
            )
            .await
            .unwrap();
        vault
            .store_secret(
                &cert.uuid,
                SecretType::ClientCertificatePrivateKey,
                &SecretString::from("private-key"),
            )
            .await
            .unwrap();
        vault
            .store_secret(
                &cert.uuid,
                SecretType::ClientCertificate,
                &SecretString::from("certificate"),
            )
            .await
            .unwrap();
        database
            .set_account_auth("oauth", AuthMethod::OAuth, AuthState::Authenticated)
            .await
            .unwrap();
        database
            .set_account_auth(
                "cert",
                AuthMethod::ClientCertificate,
                AuthState::Authenticated,
            )
            .await
            .unwrap();
        vault.refresh().await.unwrap();
        let provider = VaultCredentialProvider::new(Arc::clone(&vault));
        use secrecy::ExposeSecret;
        let oauth_credential = provider
            .credential(&AuthReference::new("OAUTH_REF").unwrap())
            .await;
        assert!(matches!(oauth_credential, Err(Error::Authentication(_))));
        let cert_credential = provider
            .credential(&AuthReference::new("CERT_REF").unwrap())
            .await
            .unwrap();
        let UpstreamCredential::ClientCertificate {
            certificate,
            private_key,
        } = cert_credential
        else {
            panic!("expected a client certificate");
        };
        assert_eq!(certificate.expose_secret(), "certificate");
        assert_eq!(private_key.expose_secret(), "private-key");
        database.close().await.unwrap();
    }
}
