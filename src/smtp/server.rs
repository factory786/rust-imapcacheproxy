//! Inbound SMTP submission listener and account/global routing.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use base64::Engine;
use log::{debug, info, warn};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

use crate::config::{normalize_smtp_address, parse_smtp_mailbox, SecurityMode, SmtpListenerConfig};
use crate::error::{Error, Result};
use crate::mailbox::AccountId;
use crate::notifications::{Notice, NoticeSeverity, NotificationService};
use crate::server::{load_server_tls, LocalAuthenticator};
use crate::service::MailboxService;

const MAX_COMMAND_LINE: usize = 4 * 1024;
const RATE_WINDOW: Duration = Duration::from_secs(60);

/// One account identity accepted by the listener.
#[derive(Debug, Clone)]
pub struct SmtpRoute {
    pub account: AccountId,
    pub outbox_name: String,
    pub identity: String,
}

/// Global fallback route used when no account identity matches.
#[derive(Debug, Clone)]
pub struct SmtpFallbackRoute {
    pub envelope_from: String,
}

/// A running SMTP submission listener.
pub struct SmtpListenerHandle {
    pub local_addr: SocketAddr,
    task: Option<JoinHandle<()>>,
    shutdown: watch::Sender<bool>,
}

impl SmtpListenerHandle {
    pub fn request_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

impl Drop for SmtpListenerHandle {
    fn drop(&mut self) {
        self.request_shutdown();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// Bind and start the SMTP submission listener.
pub async fn bind(
    config: SmtpListenerConfig,
    service: Arc<MailboxService>,
    auth: Arc<dyn LocalAuthenticator>,
    routes: Vec<SmtpRoute>,
    fallback: Option<SmtpFallbackRoute>,
    notifications: Arc<NotificationService>,
) -> Result<SmtpListenerHandle> {
    config.validate()?;
    let listen = config.listen.ok_or_else(|| {
        Error::Config("smtp_listener listen is required when enabled".to_string())
    })?;
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|error| Error::Network(format!("bind SMTP listener {listen}: {error}")))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| Error::Network(format!("SMTP listener address: {error}")))?;
    let tls = match config.security {
        SecurityMode::Plaintext => None,
        SecurityMode::StartTls | SecurityMode::Tls => {
            let cert = config.tls_cert.as_deref().ok_or_else(|| {
                Error::Config("smtp_listener TLS mode requires tls_cert".to_string())
            })?;
            let key = config.tls_key.as_deref().ok_or_else(|| {
                Error::Config("smtp_listener TLS mode requires tls_key".to_string())
            })?;
            Some(TlsAcceptor::from(Arc::new(load_server_tls(cert, key)?)))
        }
    };
    let limiter = Arc::new(RateLimiter::new(config.rate_limit_per_minute));
    let (shutdown, mut receiver) = watch::channel(false);
    let task = tokio::spawn(async move {
        let mut clients = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                changed = receiver.changed() => {
                    if changed.is_err() || *receiver.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        let service = Arc::clone(&service);
                        let auth = Arc::clone(&auth);
                        let routes = routes.clone();
                        let fallback = fallback.clone();
                        let notifications = Arc::clone(&notifications);
                        let limiter = Arc::clone(&limiter);
                        let tls = tls.clone();
                        let security = config.security;
                        let max_message_bytes = config.max_message_bytes;
                        let max_recipients = config.max_recipients;
                        clients.spawn(async move {
                            if let Err(error) = handle_connection(
                                stream,
                                peer,
                                security,
                                tls,
                                service,
                                auth,
                                routes,
                                fallback,
                                notifications,
                                limiter,
                                max_message_bytes,
                                max_recipients,
                            )
                            .await
                            {
                                debug!("SMTP client {peer} disconnected: {error}");
                            }
                        });
                    }
                    Err(error) => {
                        warn!("SMTP accept failed: {error}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
            }
        }
        clients.abort_all();
        while clients.join_next().await.is_some() {}
        info!("SMTP submission listener stopped");
    });
    Ok(SmtpListenerHandle {
        local_addr,
        task: Some(task),
        shutdown,
    })
}

#[allow(clippy::too_many_arguments)]
async fn handle_connection(
    stream: TcpStream,
    peer: SocketAddr,
    security: SecurityMode,
    tls: Option<TlsAcceptor>,
    service: Arc<MailboxService>,
    auth: Arc<dyn LocalAuthenticator>,
    routes: Vec<SmtpRoute>,
    fallback: Option<SmtpFallbackRoute>,
    notifications: Arc<NotificationService>,
    limiter: Arc<RateLimiter>,
    max_message_bytes: u64,
    max_recipients: usize,
) -> Result<()> {
    let initial = match security {
        SecurityMode::Tls => {
            let acceptor = tls.clone().ok_or_else(|| {
                Error::Config("SMTP TLS mode requires a TLS acceptor".to_string())
            })?;
            SmtpStream::Tls(Box::new(acceptor.accept(stream).await.map_err(
                |error| Error::Network(format!("SMTP TLS handshake: {error}")),
            )?))
        }
        SecurityMode::Plaintext | SecurityMode::StartTls => SmtpStream::Plain(stream),
    };
    let mut connection = SmtpConnection::new(initial);
    let mut authenticated = false;
    let mut mail_from: Option<String> = None;
    let mut recipients: Vec<String> = Vec::new();
    let mut tls_active = security == SecurityMode::Tls;
    connection
        .write_all(b"220 imapcacheproxy ESMTP submission\r\n")
        .await?;
    loop {
        let Some(line) = connection.read_line(MAX_COMMAND_LINE).await? else {
            break;
        };
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        if text.is_empty() {
            connection.write_all(b"500 5.5.2 Empty command\r\n").await?;
            continue;
        }
        let (verb, argument) = match text.split_once(char::is_whitespace) {
            Some((verb, argument)) => (verb.to_ascii_uppercase(), argument.trim()),
            None => (text.to_ascii_uppercase(), ""),
        };
        match verb.as_str() {
            "EHLO" => {
                let mut response = String::from("250-imapcacheproxy\r\n250-AUTH PLAIN LOGIN\r\n");
                if security == SecurityMode::StartTls && !tls_active {
                    response.push_str("250-STARTTLS\r\n");
                }
                response.push_str("250 HELP\r\n");
                connection.write_all(response.as_bytes()).await?;
            }
            "HELO" => connection.write_all(b"250 imapcacheproxy\r\n").await?,
            "AUTH" => {
                if authenticated {
                    connection
                        .write_all(b"503 5.5.1 Already authenticated\r\n")
                        .await?;
                    continue;
                }
                match authenticate(&mut connection, &auth, argument).await? {
                    true => {
                        authenticated = true;
                        connection.write_all(b"235 2.7.0 Authentication successful\r\n").await?;
                    }
                    false => {
                        connection
                            .write_all(b"535 5.7.8 Authentication failed\r\n")
                            .await?;
                    }
                }
            }
            "STARTTLS" => {
                if security != SecurityMode::StartTls || tls_active {
                    connection
                        .write_all(b"454 4.7.0 STARTTLS not available\r\n")
                        .await?;
                    continue;
                }
                let Some(acceptor) = tls.clone() else {
                    connection
                        .write_all(b"454 4.7.0 STARTTLS not configured\r\n")
                        .await?;
                    continue;
                };
                connection.write_all(b"220 2.0.0 Ready to start TLS\r\n").await?;
                connection.upgrade_tls(acceptor).await?;
                tls_active = true;
                authenticated = false;
                mail_from = None;
                recipients.clear();
            }
            "MAIL" => {
                if !authenticated {
                    connection
                        .write_all(b"530 5.7.0 Authentication required\r\n")
                        .await?;
                    continue;
                }
                let Some(address) = parse_path(argument, "FROM:") else {
                    connection
                        .write_all(b"501 5.5.2 Invalid MAIL FROM\r\n")
                        .await?;
                    continue;
                };
                if address.trim().is_empty() {
                    connection
                        .write_all(b"553 5.7.1 Empty MAIL FROM is not allowed\r\n")
                        .await?;
                    continue;
                }
                match normalize_smtp_address(&address) {
                    Ok(address) => {
                        mail_from = Some(address);
                        recipients.clear();
                        connection.write_all(b"250 2.1.0 Sender accepted\r\n").await?;
                    }
                    Err(_) => {
                        connection
                            .write_all(b"501 5.1.7 Invalid sender address\r\n")
                            .await?;
                    }
                }
            }
            "RCPT" => {
                if !authenticated {
                    connection
                        .write_all(b"530 5.7.0 Authentication required\r\n")
                        .await?;
                    continue;
                }
                if mail_from.is_none() {
                    connection
                        .write_all(b"503 5.5.1 MAIL FROM required\r\n")
                        .await?;
                    continue;
                }
                let Some(address) = parse_path(argument, "TO:") else {
                    connection
                        .write_all(b"501 5.5.2 Invalid RCPT TO\r\n")
                        .await?;
                    continue;
                };
                match normalize_smtp_address(&address) {
                    Ok(address) => {
                        if recipients.len() >= max_recipients {
                            connection
                                .write_all(b"452 4.5.3 Too many recipients\r\n")
                                .await?;
                            continue;
                        }
                        if !recipients.contains(&address) {
                            recipients.push(address);
                        }
                        connection.write_all(b"250 2.1.5 Recipient accepted\r\n").await?;
                    }
                    Err(_) => {
                        connection
                            .write_all(b"501 5.1.3 Invalid recipient address\r\n")
                            .await?;
                    }
                }
            }
            "DATA" => {
                if !authenticated {
                    connection
                        .write_all(b"530 5.7.0 Authentication required\r\n")
                        .await?;
                    continue;
                }
                let Some(sender) = mail_from.clone() else {
                    connection
                        .write_all(b"503 5.5.1 MAIL FROM required\r\n")
                        .await?;
                    continue;
                };
                if recipients.is_empty() {
                    connection
                        .write_all(b"503 5.5.1 RCPT TO required\r\n")
                        .await?;
                    continue;
                }
                if !limiter.allow() {
                    connection
                        .write_all(b"452 4.7.1 Submission rate limit exceeded\r\n")
                        .await?;
                    continue;
                }
                connection.write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n").await?;
                let (content, too_large) = read_data(&mut connection, max_message_bytes).await?;
                if too_large {
                    connection
                        .write_all(b"552 5.3.4 Message exceeds fixed maximum size\r\n")
                        .await?;
                    mail_from = None;
                    recipients.clear();
                    continue;
                }
                match route_message(
                    &service,
                    &routes,
                    fallback.as_ref(),
                    &notifications,
                    &sender,
                    &recipients,
                    &content,
                )
                .await
                {
                    Ok(()) => {
                        connection.write_all(b"250 2.0.0 Message queued\r\n").await?;
                        mail_from = None;
                        recipients.clear();
                    }
                    Err(RouteFailure::Permanent(message)) => {
                        connection
                            .write_all(format!("550 5.7.1 {message}\r\n").as_bytes())
                            .await?;
                        mail_from = None;
                        recipients.clear();
                    }
                    Err(RouteFailure::Temporary(message)) => {
                        connection
                            .write_all(format!("451 4.3.0 {message}\r\n").as_bytes())
                            .await?;
                        mail_from = None;
                        recipients.clear();
                    }
                }
            }
            "RSET" => {
                mail_from = None;
                recipients.clear();
                connection.write_all(b"250 2.0.0 Reset\r\n").await?;
            }
            "NOOP" => connection.write_all(b"250 2.0.0 OK\r\n").await?,
            "HELP" => connection
                .write_all(b"214 2.0.0 Supported: EHLO HELO AUTH STARTTLS MAIL RCPT DATA RSET NOOP QUIT\r\n")
                .await?,
            "QUIT" => {
                connection.write_all(b"221 2.0.0 Bye\r\n").await?;
                break;
            }
            _ => {
                connection
                    .write_all(b"502 5.5.1 Command not implemented\r\n")
                    .await?;
            }
        }
    }
    debug!("SMTP client {peer} closed");
    Ok(())
}

async fn authenticate(
    connection: &mut SmtpConnection,
    auth: &Arc<dyn LocalAuthenticator>,
    argument: &str,
) -> Result<bool> {
    let (mechanism, initial) = match argument.split_once(char::is_whitespace) {
        Some((mechanism, initial)) => (mechanism.to_ascii_uppercase(), initial.trim()),
        None => (argument.to_ascii_uppercase(), ""),
    };
    match mechanism.as_str() {
        "PLAIN" => {
            let payload = if initial.is_empty() {
                connection.write_all(b"334 \r\n").await?;
                let Some(line) = connection.read_line(MAX_COMMAND_LINE).await? else {
                    return Ok(false);
                };
                String::from_utf8_lossy(&line).trim().to_string()
            } else {
                initial.to_string()
            };
            let Some((user, password)) = decode_plain(&payload) else {
                return Ok(false);
            };
            Ok(auth.authenticate(&user, &password).is_some())
        }
        "LOGIN" => {
            connection.write_all(b"334 VXNlcm5hbWU6\r\n").await?;
            let Some(line) = connection.read_line(MAX_COMMAND_LINE).await? else {
                return Ok(false);
            };
            let Some(user) = decode_base64_text(&line) else {
                return Ok(false);
            };
            connection.write_all(b"334 UGFzc3dvcmQ6\r\n").await?;
            let Some(line) = connection.read_line(MAX_COMMAND_LINE).await? else {
                return Ok(false);
            };
            let Some(password) = decode_base64_text(&line) else {
                return Ok(false);
            };
            Ok(auth.authenticate(&user, &password).is_some())
        }
        _ => Ok(false),
    }
}

async fn read_data(
    connection: &mut SmtpConnection,
    max_message_bytes: u64,
) -> Result<(Vec<u8>, bool)> {
    let max = usize::try_from(max_message_bytes).unwrap_or(usize::MAX);
    let mut content = Vec::new();
    let mut too_large = false;
    loop {
        let Some(mut line) = connection.read_line(max.saturating_add(2)).await? else {
            return Err(Error::Network(
                "SMTP connection closed during DATA".to_string(),
            ));
        };
        if line == b"." {
            break;
        }
        if line.starts_with(b"..") {
            line.remove(0);
        }
        if content.len().saturating_add(line.len()).saturating_add(2) > max {
            too_large = true;
        } else if !too_large {
            content.extend_from_slice(&line);
            content.extend_from_slice(b"\r\n");
        }
    }
    Ok((content, too_large))
}

#[derive(Debug)]
enum RouteFailure {
    Permanent(String),
    Temporary(String),
}

async fn route_message(
    service: &MailboxService,
    routes: &[SmtpRoute],
    fallback: Option<&SmtpFallbackRoute>,
    notifications: &NotificationService,
    envelope_from: &str,
    recipients: &[String],
    content: &[u8],
) -> std::result::Result<(), RouteFailure> {
    let from = extract_from(content).map_err(RouteFailure::Permanent)?;
    let matching: Vec<&SmtpRoute> = routes
        .iter()
        .filter(|route| route.identity == from)
        .collect();
    match matching.as_slice() {
        [route] => {
            if envelope_from != from {
                return Err(RouteFailure::Permanent(
                    "MAIL FROM does not match the From header".to_string(),
                ));
            }
            service
                .append_outbox_message(
                    route.account,
                    &route.outbox_name,
                    &from,
                    recipients,
                    content,
                )
                .await
                .map_err(|error| RouteFailure::Temporary(error.to_string()))?;
            Ok(())
        }
        [] => {
            let Some(fallback) = fallback else {
                return Err(RouteFailure::Permanent(
                    "No account SMTP identity matches the From header".to_string(),
                ));
            };
            service
                .enqueue_global_outbox(&fallback.envelope_from, recipients, content)
                .await
                .map_err(|error| RouteFailure::Temporary(error.to_string()))?;
            notifications.notify(&Notice::new(
                NoticeSeverity::Warning,
                "SMTP fallback used",
                format!("Message from {from} was queued through the global SMTP fallback."),
            ));
            Ok(())
        }
        _ => Err(RouteFailure::Permanent(
            "More than one account matches the From header".to_string(),
        )),
    }
}

fn extract_from(content: &[u8]) -> std::result::Result<String, String> {
    let parsed = mailparse::parse_mail(content)
        .map_err(|_| "Message headers could not be parsed".to_string())?;
    let values: Vec<String> = parsed
        .headers
        .iter()
        .filter(|header| header.get_key().eq_ignore_ascii_case("From"))
        .map(|header| header.get_value())
        .collect();
    if values.len() != 1 {
        return Err("Message must contain exactly one From header".to_string());
    }
    parse_smtp_mailbox(&values[0]).map_err(|_| "From header must contain one mailbox".to_string())
}

fn parse_path(argument: &str, prefix: &str) -> Option<String> {
    let upper = argument.to_ascii_uppercase();
    if !upper.starts_with(prefix) {
        return None;
    }
    let rest = &argument[prefix.len()..];
    let start = rest.find('<')?;
    let end = rest[start + 1..].find('>')?;
    Some(rest[start + 1..start + 1 + end].to_string())
}

fn decode_plain(payload: &str) -> Option<(String, String)> {
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let mut parts = text.split('\0');
    let _authorization = parts.next()?;
    let user = parts.next()?.to_string();
    let password = parts.next()?.to_string();
    if user.is_empty() || password.is_empty() || parts.next().is_some() {
        return None;
    }
    Some((user, password))
}

fn decode_base64_text(line: &[u8]) -> Option<String> {
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(String::from_utf8_lossy(line).trim())
        .ok()?;
    String::from_utf8(decoded).ok()
}

struct RateLimiter {
    limit: usize,
    events: Mutex<VecDeque<Instant>>,
}

impl RateLimiter {
    fn new(limit: u32) -> Self {
        Self {
            limit: usize::try_from(limit).unwrap_or(usize::MAX),
            events: Mutex::new(VecDeque::new()),
        }
    }

