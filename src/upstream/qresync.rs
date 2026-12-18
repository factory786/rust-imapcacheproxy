//! Dedicated QRESYNC selection over the public `async-imap` client API.
//!
//! `async-imap` does not expose QRESYNC parameters on `Session`, but its
//! unauthenticated `Client` exposes raw command/response access. This module
//! uses one short-lived connection to perform the QRESYNC `SELECT` and collect
//! `VANISHED` UIDs. The normal session remains responsible for all other
//! commands.

use crate::error::{Error, Result};
use crate::mailbox::AuthReference;
use async_imap::imap_proto::{Response, Status};
use secrecy::ExposeSecret;
use tokio::io::AsyncWriteExt;

use super::client::discover_capabilities;
use super::connection::{connect, ImapClient, UpstreamConnectionConfig};
use super::credentials::{CredentialProvider, UpstreamCredential};
use super::tls::TlsConnectorFactory;

/// Result of a QRESYNC mailbox selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QresyncSelection {
    /// UIDs expunged since the supplied modification sequence.
    pub vanished: Vec<u32>,
}

/// Inputs for a QRESYNC mailbox selection.
pub struct QresyncRequest<'a> {
    pub config: &'a UpstreamConnectionConfig,
    pub username: &'a str,
    pub auth_reference: &'a AuthReference,
    pub credentials: &'a dyn CredentialProvider,
    pub tls: &'a TlsConnectorFactory,
    pub mailbox: &'a str,
    pub uidvalidity: u32,
    pub modseq: u64,
}

/// Select a mailbox with QRESYNC and return the expunged UID set.
///
/// The caller must only use this when the server advertises QRESYNC and a
/// persisted UIDVALIDITY/modification-sequence pair exists.
pub async fn select_qresync(request: &QresyncRequest<'_>) -> Result<QresyncSelection> {
    let QresyncRequest {
        config,
        username,
        auth_reference,
        credentials,
        tls,
        mailbox,
        uidvalidity,
        modseq,
    } = *request;
    if uidvalidity == 0 {
        return Err(Error::InvalidData(
            "QRESYNC requires a non-zero UIDVALIDITY".to_string(),
        ));
    }
    if modseq == 0 {
        return Err(Error::InvalidData(
            "QRESYNC requires a non-zero modification sequence".to_string(),
        ));
    }

    let credential = credentials.credential(auth_reference).await?;
    let client_tls = match credential.client_certificate() {
        Some((certificate, private_key)) => tls.with_client_certificate(
            certificate.expose_secret().as_bytes(),
            private_key.expose_secret().as_bytes(),
        )?,
        None => tls.clone(),
    };
    let mut client = connect(config, &client_tls).await?;
    let credential = if matches!(credential, UpstreamCredential::Auto { .. }) {
        let capabilities = discover_capabilities(&mut client).await?;
        credential.select_auto(&capabilities)?
    } else {
        credential
    };
    match credential {
        UpstreamCredential::Password(password) => {
            let login = format!(
                "LOGIN {} {}",
                quote_atom(username)?,
                quote_atom(password.expose_secret())?
            );
            send_command(&mut client, "A0001", &login).await?;
            finish_command(&mut client, "LOGIN").await?;
        }
        UpstreamCredential::OAuthAccessToken(token) => {
            authenticate_xoauth2(&mut client, username, &token).await?;
        }
        UpstreamCredential::ClientCertificate { .. } => {
            authenticate_external(&mut client).await?;
        }
        UpstreamCredential::Auto { .. } => {
            return Err(Error::InvalidData(
                "auto authentication was not resolved before login".to_string(),
            ))
        }
    }

    let command = format!(
        "SELECT {} (QRESYNC ({} {}))",
        quote_mailbox(mailbox)?,
        uidvalidity,
        modseq
    );
    send_command(&mut client, "A0002", &command).await?;
    let selection = finish_qresync(&mut client).await?;

    let _ = send_command(&mut client, "A0003", "LOGOUT").await;
    Ok(selection)
}

