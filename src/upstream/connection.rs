//! TCP and TLS connection establishment for upstream IMAP servers.

use std::time::Duration;

use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use crate::error::{Error, Result};
use crate::mailbox::TlsMode;

use super::tls::{server_name, TlsConnectorFactory};

/// Connection settings for one upstream account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamConnectionConfig {
    pub host: String,
    pub port: u16,
    pub security: TlsMode,
    pub tls_server_name: Option<String>,
    pub allow_plaintext: bool,
    pub connection_timeout: Duration,
}

impl UpstreamConnectionConfig {
    pub fn validate(&self) -> Result<()> {
        if self.host.trim().is_empty() {
            return Err(Error::Config("upstream host must not be empty".to_string()));
        }
        if self.host.chars().any(char::is_whitespace) {
            return Err(Error::Config(
                "upstream host must not contain whitespace".to_string(),
            ));
        }
        if self.port == 0 {
            return Err(Error::Config("upstream port must not be zero".to_string()));
        }
        if self.connection_timeout.is_zero() {
            return Err(Error::Config(
                "upstream connection timeout must be greater than zero".to_string(),
            ));
        }
        if self.security == TlsMode::Plaintext && !self.allow_plaintext {
            return Err(Error::Config(
                "plaintext upstream connection requires allow_plaintext".to_string(),
            ));
        }
        if let Some(server_name) = &self.tls_server_name {
            if server_name.trim().is_empty() {
                return Err(Error::Config(
                    "TLS server name must not be blank".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// An unauthenticated client over a verified TLS stream.
pub type ImapClient = async_imap::Client<TlsStream<TcpStream>>;

/// Establish a TCP connection and negotiate TLS.
///
/// Implicit TLS reads the server greeting over TLS. STARTTLS reads the
/// plaintext greeting, upgrades the connection, and returns a client that has
/// not yet read a second greeting, as required by RFC 3501.
pub async fn connect(
    config: &UpstreamConnectionConfig,
    tls: &TlsConnectorFactory,
) -> Result<ImapClient> {
    config.validate()?;

    match config.security {
        TlsMode::Implicit => {
            let tcp = connect_tcp(config).await?;
            let stream = negotiate_tls(config, tls, tcp).await?;
            let mut client = async_imap::Client::new(stream);
            read_greeting(config, &mut client).await?;
            Ok(client)
        }
        TlsMode::StartTls => {
            let tcp = connect_tcp(config).await?;
            let mut client = async_imap::Client::new(tcp);
            read_greeting(config, &mut client).await?;
            let result = tokio::time::timeout(
                config.connection_timeout,
                client.run_command_and_check_ok("STARTTLS", None),
            )
            .await
            .map_err(|_| timeout_error(config, "STARTTLS negotiation"))?;
            result.map_err(map_imap_error)?;
            let tcp = client.into_inner();
            let stream = negotiate_tls(config, tls, tcp).await?;
            Ok(async_imap::Client::new(stream))
        }
        TlsMode::Plaintext => Err(Error::Unsupported(
            "plaintext upstream connections are not implemented; use TLS or STARTTLS".to_string(),
        )),
    }
}

async fn connect_tcp(config: &UpstreamConnectionConfig) -> Result<TcpStream> {
    let address = format!("{}:{}", config.host, config.port);
    let result = tokio::time::timeout(
        config.connection_timeout,
        TcpStream::connect((config.host.as_str(), config.port)),
    )
    .await
    .map_err(|_| timeout_error(config, "TCP connection"))?;

    result.map_err(|error| Error::Network(format!("connect to {address}: {error}")))
}

async fn negotiate_tls(
    config: &UpstreamConnectionConfig,
    tls: &TlsConnectorFactory,
    tcp: TcpStream,
) -> Result<TlsStream<TcpStream>> {
    let name = server_name(&config.host, config.tls_server_name.as_deref())?;
    let connector = tls.connector();
    let result = tokio::time::timeout(config.connection_timeout, connector.connect(name, tcp))
        .await
        .map_err(|_| timeout_error(config, "TLS handshake"))?;

    result.map_err(|error| {
        Error::Tls(format!(
            "TLS handshake with {}:{} failed: {error}",
            config.host, config.port
        ))
    })
}

async fn read_greeting<T>(
    config: &UpstreamConnectionConfig,
    client: &mut async_imap::Client<T>,
) -> Result<()>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    let result = tokio::time::timeout(config.connection_timeout, client.read_response())
        .await
        .map_err(|_| timeout_error(config, "server greeting"))?;

    match result {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(Error::Network(format!(
            "{}:{} closed the connection before the greeting",
            config.host, config.port
        ))),
        Err(error) => Err(Error::Network(format!(
            "read greeting from {}:{}: {error}",
            config.host, config.port
        ))),
    }
}

fn timeout_error(config: &UpstreamConnectionConfig, operation: &str) -> Error {
    Error::Network(format!(
        "{operation} with {}:{} timed out after {}s",
        config.host,
        config.port,
        config.connection_timeout.as_secs()
    ))
}

/// Map async-imap errors to project errors without exposing credentials.
pub(crate) fn map_imap_error(error: async_imap::error::Error) -> Error {
    match error {
        async_imap::error::Error::Io(error) => Error::Network(error.to_string()),
        async_imap::error::Error::ConnectionLost => {
            Error::Network("upstream connection lost".to_string())
        }
        async_imap::error::Error::No(message) => {
            if is_authentication_failure(&message) {
                Error::Authentication("upstream rejected the credentials".to_string())
            } else {
                Error::Protocol(format!("upstream rejected the command: {message}"))
            }
        }
        async_imap::error::Error::Bad(message) => {
            Error::Protocol(format!("upstream rejected the command: {message}"))
        }
        async_imap::error::Error::Parse(error) => {
            Error::Protocol(format!("invalid upstream response: {error}"))
        }
        async_imap::error::Error::Validate(error) => {
            Error::Protocol(format!("invalid IMAP command value: {error}"))
        }
        async_imap::error::Error::Append => {
            Error::Protocol("upstream rejected an append operation".to_string())
        }
        other => Error::Protocol(format!("upstream IMAP error: {other}")),
    }
}

fn is_authentication_failure(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("authentication")
        || message.contains("credentials")
        || message.contains("login failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upstream::test_server::{spawn_starttls, spawn_tls, TestServerOptions};

    fn config(server: &crate::upstream::test_server::TestServer) -> UpstreamConnectionConfig {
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

    /// A store with one unrelated root. It must not depend on the host's
    /// native certificate store, which is absent in sandboxed builds.
    fn isolated_roots() -> TlsConnectorFactory {
        let root = rcgen::generate_simple_self_signed(vec!["other.example".to_string()]).unwrap();
        TlsConnectorFactory::with_extra_roots(None, vec![root.cert.der().clone()]).unwrap()
    }

    #[tokio::test]
    async fn implicit_tls_connection_reads_greeting() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let client = connect(&config(&server), &trusting(&server)).await;
        assert!(client.is_ok(), "{client:?}");
    }

    #[tokio::test]
    async fn untrusted_certificate_is_rejected() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let error = connect(&config(&server), &isolated_roots())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Tls(_)), "{error:?}");
    }

    #[tokio::test]
    async fn starttls_connection_reads_greeting() {
        let server = spawn_starttls(TestServerOptions::default()).await;
        let mut settings = config(&server);
        settings.security = TlsMode::StartTls;
        let client = connect(&settings, &trusting(&server)).await;
        assert!(client.is_ok(), "{client:?}");
    }

    #[tokio::test]
    async fn plaintext_connection_is_rejected() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let mut settings = config(&server);
        settings.security = TlsMode::Plaintext;
        settings.allow_plaintext = true;
        let error = connect(&settings, &trusting(&server)).await.unwrap_err();
        assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
    }

    #[tokio::test]
    async fn unavailable_upstream_is_reported() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let settings = UpstreamConnectionConfig {
            host: "127.0.0.1".to_string(),
            port,
            security: TlsMode::Implicit,
            tls_server_name: Some("127.0.0.1".to_string()),
            allow_plaintext: false,
            connection_timeout: Duration::from_millis(500),
        };
        let error = connect(&settings, &isolated_roots()).await.unwrap_err();
        assert!(matches!(error, Error::Network(_)), "{error:?}");
    }

    #[tokio::test]
    async fn connection_timeout_is_reported() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let settings = UpstreamConnectionConfig {
            host: "127.0.0.1".to_string(),
            port: address.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("127.0.0.1".to_string()),
            allow_plaintext: false,
            connection_timeout: Duration::from_millis(100),
        };
        let error = connect(&settings, &isolated_roots()).await.unwrap_err();
        assert!(matches!(error, Error::Network(_)), "{error:?}");
        assert!(error.to_string().contains("timed out"), "{error}");
        drop(listener);
    }
}
