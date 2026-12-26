//! Minimal in-process IMAP server for upstream client tests.
//!
//! This server implements only the commands exercised by the client tests. It
//! is not a protocol conformance implementation and is never compiled into the
//! production binary.

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use base64::Engine;

use rcgen::generate_simple_self_signed;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

#[derive(Debug, Clone)]
pub struct TestMailbox {
    pub name: String,
    pub attributes: String,
    pub uidvalidity: u32,
    pub uidnext: u32,
    pub highest_modseq: Option<u64>,
}

impl TestMailbox {
    pub fn new(
        name: impl Into<String>,
        attributes: impl Into<String>,
        uidvalidity: u32,
        uidnext: u32,
        highest_modseq: Option<u64>,
    ) -> Self {
        Self {
            name: name.into(),
            attributes: attributes.into(),
            uidvalidity,
            uidnext,
            highest_modseq,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TestServerOptions {
    pub username: String,
    pub password: String,
    pub capabilities: String,
    pub oauth_token: Option<String>,
    pub delimiter: String,
    pub mailboxes: Vec<TestMailbox>,
    pub uids: Vec<u32>,
    pub idle_events: Vec<String>,
    pub close_on_idle: bool,
    pub close_on_fetch: bool,
    pub close_on_fetch_mailboxes: Vec<String>,
    pub close_on_fetch_once: bool,
    pub close_after_login_once: bool,
    pub unsolicited_fetch: bool,
    pub flags: String,
    pub internal_date: String,
    pub fail_examine: Vec<String>,
    pub header: Vec<u8>,
    pub body: Vec<u8>,
    pub vanished: Vec<u32>,
    /// Delay answering FETCH metadata for these mailboxes (milliseconds).
    /// A client-demand preemption test uses it to keep one mailbox in flight
    /// while demand for another mailbox arrives. Other commands stay instant.
    pub fetch_delay_mailboxes: Vec<(String, u64)>,
}

impl Default for TestServerOptions {
    fn default() -> Self {
        let header = b"Subject: test\r\nFrom: Test <user@example.com>\r\n\r\n".to_vec();
        let body = b"Subject: test\r\nFrom: Test <user@example.com>\r\n\r\nbody\r\n".to_vec();
        Self {
            username: "user@example.com".to_string(),
            password: "secret".to_string(),
            capabilities: "IMAP4rev1 IDLE MOVE UIDPLUS CONDSTORE QRESYNC STARTTLS".to_string(),
            oauth_token: None,
            delimiter: "/".to_string(),
            mailboxes: vec![TestMailbox::new(
                "INBOX",
                "\\HasNoChildren",
                1,
                102,
                Some(7),
            )],
            uids: vec![101],
            idle_events: Vec::new(),
            close_on_idle: false,
            close_on_fetch: false,
            close_on_fetch_mailboxes: Vec::new(),
            close_on_fetch_once: false,
            close_after_login_once: false,
            unsolicited_fetch: false,
            flags: "\\Seen".to_string(),
            internal_date: "15-Dec-2026 12:00:00 +0000".to_string(),
            fail_examine: Vec::new(),
            header,
            body,
            vanished: Vec::new(),
            fetch_delay_mailboxes: Vec::new(),
        }
    }
}

pub struct TestServer {
    pub addr: SocketAddr,
    pub certificate: CertificateDer<'static>,
    pub body_fetches: Arc<AtomicUsize>,
    handle: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

pub async fn spawn_tls(options: TestServerOptions) -> TestServer {
    spawn(options, true).await
}

pub async fn spawn_starttls(options: TestServerOptions) -> TestServer {
    spawn(options, false).await
}

async fn spawn(options: TestServerOptions, implicit_tls: bool) -> TestServer {
    let certified = generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let certificate = certified.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        certified.signing_key.serialize_der(),
    ));
    let server_config =
        ServerConfig::builder_with_provider(crate::upstream::tls::crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.clone()], key)
            .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server_config));

    let body_fetches = Arc::new(AtomicUsize::new(0));
    let closed_after_login = Arc::new(AtomicBool::new(false));
    let closed_on_fetch = Arc::new(AtomicBool::new(false));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = {
        let body_fetches = Arc::clone(&body_fetches);
        let closed_after_login = Arc::clone(&closed_after_login);
        let closed_on_fetch = Arc::clone(&closed_on_fetch);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let options = options.clone();
                let body_fetches = Arc::clone(&body_fetches);
                let closed_after_login = Arc::clone(&closed_after_login);
                let closed_on_fetch = Arc::clone(&closed_on_fetch);
                tokio::spawn(async move {
                    if implicit_tls {
                        if let Ok(mut stream) = acceptor.accept(stream).await {
                            let _ = serve_connection(
                                &mut stream,
                                &options,
                                &body_fetches,
                                &closed_after_login,
                                &closed_on_fetch,
                            )
                            .await;
                        }
                    } else {
                        let mut stream = stream;
                        if let Ok(ConnectionAction::StartTls) = serve_connection(
                            &mut stream,
                            &options,
                            &body_fetches,
                            &closed_after_login,
                            &closed_on_fetch,
                        )
                        .await
                        {
                            if let Ok(mut stream) = acceptor.accept(stream).await {
                                let _ = serve_connection(
                                    &mut stream,
                                    &options,
                                    &body_fetches,
                                    &closed_after_login,
                                    &closed_on_fetch,
                                )
                                .await;
                            }
                        }
                    }
                });
            }
        })
    };

    TestServer {
        addr,
        certificate,
        body_fetches,
        handle,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectionAction {
    Continue,
    StartTls,
}

async fn serve_connection<S>(
    stream: &mut S,
    options: &TestServerOptions,
    body_fetches: &Arc<AtomicUsize>,
    closed_after_login: &AtomicBool,
    closed_on_fetch: &AtomicBool,
) -> io::Result<ConnectionAction>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    write_line(
        stream,
        &format!(
            "* OK [CAPABILITY {}] test server ready",
            options.capabilities
        ),
    )
    .await?;

    let mut authenticated = false;
    let mut selected_mailbox_name: Option<String> = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        if read_line(stream, &mut line).await? == 0 {
            return Ok(ConnectionAction::Continue);
        }
        let line = String::from_utf8_lossy(&line).trim_end().to_string();
        let Some((tag, command)) = line.split_once(' ') else {
            continue;
        };
        let command = command.trim();
        let upper = command.to_ascii_uppercase();

        if upper.starts_with("CAPABILITY") {
            write_line(stream, &format!("* CAPABILITY {}", options.capabilities)).await?;
            write_line(stream, &format!("{tag} OK CAPABILITY completed")).await?;
        } else if upper.starts_with("STARTTLS") {
            write_line(stream, &format!("{tag} OK Begin TLS negotiation now")).await?;
            return Ok(ConnectionAction::StartTls);
        } else if upper.starts_with("LOGIN ") {
            if login_matches(command, options) {
                authenticated = true;
                if options.close_after_login_once
                    && !closed_after_login.swap(true, Ordering::SeqCst)
                {
                    return Ok(ConnectionAction::Continue);
                }
                write_line(stream, &format!("{tag} OK LOGIN completed")).await?;
            } else {
                write_line(
                    stream,
                    &format!("{tag} NO [AUTHENTICATIONFAILED] invalid credentials"),
                )
                .await?;
            }
        } else if upper.starts_with("AUTHENTICATE XOAUTH2") {
            write_line(stream, "+").await?;
            let mut response = Vec::new();
            if read_line(stream, &mut response).await? == 0 {
                return Ok(ConnectionAction::Continue);
            }
            let response = String::from_utf8_lossy(&response).trim().to_string();
            let expected = options.oauth_token.as_ref().map(|token| {
                base64::engine::general_purpose::STANDARD.encode(format!(
                    "user={}\x01auth=Bearer {token}\x01\x01",
                    options.username
                ))
            });
            if expected.as_deref() == Some(response.as_str()) {
                authenticated = true;
                write_line(stream, &format!("{tag} OK AUTHENTICATE completed")).await?;
            } else {
                write_line(
                    stream,
                    &format!("{tag} NO [AUTHENTICATIONFAILED] invalid OAuth token"),
                )
                .await?;
            }
        } else if !authenticated {
            write_line(stream, &format!("{tag} NO Not authenticated")).await?;
        } else if upper.starts_with("LIST ") {
            for mailbox in &options.mailboxes {
                write_line(
                    stream,
                    &format!(
                        "* LIST ({}) \"{}\" \"{}\"",
                        mailbox.attributes, options.delimiter, mailbox.name
                    ),
                )
                .await?;
            }
            write_line(stream, &format!("{tag} OK LIST completed")).await?;
        } else if upper.starts_with("EXAMINE ") || upper.starts_with("SELECT ") {
            let mailbox = selected_mailbox(command, options);
            if options
                .fail_examine
                .iter()
                .any(|name| name == &mailbox.name)
            {
                write_line(stream, &format!("{tag} NO [CANNOT] mailbox unavailable")).await?;
                continue;
            }
            selected_mailbox_name = Some(mailbox.name.clone());
            if upper.contains("QRESYNC") && !options.vanished.is_empty() {
                let uids = options
                    .vanished
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                write_line(stream, &format!("* VANISHED (EARLIER) {uids}")).await?;
            }
            write_line(stream, "* 1 EXISTS").await?;
            write_line(stream, "* 0 RECENT").await?;
            write_line(
                stream,
                &format!("* OK [UIDVALIDITY {}] UIDs valid", mailbox.uidvalidity),
            )
            .await?;
            write_line(
                stream,
                &format!("* OK [UIDNEXT {}] predicted next UID", mailbox.uidnext),
            )
            .await?;
            if let Some(modseq) = mailbox.highest_modseq {
                write_line(
                    stream,
                    &format!("* OK [HIGHESTMODSEQ {modseq}] highest modseq"),
                )
                .await?;
            }
            write_line(stream, &format!("{tag} OK [READ-ONLY] EXAMINE completed")).await?;
        } else if upper.starts_with("IDLE") {
            if options.close_on_idle {
                return Ok(ConnectionAction::Continue);
            }
            write_line(stream, "+ idling").await?;
            for event in &options.idle_events {
                write_line(stream, event).await?;
            }
            loop {
                let mut done = Vec::new();
                if read_line(stream, &mut done).await? == 0 {
                    return Ok(ConnectionAction::Continue);
                }
                if String::from_utf8_lossy(&done)
                    .trim()
                    .eq_ignore_ascii_case("DONE")
                {
                    break;
                }
            }
            write_line(stream, &format!("{tag} OK IDLE completed")).await?;
        } else if upper.starts_with("DELETE ") {
            write_line(stream, &format!("{tag} OK DELETE completed")).await?;
        } else if upper.starts_with("RENAME ") {
            write_line(stream, &format!("{tag} OK RENAME completed")).await?;
        } else if upper.starts_with("APPEND ") {
            let literal = command
                .rsplit_once('{')
                .and_then(|(_, rest)| rest.split_once('}'))
                .and_then(|(size, _)| size.parse::<usize>().ok())
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing literal"))?;
            write_line(stream, "+ Ready for literal").await?;
            let mut literal_data = vec![0u8; literal + 2];
            stream.read_exact(&mut literal_data).await?;
            let mailbox = selected_mailbox(command, options);
            write_line(
                stream,
                &format!(
                    "{tag} OK [APPENDUID {} {}] APPEND completed",
                    mailbox.uidvalidity, mailbox.uidnext
                ),
            )
            .await?;
        } else if upper.starts_with("UID SEARCH ") {
            let uids = searched_uids(&upper, options);
            let list = uids
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            write_line(stream, &format!("* SEARCH {list}")).await?;
            write_line(stream, &format!("{tag} OK SEARCH completed")).await?;
        } else if upper.starts_with("UID FETCH ") {
            if (options.close_on_fetch_once && !closed_on_fetch.swap(true, Ordering::SeqCst))
                || options.close_on_fetch
                || selected_mailbox_name.as_ref().is_some_and(|name| {
                    options
                        .close_on_fetch_mailboxes
                        .iter()
                        .any(|closed| closed == name)
                })
            {
                return Ok(ConnectionAction::Continue);
            }
            if options.unsolicited_fetch {
                write_line(stream, "* 1 FETCH (FLAGS (\\Seen))").await?;
            }
            if let Some((_, delay_ms)) = options.fetch_delay_mailboxes.iter().find(|(name, _)| {
                selected_mailbox_name
                    .as_ref()
                    .is_some_and(|selected| selected == name)
            }) {
                tokio::time::sleep(std::time::Duration::from_millis(*delay_ms)).await;
            }
            write_fetch(stream, tag, command, options, body_fetches).await?;
        } else if upper.starts_with("LOGOUT") {
            write_line(stream, "* BYE logging out").await?;
            write_line(stream, &format!("{tag} OK LOGOUT completed")).await?;
            return Ok(ConnectionAction::Continue);
        } else if upper.starts_with("NOOP") {
            write_line(stream, &format!("{tag} OK NOOP completed")).await?;
        } else {
            write_line(stream, &format!("{tag} BAD unsupported test command")).await?;
        }
    }
}

