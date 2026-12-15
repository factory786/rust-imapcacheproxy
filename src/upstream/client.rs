//! Concrete upstream IMAP client built on `async-imap`.

use std::time::Duration;

use async_imap::Session;
use secrecy::{ExposeSecret, SecretString};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use crate::error::{Error, Result};
use crate::mailbox::AuthReference;
use crate::upstream::UpstreamCapabilities;

use super::connection::{connect, map_imap_error, ImapClient, UpstreamConnectionConfig};
use super::credentials::CredentialProvider;
use super::tls::TlsConnectorFactory;

/// Default maximum message size accepted from upstream.
///
/// `async-imap` buffers message literals, so oversized messages are rejected
/// before their body is requested.
pub const DEFAULT_MAX_MESSAGE_SIZE_BYTES: u64 = 64 * 1024 * 1024;

pub type ImapSession = Session<TlsStream<TcpStream>>;

/// An authenticated upstream session.
#[derive(Debug)]
pub struct ImapUpstream {
    pub(crate) session: ImapSession,
    pub(crate) max_message_size: u64,
}

impl ImapUpstream {
    /// Connect and authenticate one upstream account.
    pub async fn connect(
        config: &UpstreamConnectionConfig,
        username: &str,
        auth_reference: &AuthReference,
        credentials: &dyn CredentialProvider,
        tls: &TlsConnectorFactory,
    ) -> Result<Self> {
        if username.trim().is_empty() {
            return Err(Error::Config(
                "upstream username must not be empty".to_string(),
            ));
        }

        let password = credentials.password(auth_reference)?;
        let client = connect(config, tls).await?;
        let session = login(client, username, &password, config.connection_timeout).await?;
        Ok(Self {
            session,
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE_BYTES,
        })
    }

    /// Override the maximum accepted message size.
    pub fn with_max_message_size(mut self, max_message_size: u64) -> Self {
        self.max_message_size = max_message_size;
        self
    }

    /// Discover the server's advertised capabilities.
    pub async fn capabilities(&mut self) -> Result<UpstreamCapabilities> {
        let capabilities = self.session.capabilities().await.map_err(map_imap_error)?;
        Ok(UpstreamCapabilities {
            condstore: capabilities.has_str("CONDSTORE"),
            qresync: capabilities.has_str("QRESYNC"),
            idle: capabilities.has_str("IDLE"),
            move_support: capabilities.has_str("MOVE"),
            uidplus: capabilities.has_str("UIDPLUS"),
            starttls: capabilities.has_str("STARTTLS"),
        })
    }

    /// Log out and close the connection.
    pub async fn logout(mut self) -> Result<()> {
        self.session.logout().await.map_err(map_imap_error)
    }
}

async fn login(
    client: ImapClient,
    username: &str,
    password: &SecretString,
    timeout: Duration,
) -> Result<ImapSession> {
    let result = tokio::time::timeout(timeout, client.login(username, password.expose_secret()))
        .await
        .map_err(|_| {
            Error::Network(format!(
                "upstream login timed out after {}s",
                timeout.as_secs()
            ))
        })?;

    result.map_err(|(error, _client)| map_imap_error(error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailbox::TlsMode;
    use crate::upstream::credentials::StaticCredentialProvider;
    use crate::upstream::test_server::{spawn_tls, TestServerOptions};

    fn settings(server: &crate::upstream::test_server::TestServer) -> UpstreamConnectionConfig {
        UpstreamConnectionConfig {
            host: "localhost".to_string(),
            port: server.addr.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("localhost".to_string()),
            allow_plaintext: false,
            connection_timeout: Duration::from_secs(5),
        }
    }

    fn trusting(server: &crate::upstream::test_server::TestServer) -> TlsConnectorFactory {
        TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap()
    }

    #[tokio::test]
    async fn authenticates_with_valid_credentials() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await;
        assert!(client.is_ok(), "{client:?}");
    }

    #[tokio::test]
    async fn maps_advertised_capabilities() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let mut client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap();
        let capabilities = client.capabilities().await.unwrap();
        assert!(capabilities.condstore);
        assert!(capabilities.qresync);
        assert!(capabilities.idle);
        assert!(capabilities.move_support);
        assert!(capabilities.uidplus);
        assert!(capabilities.starttls);
    }

    #[tokio::test]
    async fn unsupported_capabilities_default_to_false() {
        let server = spawn_tls(TestServerOptions {
            capabilities: "IMAP4rev1".to_string(),
            ..TestServerOptions::default()
        })
        .await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let mut client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap();
        let capabilities = client.capabilities().await.unwrap();
        assert!(!capabilities.condstore);
        assert!(!capabilities.qresync);
        assert!(!capabilities.idle);
        assert!(!capabilities.move_support);
        assert!(!capabilities.uidplus);
        assert!(!capabilities.starttls);
    }

    #[tokio::test]
    async fn reports_authentication_failure_without_secret() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let credentials = StaticCredentialProvider::new("wrong-secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let error = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, Error::Authentication(_)), "{error:?}");
        assert!(!error.to_string().contains("wrong-secret"));
    }
}
