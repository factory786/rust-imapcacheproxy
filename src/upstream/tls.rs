//! TLS trust configuration for upstream IMAP connections.
//!
//! Certificate and hostname verification are mandatory. Roots come from the
//! operating-system store, with optional additional roots for private CAs.

use std::fmt;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

use crate::error::{Error, Result};

/// Builds TLS connectors with a fixed trust store.
#[derive(Clone)]
pub struct TlsConnectorFactory {
    connector: TlsConnector,
}

impl fmt::Debug for TlsConnectorFactory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TlsConnectorFactory")
            .finish_non_exhaustive()
    }
}

impl TlsConnectorFactory {
    /// Load the operating-system trust store and an optional PEM CA file.
    pub fn from_system(ca_file: Option<&Path>) -> Result<Self> {
        Self::with_extra_roots(ca_file, Vec::new())
    }

    /// Load system roots, an optional CA file, and caller-supplied roots.
    pub fn with_extra_roots(
        ca_file: Option<&Path>,
        extra_roots: Vec<CertificateDer<'static>>,
    ) -> Result<Self> {
        let mut roots = RootCertStore::empty();
        let native = rustls_native_certs::load_native_certs();
        if !native.errors.is_empty() {
            log::warn!(
                "ignored {} error(s) while loading native certificate roots",
                native.errors.len()
            );
        }
        for certificate in native.certs {
            roots
                .add(certificate)
                .map_err(|error| Error::Tls(format!("invalid native certificate root: {error}")))?;
        }

        if let Some(path) = ca_file {
            let file = File::open(path)
                .map_err(|error| Error::Tls(format!("open CA file {}: {error}", path.display())))?;
            let mut reader = BufReader::new(file);
            for certificate in rustls_pemfile::certs(&mut reader) {
                let certificate = certificate.map_err(|error| {
                    Error::Tls(format!("read CA file {}: {error}", path.display()))
                })?;
                roots.add(certificate).map_err(|error| {
                    Error::Tls(format!(
                        "invalid CA certificate in {}: {error}",
                        path.display()
                    ))
                })?;
            }
        }

        for certificate in extra_roots {
            roots
                .add(certificate)
                .map_err(|error| Error::Tls(format!("invalid extra certificate root: {error}")))?;
        }

        if roots.is_empty() {
            return Err(Error::Tls(
                "no trusted certificate roots are available".to_string(),
            ));
        }

        let config = ClientConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .map_err(|error| Error::Tls(format!("configure TLS protocol versions: {error}")))?
            .with_root_certificates(roots)
            .with_no_client_auth();

        Ok(Self {
            connector: TlsConnector::from(Arc::new(config)),
        })
    }

    pub(crate) fn connector(&self) -> TlsConnector {
        self.connector.clone()
    }
}

/// Use the ring provider for broad platform support.
///
/// Rustls deprecates this constructor because ring does not provide
/// post-quantum key exchange. Classical TLS is sufficient for this milestone;
/// a PQ-capable provider can be selected later without changing the client.
#[allow(deprecated)]
pub(crate) fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Resolve the SNI and verification name for an upstream connection.
pub fn server_name(host: &str, override_name: Option<&str>) -> Result<ServerName<'static>> {
    let name = override_name.unwrap_or(host).trim();
    if name.is_empty() {
        return Err(Error::Tls("TLS server name must not be empty".to_string()));
    }

    if let Ok(address) = name.parse::<std::net::IpAddr>() {
        return Ok(ServerName::IpAddress(address.into()));
    }

    ServerName::try_from(name.to_string())
        .map_err(|error| Error::Tls(format!("invalid TLS server name {name}: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_server_name() {
        assert!(matches!(
            server_name("example.com", Some(" ")),
            Err(Error::Tls(_))
        ));
    }

    #[test]
    fn accepts_dns_and_ip_names() {
        assert!(server_name("imap.example.com", None).is_ok());
        assert!(server_name("127.0.0.1", None).is_ok());
    }

    #[test]
    fn rejects_missing_ca_file() {
        let result = TlsConnectorFactory::from_system(Some(Path::new("/missing/ca.pem")));
        assert!(matches!(result, Err(Error::Tls(_))));
    }
}