fn selected_mailbox<'a>(command: &str, options: &'a TestServerOptions) -> &'a TestMailbox {
    let name = command
        .split_once(' ')
        .map(|(_, rest)| rest)
        .unwrap_or("")
        .trim()
        .trim_matches('"');
    options
        .mailboxes
        .iter()
        .find(|mailbox| mailbox.name == name)
        .or_else(|| options.mailboxes.first())
        .expect("test server requires at least one mailbox")
}

fn login_matches(command: &str, options: &TestServerOptions) -> bool {
    let mut parts = command.split_whitespace();
    let _login = parts.next();
    let username = parts.next().unwrap_or("").trim_matches('"');
    let password = parts.next().unwrap_or("").trim_matches('"');
    username == options.username && password == options.password
}

async fn write_fetch<S>(
    stream: &mut S,
    tag: &str,
    command: &str,
    options: &TestServerOptions,
    body_fetches: &Arc<AtomicUsize>,
) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let query = command.to_ascii_uppercase();
    let section = requested_section(&query);
    let body_len = options.body.len();
    let payload = section.as_deref().map(|section| match section {
        "HEADER" => options.header.as_slice(),
        _ => options.body.as_slice(),
    });

    for uid in requested_uids(&query, options) {
        let mut attributes = format!(
            "UID {uid} FLAGS ({}) INTERNALDATE \"{}\" RFC822.SIZE {} ENVELOPE (\"{}\" \"test message\" ((\"Test\" NIL \"user\" \"example.com\")) ((\"Test\" NIL \"user\" \"example.com\")) ((\"Test\" NIL \"user\" \"example.com\")) ((\"Test\" NIL \"user\" \"example.com\")) NIL NIL NIL \"<msg@example.com>\") BODYSTRUCTURE (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" {body_len} 1 NIL NIL NIL NIL)",
            options.flags, options.internal_date, body_len, options.internal_date
        );
        if let Some(payload) = payload {
            let section = section.as_deref().unwrap_or("");
            if section.is_empty()
                || section == "TEXT"
                || section
                    .chars()
                    .all(|character| character.is_ascii_digit() || character == '.')
            {
                body_fetches.fetch_add(1, Ordering::Relaxed);
            }
            attributes.push_str(&format!(" BODY[{section}] {{{}}}\r\n", payload.len()));
            stream.write_all(b"* 1 FETCH (").await?;
            stream.write_all(attributes.as_bytes()).await?;
            stream.write_all(payload).await?;
            stream.write_all(b")\r\n").await?;
        } else {
            stream.write_all(b"* 1 FETCH (").await?;
            stream.write_all(attributes.as_bytes()).await?;
            stream.write_all(b")\r\n").await?;
        }
    }
    write_line(stream, &format!("{tag} OK FETCH completed")).await?;
    Ok(())
}