async fn send_command(client: &mut ImapClient, tag: &str, command: &str) -> Result<()> {
    let stream = client.get_mut();
    stream
        .write_all(format!("{tag} {command}\r\n").as_bytes())
        .await?;
    stream.flush().await?;
    Ok(())
}

async fn authenticate_external(client: &mut ImapClient) -> Result<()> {
    send_command(client, "A0001", "AUTHENTICATE EXTERNAL").await?;
    loop {
        let Some(response) = client.read_response().await? else {
            return Err(Error::Network(
                "upstream closed the connection during AUTHENTICATE".to_string(),
            ));
        };
        match response.parsed() {
            Response::Continue(_) => {
                let stream = client.get_mut();
                stream.write_all(b"\r\n").await?;
                stream.flush().await?;
            }
            Response::Done { status, .. } => {
                return match status {
                    Status::Ok => Ok(()),
                    Status::No => Err(Error::Authentication(
                        "upstream rejected the client certificate".to_string(),
                    )),
                    Status::Bad => Err(Error::Protocol(
                        "upstream rejected AUTHENTICATE EXTERNAL".to_string(),
                    )),
                    other => Err(Error::Protocol(format!(
                        "unexpected AUTHENTICATE status: {other:?}"
                    ))),
                };
            }
            _ => {}
        }
    }
}

async fn authenticate_xoauth2(
    client: &mut ImapClient,
    username: &str,
    token: &secrecy::SecretString,
) -> Result<()> {
    use base64::Engine;
    use secrecy::ExposeSecret;
    send_command(client, "A0001", "AUTHENTICATE XOAUTH2").await?;
    loop {
        let Some(response) = client.read_response().await? else {
            return Err(Error::Network(
                "upstream closed the connection during AUTHENTICATE".to_string(),
            ));
        };
        match response.parsed() {
            Response::Continue(_) => {
                let payload = format!(
                    "user={}\x01auth=Bearer {}\x01\x01",
                    username,
                    token.expose_secret()
                );
                let encoded = base64::engine::general_purpose::STANDARD.encode(payload);
                let stream = client.get_mut();
                stream
                    .write_all(format!("{encoded}\r\n").as_bytes())
                    .await?;
                stream.flush().await?;
            }
            Response::Done { status, .. } => {
                return match status {
                    Status::Ok => Ok(()),
                    Status::No => Err(Error::Authentication(
                        "upstream rejected the OAuth credentials".to_string(),
                    )),
                    Status::Bad => Err(Error::Protocol(
                        "upstream rejected AUTHENTICATE XOAUTH2".to_string(),
                    )),
                    other => Err(Error::Protocol(format!(
                        "unexpected AUTHENTICATE status: {other:?}"
                    ))),
                };
            }
            _ => {}
        }
    }
}

async fn finish_qresync(client: &mut ImapClient) -> Result<QresyncSelection> {
    let mut vanished = Vec::new();
    loop {
        let Some(response) = client.read_response().await? else {
            return Err(Error::Network(
                "upstream closed the connection during QRESYNC SELECT".to_string(),
            ));
        };
        match response.parsed() {
            Response::Vanished { uids, .. } => {
                for range in uids {
                    vanished.extend(range.clone());
                }
            }
            Response::Done { status, .. } => {
                return match status {
                    Status::Ok => {
                        vanished.sort_unstable();
                        vanished.dedup();
                        Ok(QresyncSelection { vanished })
                    }
                    Status::No => Err(Error::Protocol(
                        "upstream rejected QRESYNC SELECT".to_string(),
                    )),
                    Status::Bad => Err(Error::Protocol(
                        "upstream rejected the QRESYNC SELECT syntax".to_string(),
                    )),
                    other => Err(Error::Protocol(format!(
                        "unexpected QRESYNC completion status: {other:?}"
                    ))),
                };
            }
            _ => {}
        }
    }
}

