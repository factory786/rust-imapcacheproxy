//! Minimal SMTP submission client with TLS, STARTTLS, and AUTH support.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use secrecy::ExposeSecret;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use crate::config::{SecurityMode, SmtpConfig};
use crate::error::{Error, Result};
use crate::mailbox::AuthReference;
use crate::upstream::credentials::CredentialProvider;
use crate::upstream::tls::{server_name, TlsConnectorFactory};

const SMTP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_LINE: usize = 8192;

enum SmtpStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for SmtpStream {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(context, buffer),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_read(context, buffer),
        }
    }
}

impl AsyncWrite for SmtpStream {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(context, buffer),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write(context, buffer),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(context),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(context),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(context),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(context),
        }
    }
}

/// One message to submit.
pub struct SmtpMessage<'a> {
    pub from: &'a str,
    pub recipients: &'a [String],
    pub content: &'a [u8],
}

/// Submit one message using the account's SMTP settings.
pub async fn submit(
    config: &SmtpConfig,
    account_auth_reference: &AuthReference,
    credentials: &dyn CredentialProvider,
    tls: &TlsConnectorFactory,
    message: &SmtpMessage<'_>,
) -> Result<()> {
    if message.recipients.is_empty() {
        return Err(Error::InvalidData(
            "SMTP submission requires at least one recipient".to_string(),
        ));
    }
    let reference = if config.auth_reference.trim().is_empty() {
        account_auth_reference.clone()
    } else {
        AuthReference::new(config.auth_reference.clone())?
    };
    let password = if config.username.trim().is_empty() {
        None
    } else {
        Some(credentials.password(&reference).await?)
    };

    let tcp = tokio::time::timeout(
        SMTP_TIMEOUT,
        TcpStream::connect((config.host.as_str(), config.port)),
    )
    .await
    .map_err(|_| Error::Network("SMTP connection timed out".to_string()))??;
    tcp.set_nodelay(true).ok();
    let mut client = SmtpClient {
        stream: match config.security {
            SecurityMode::Tls => SmtpStream::Tls(Box::new(connect_tls(config, tls, tcp).await?)),
            SecurityMode::StartTls | SecurityMode::Plaintext => SmtpStream::Plain(tcp),
        },
    };
    expect(&mut client, 220, "greeting").await?;
    let hostname = local_hostname();
    let mut capabilities = ehlo(&mut client, &hostname).await?;

    if config.security == SecurityMode::StartTls {
        client.command("STARTTLS", &[220]).await?;
        let SmtpStream::Plain(tcp) = client.stream else {
            return Err(Error::Unsupported(
                "STARTTLS requires a plaintext SMTP stream".to_string(),
            ));
        };
        client = SmtpClient {
            stream: SmtpStream::Tls(Box::new(connect_tls(config, tls, tcp).await?)),
        };
        capabilities = ehlo(&mut client, &hostname).await?;
    }

    if let Some(password) = password {
        authenticate(
            &mut client,
            &config.username,
            password.expose_secret(),
            &capabilities,
        )
        .await?;
    }

    let from = sanitize_address(message.from)?;
    client
        .command(&format!("MAIL FROM:<{from}>"), &[250])
        .await?;
    for recipient in message.recipients {
        let recipient = sanitize_address(recipient)?;
        client
            .command(&format!("RCPT TO:<{recipient}>"), &[250, 251])
            .await?;
    }
    client.command("DATA", &[354]).await?;
    client.stream.write_all(&dot_stuff(message.content)).await?;
    client.stream.write_all(b"\r\n.\r\n").await?;
    client.stream.flush().await?;
    client.expect(250).await?;
    let _ = client.command("QUIT", &[221]).await;
    Ok(())
}

async fn connect_tls(
    config: &SmtpConfig,
    tls: &TlsConnectorFactory,
    tcp: TcpStream,
) -> Result<TlsStream<TcpStream>> {
    let name = server_name(&config.host, config.tls_server_name.as_deref())?;
    tokio::time::timeout(SMTP_TIMEOUT, tls.connector().connect(name, tcp))
        .await
        .map_err(|_| Error::Tls("SMTP TLS handshake timed out".to_string()))?
        .map_err(|error| Error::Tls(format!("SMTP TLS handshake failed: {error}")))
}

