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
    roots: Arc<RootCertStore>,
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

        let roots = Arc::new(roots);
        let config = ClientConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .map_err(|error| Error::Tls(format!("configure TLS protocol versions: {error}")))?
            .with_root_certificates((*roots).clone())
            .with_no_client_auth();

        Ok(Self {
            connector: TlsConnector::from(Arc::new(config)),
            roots,
        })
    }

    /// Add a client certificate and private key for mutual TLS.
    pub fn with_client_certificate(
        &self,
        certificate_pem: &[u8],
        private_key_pem: &[u8],
    ) -> Result<Self> {
        let mut certificate_reader = BufReader::new(certificate_pem);
        let certificates = rustls_pemfile::certs(&mut certificate_reader)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| Error::Tls(format!("read client certificate: {error}")))?;
        if certificates.is_empty() {
            return Err(Error::Tls(
                "client certificate file contains no certificates".to_string(),
            ));
        }
        let mut key_reader = BufReader::new(private_key_pem);
        let key = rustls_pemfile::private_key(&mut key_reader)
            .map_err(|error| Error::Tls(format!("read client private key: {error}")))?
            .ok_or_else(|| Error::Tls("client private key file contains no key".to_string()))?;
        let config = ClientConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .map_err(|error| Error::Tls(format!("configure TLS protocol versions: {error}")))?
            .with_root_certificates((*self.roots).clone())
            .with_client_auth_cert(certificates, key)
            .map_err(|error| Error::Tls(format!("configure client certificate: {error}")))?;
        Ok(Self {
            connector: TlsConnector::from(Arc::new(config)),
            roots: Arc::clone(&self.roots),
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

    #[test]
    fn configures_client_certificate_and_rejects_invalid_material() {
        let certificate =
            rcgen::generate_simple_self_signed(vec!["example.com".to_string()]).unwrap();
        let roots = vec![certificate.cert.der().clone()];
        let factory = TlsConnectorFactory::with_extra_roots(None, roots).unwrap();
        assert!(factory
            .with_client_certificate(
                certificate.cert.pem().as_bytes(),
                certificate.signing_key.serialize_pem().as_bytes()
            )
            .is_ok());
        assert!(matches!(
            factory.with_client_certificate(b"not a certificate", b"not a key"),
            Err(Error::Tls(_))
        ));
    }
}