    fn allow(&self) -> bool {
        let now = Instant::now();
        let mut events = self
            .events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while events
            .front()
            .is_some_and(|event| now.duration_since(*event) >= RATE_WINDOW)
        {
            events.pop_front();
        }
        if events.len() >= self.limit {
            return false;
        }
        events.push_back(now);
        true
    }
}

enum SmtpStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::server::TlsStream<TcpStream>>),
}

impl AsyncRead for SmtpStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            SmtpStream::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            SmtpStream::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for SmtpStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            SmtpStream::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            SmtpStream::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            SmtpStream::Plain(stream) => Pin::new(stream).poll_flush(cx),
            SmtpStream::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            SmtpStream::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            SmtpStream::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

struct SmtpConnection {
    stream: Option<SmtpStream>,
    buffer: Vec<u8>,
    position: usize,
}

impl SmtpConnection {
    fn new(stream: SmtpStream) -> Self {
        Self {
            stream: Some(stream),
            buffer: Vec::new(),
            position: 0,
        }
    }

    async fn read_line(&mut self, max: usize) -> Result<Option<Vec<u8>>> {
        loop {
            if let Some(offset) = self.buffer[self.position..]
                .iter()
                .position(|byte| *byte == b'\n')
            {
                let end = self.position + offset;
                let mut line = self.buffer[self.position..end].to_vec();
                self.position = end + 1;
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if self.position > 64 * 1024 {
                    self.buffer.drain(..self.position);
                    self.position = 0;
                }
                return Ok(Some(line));
            }
            if self.buffer.len().saturating_sub(self.position) > max {
                return Err(Error::Network(
                    "SMTP line exceeds configured limit".to_string(),
                ));
            }
            let mut chunk = [0u8; 8192];
            let stream = self
                .stream
                .as_mut()
                .ok_or_else(|| Error::Network("SMTP stream is closed".to_string()))?;
            let read = stream
                .read(&mut chunk)
                .await
                .map_err(|error| Error::Network(format!("read SMTP command: {error}")))?;
            if read == 0 {
                return Ok(None);
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    async fn write_all(&mut self, bytes: &[u8]) -> Result<()> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| Error::Network("SMTP stream is closed".to_string()))?;
        stream
            .write_all(bytes)
            .await
            .map_err(|error| Error::Network(format!("write SMTP response: {error}")))
    }

    async fn upgrade_tls(&mut self, acceptor: TlsAcceptor) -> Result<()> {
        let stream = self
            .stream
            .take()
            .ok_or_else(|| Error::Network("SMTP stream is closed".to_string()))?;
        let SmtpStream::Plain(stream) = stream else {
            return Err(Error::Network(
                "SMTP stream is already encrypted".to_string(),
            ));
        };
        let stream = acceptor
            .accept(stream)
            .await
            .map_err(|error| Error::Network(format!("SMTP STARTTLS handshake: {error}")))?;
        self.stream = Some(SmtpStream::Tls(Box::new(stream)));
        Ok(())
    }
}