struct SmtpClient {
    stream: SmtpStream,
}

impl SmtpClient {
    async fn command(&mut self, command: &str, expected: &[u16]) -> Result<Vec<String>> {
        if command.contains(['\r', '\n']) {
            return Err(Error::InvalidData(
                "SMTP command must not contain line breaks".to_string(),
            ));
        }
        self.stream
            .write_all(format!("{command}\r\n").as_bytes())
            .await?;
        self.stream.flush().await?;
        let response = self.read_response().await?;
        if !expected.contains(&response.code) {
            return Err(Error::Network(format!(
                "SMTP {command} failed with {}: {}",
                response.code,
                response.lines.join(" ")
            )));
        }
        Ok(response.lines)
    }

    async fn expect(&mut self, code: u16) -> Result<Vec<String>> {
        let response = self.read_response().await?;
        if response.code != code {
            return Err(Error::Network(format!(
                "SMTP expected {code}, got {}: {}",
                response.code,
                response.lines.join(" ")
            )));
        }
        Ok(response.lines)
    }

    async fn read_response(&mut self) -> Result<SmtpResponse> {
        let mut lines = Vec::new();
        loop {
            let line = read_line(&mut self.stream).await?;
            if line.len() < 3 {
                return Err(Error::Protocol("short SMTP response".to_string()));
            }
            let code = line[..3]
                .parse::<u16>()
                .map_err(|_| Error::Protocol(format!("invalid SMTP response: {line:?}")))?;
            lines.push(line.get(4..).unwrap_or("").to_string());
            match line.as_bytes().get(3) {
                Some(b'-') => continue,
                Some(b' ') => return Ok(SmtpResponse { code, lines }),
                _ => return Err(Error::Protocol(format!("invalid SMTP response: {line:?}"))),
            }
        }
    }
}

struct SmtpResponse {
    code: u16,
    lines: Vec<String>,
}

async fn read_line(stream: &mut SmtpStream) -> Result<String> {
    let mut line = Vec::new();
    loop {
        let byte = stream.read_u8().await?;
        if byte == b'\n' {
            break;
        }
        if line.len() >= MAX_LINE {
            return Err(Error::Protocol("SMTP response line too long".to_string()));
        }
        line.push(byte);
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    String::from_utf8(line)
        .map_err(|_| Error::Protocol("SMTP response is not valid UTF-8".to_string()))
}

async fn expect(client: &mut SmtpClient, code: u16, label: &str) -> Result<()> {
    client
        .expect(code)
        .await
        .map(|_| ())
        .map_err(|error| Error::Network(format!("SMTP {label}: {error}")))
}

async fn ehlo(client: &mut SmtpClient, hostname: &str) -> Result<Vec<String>> {
    client
        .command(&format!("EHLO {hostname}"), &[250])
        .await
        .map_err(|error| Error::Network(format!("SMTP EHLO failed: {error}")))
}

async fn authenticate(
    client: &mut SmtpClient,
    username: &str,
    password: &str,
    capabilities: &[String],
) -> Result<()> {
    let auth_line = capabilities
        .iter()
        .find(|line| line.to_ascii_uppercase().starts_with("AUTH"))
        .map(|line| line.to_ascii_uppercase())
        .unwrap_or_default();
    if auth_line.contains("PLAIN") {
        let payload = base64(&format!("\0{username}\0{password}"));
        client
            .command(&format!("AUTH PLAIN {payload}"), &[235])
            .await?;
    } else if auth_line.contains("LOGIN") {
        client.command("AUTH LOGIN", &[334]).await?;
        client.command(&base64(username), &[334]).await?;
        client.command(&base64(password), &[235]).await?;
    } else {
        return Err(Error::Unsupported(
            "SMTP server does not advertise AUTH PLAIN or AUTH LOGIN".to_string(),
        ));
    }
    Ok(())
}

fn sanitize_address(value: &str) -> Result<String> {
    let value = value.trim();
    let value = value
        .strip_prefix('<')
        .and_then(|value| value.strip_suffix('>'))
        .unwrap_or(value);
    if value.is_empty() || !value.contains('@') || value.contains(['\r', '\n', '<', '>', ' ']) {
        return Err(Error::InvalidData(format!(
            "invalid SMTP address: {value:?}"
        )));
    }
    Ok(value.to_string())
}

fn local_hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "localhost".to_string())
}