fn requested_uids(query: &str, options: &TestServerOptions) -> Vec<u32> {
    let Some(rest) = query.strip_prefix("UID FETCH ") else {
        return Vec::new();
    };
    let set = rest.split_whitespace().next().unwrap_or("");
    parse_uid_set(set, &options.uids)
}

fn searched_uids(query: &str, options: &TestServerOptions) -> Vec<u32> {
    let Some(rest) = query.strip_prefix("UID SEARCH ") else {
        return options.uids.clone();
    };
    let rest = rest.trim();
    if rest.eq_ignore_ascii_case("ALL") {
        return options.uids.clone();
    }
    if let Some(set) = rest.strip_prefix("UID ") {
        return parse_uid_set(set, &options.uids);
    }
    if rest.to_ascii_uppercase().starts_with("HEADER MESSAGE-ID") {
        return options
            .mailboxes
            .first()
            .map(|mailbox| vec![mailbox.uidnext])
            .unwrap_or_default();
    }
    options.uids.clone()
}

fn parse_uid_set(set: &str, available: &[u32]) -> Vec<u32> {
    let mut uids = Vec::new();
    for part in set.split(',') {
        if part == "*" || part == "1:*" {
            uids.extend_from_slice(available);
        } else if let Some((start, end)) = part.split_once(':') {
            let start = start.parse::<u32>().unwrap_or(1);
            let end = if end == "*" {
                u32::MAX
            } else {
                end.parse::<u32>().unwrap_or(0)
            };
            uids.extend(
                available
                    .iter()
                    .copied()
                    .filter(|uid| *uid >= start && *uid <= end),
            );
        } else if let Ok(uid) = part.parse::<u32>() {
            if available.contains(&uid) {
                uids.push(uid);
            }
        }
    }
    uids.sort_unstable();
    uids.dedup();
    uids
}

fn requested_section(query: &str) -> Option<String> {
    let start = query.find("BODY.PEEK[").or_else(|| query.find("BODY["))?;
    let after = &query[start..];
    let open = after.find('[')? + 1;
    let close = after[open..].find(']')?;
    Some(after[open..open + close].to_string())
}

async fn write_line<S>(stream: &mut S, line: &str) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    stream.write_all(line.as_bytes()).await?;
    stream.write_all(b"\r\n").await?;
    stream.flush().await
}

async fn read_line<S>(stream: &mut S, buffer: &mut Vec<u8>) -> io::Result<usize>
where
    S: AsyncRead + Unpin,
{
    let mut byte = [0u8; 1];
    loop {
        let count = stream.read(&mut byte).await?;
        if count == 0 {
            return Ok(0);
        }
        buffer.push(byte[0]);
        if byte[0] == b'\n' {
            return Ok(buffer.len());
        }
    }
}