async fn finish_command(client: &mut ImapClient, command: &str) -> Result<()> {
    loop {
        let Some(response) = client.read_response().await? else {
            return Err(Error::Network(format!(
                "upstream closed the connection during {command}"
            )));
        };
        if let Response::Done { status, .. } = response.parsed() {
            return match status {
                Status::Ok => Ok(()),
                Status::No => Err(Error::Authentication(
                    "upstream rejected the QRESYNC connection credentials".to_string(),
                )),
                Status::Bad => Err(Error::Protocol(format!(
                    "upstream rejected the {command} command"
                ))),
                other => Err(Error::Protocol(format!(
                    "unexpected {command} completion status: {other:?}"
                ))),
            };
        }
    }
}

fn quote_atom(value: &str) -> Result<String> {
    if value.contains(['\r', '\n', '\0']) {
        return Err(Error::InvalidData(
            "IMAP credentials must not contain control characters".to_string(),
        ));
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

fn quote_mailbox(value: &str) -> Result<String> {
    if value.is_empty() || value.contains(['\r', '\n', '\0']) {
        return Err(Error::InvalidData(
            "mailbox name must not be empty or contain control characters".to_string(),
        ));
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::mailbox::TlsMode;
    use crate::upstream::credentials::StaticCredentialProvider;
    use crate::upstream::test_server::{spawn_tls, TestServerOptions};

    #[tokio::test]
    async fn selects_qresync_and_collects_vanished_uids() {
        let server = spawn_tls(TestServerOptions {
            vanished: vec![2, 3],
            ..TestServerOptions::default()
        })
        .await;
        let config = UpstreamConnectionConfig {
            host: "localhost".to_string(),
            port: server.addr.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("localhost".to_string()),
            allow_plaintext: false,
            connection_timeout: Duration::from_secs(5),
        };
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();

        let selection = select_qresync(&QresyncRequest {
            config: &config,
            username: "user@example.com",
            auth_reference: &reference,
            credentials: &credentials,
            tls: &tls,
            mailbox: "INBOX",
            uidvalidity: 1,
            modseq: 7,
        })
        .await
        .unwrap();
        assert_eq!(selection.vanished, vec![2, 3]);
    }

    struct AutoProvider;

    #[async_trait::async_trait]
    impl CredentialProvider for AutoProvider {
        async fn password(&self, _reference: &AuthReference) -> Result<secrecy::SecretString> {
            Err(Error::Authentication("password not available".to_string()))
        }

        async fn credential(&self, _reference: &AuthReference) -> Result<UpstreamCredential> {
            Ok(UpstreamCredential::Auto {
                password: Some(secrecy::SecretString::from("secret")),
                oauth: None,
                client_certificate: None,
            })
        }
    }

    #[tokio::test]
    async fn selects_qresync_with_auto_authentication() {
        let server = spawn_tls(TestServerOptions {
            vanished: vec![4],
            ..TestServerOptions::default()
        })
        .await;
        let config = UpstreamConnectionConfig {
            host: "localhost".to_string(),
            port: server.addr.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("localhost".to_string()),
            allow_plaintext: false,
            connection_timeout: Duration::from_secs(5),
        };
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();
        let credentials = AutoProvider;
        let reference = AuthReference::new("test-credentials").unwrap();

        let selection = select_qresync(&QresyncRequest {
            config: &config,
            username: "user@example.com",
            auth_reference: &reference,
            credentials: &credentials,
            tls: &tls,
            mailbox: "INBOX",
            uidvalidity: 1,
            modseq: 7,
        })
        .await
        .unwrap();
        assert_eq!(selection.vanished, vec![4]);
    }

    #[test]
    fn quotes_mailbox_names_and_rejects_controls() {
        assert_eq!(quote_mailbox("INBOX").unwrap(), "\"INBOX\"");
        assert_eq!(
            quote_mailbox("Work \"Archive\"").unwrap(),
            "\"Work \\\"Archive\\\"\""
        );
        assert!(quote_mailbox("bad\r\nname").is_err());
        assert!(quote_mailbox("").is_err());
    }
}