fn dot_stuff(content: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(content.len() + 16);
    let mut line_start = true;
    for (index, byte) in content.iter().copied().enumerate() {
        if line_start && byte == b'.' {
            output.push(b'.');
        }
        if byte == b'\n' {
            if index == 0 || content[index - 1] != b'\r' {
                output.push(b'\r');
            }
            output.push(b'\n');
            line_start = true;
        } else {
            output.push(byte);
            line_start = false;
        }
    }
    output
}

fn base64(input: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = input.as_bytes();
    let mut output = String::new();
    for chunk in bytes.chunks(3) {
        let value = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        output.push(TABLE[((value >> 18) & 0x3f) as usize] as char);
        output.push(TABLE[((value >> 12) & 0x3f) as usize] as char);
        output.push(if chunk.len() > 1 {
            TABLE[((value >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            TABLE[(value & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dot_stuffs_and_normalizes_line_endings() {
        assert_eq!(
            dot_stuff(b"Subject: x\n\n.line\nnormal"),
            b"Subject: x\r\n\r\n..line\r\nnormal".to_vec()
        );
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64("user"), "dXNlcg==");
        assert_eq!(base64("\0user\0pass"), "AHVzZXIAcGFzcw==");
    }

    #[tokio::test]
    async fn submits_plaintext_message_with_auth() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_server = Arc::clone(&captured);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut reader = BufReader::new(reader);
            writer.write_all(b"220 test ESMTP\r\n").await.unwrap();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let upper = line.to_ascii_uppercase();
                if upper.starts_with("EHLO") {
                    writer
                        .write_all(b"250-test\r\n250-AUTH PLAIN LOGIN\r\n250 OK\r\n")
                        .await
                        .unwrap();
                } else if upper.starts_with("AUTH PLAIN") {
                    writer
                        .write_all(b"235 2.7.0 authenticated\r\n")
                        .await
                        .unwrap();
                } else if upper.starts_with("MAIL FROM") || upper.starts_with("RCPT TO") {
                    writer.write_all(b"250 2.1.0 OK\r\n").await.unwrap();
                } else if upper.starts_with("DATA") {
                    writer.write_all(b"354 end with .\r\n").await.unwrap();
                    let mut body = Vec::new();
                    loop {
                        let mut data_line = Vec::new();
                        reader.read_until(b'\n', &mut data_line).await.unwrap();
                        if data_line == b".\r\n" {
                            break;
                        }
                        body.extend_from_slice(&data_line);
                    }
                    *captured_server.lock().unwrap() = body;
                    writer.write_all(b"250 2.0.0 queued\r\n").await.unwrap();
                } else if upper.starts_with("QUIT") {
                    writer.write_all(b"221 bye\r\n").await.unwrap();
                    break;
                }
            }
        });

        let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let tls = TlsConnectorFactory::with_extra_roots(None, vec![certified.cert.der().clone()])
            .unwrap();
        let config = SmtpConfig {
            host: "127.0.0.1".to_string(),
            port: addr.port(),
            security: SecurityMode::Plaintext,
            username: "user".to_string(),
            auth_reference: String::new(),
            from: "sender@example.com".to_string(),
            allow_plaintext: true,
            ..SmtpConfig::default()
        };
        let credentials = crate::upstream::credentials::StaticCredentialProvider::new("pass");
        let reference = AuthReference::new("test").unwrap();
        submit(
            &config,
            &reference,
            &credentials,
            &tls,
            &SmtpMessage {
                from: "sender@example.com",
                recipients: &["to@example.com".to_string()],
                content: b"Subject: hi\n\n.line\n",
            },
        )
        .await
        .unwrap();
        server.await.unwrap();
        let body = captured.lock().unwrap().clone();
        assert!(
            body.windows(6).any(|window| window == b"..line"),
            "{:?}",
            String::from_utf8_lossy(&body)
        );
    }

    #[test]
    fn sanitizes_addresses() {
        assert_eq!(
            sanitize_address(" <a@example.com> ").unwrap(),
            "a@example.com"
        );
        assert!(sanitize_address("bad\r\naddress").is_err());
    }
}
