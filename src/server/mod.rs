//! Client-facing IMAP server backed by the local mailbox database.

mod auth;
mod backend;
pub(crate) mod command;
mod response;
mod session;

use std::fs::File;
use std::io::BufReader;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};
use tokio::task::{JoinHandle, JoinSet};

use crate::error::{Error, Result};

use crate::auth_attention::AuthAttention;
pub use auth::{EnvPasswordAuthenticator, LocalAuthenticator, StaticAuthenticator};
pub use backend::{LocalBackend, MailboxSnapshot, ScopedMailbox};

/// Local listener configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub local_addr: SocketAddr,
    pub allow_external_listener: bool,
    /// Largest section that may be buffered for one FETCH item.
    pub max_fetch_bytes: u64,
    /// Maximum concurrent FETCH commands across client sessions.
    pub max_concurrent_fetches: usize,
    /// PEM certificate chain for the local listener.
    pub tls_cert: Option<PathBuf>,
    /// PEM private key for the local listener.
    pub tls_key: Option<PathBuf>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            local_addr: "127.0.0.1:1143"
                .parse()
                .expect("default local address is valid"),
            allow_external_listener: false,
            max_fetch_bytes: crate::config::DEFAULT_MAX_FETCH_BYTES,
            max_concurrent_fetches: crate::config::DEFAULT_MAX_CONCURRENT_FETCHES,
            tls_cert: None,
            tls_key: None,
        }
    }
}

impl ServerConfig {
    pub fn validate(&self) -> Result<()> {
        if !self.allow_external_listener && !self.local_addr.ip().is_loopback() {
            return Err(Error::Config(format!(
                "local listener {} is not a loopback address; set allow_external_listener to permit external exposure",
                self.local_addr
            )));
        }
        if self.max_fetch_bytes == 0 {
            return Err(Error::Config(
                "max_fetch_bytes must be greater than zero".to_string(),
            ));
        }
        if self.max_concurrent_fetches == 0 {
            return Err(Error::Config(
                "max_concurrent_fetches must be greater than zero".to_string(),
            ));
        }
        if self.tls_cert.is_some() != self.tls_key.is_some() {
            return Err(Error::Config(
                "tls_cert and tls_key must be configured together".to_string(),
            ));
        }
        Ok(())
    }
}

/// A running local IMAP listener.
pub struct ServerHandle {
    pub local_addr: SocketAddr,
    task: Option<JoinHandle<()>>,
    shutdown: watch::Sender<bool>,
}

impl ServerHandle {
    pub fn abort(&self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }

    /// Stop accepting clients and wait for the listener task to exit.
    pub async fn shutdown(mut self) -> Result<()> {
        let _ = self.shutdown.send(true);
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        task.await
            .map_err(|error| Error::Network(format!("IMAP server task failed: {error}")))
    }

    /// Wait for the listener to fail or for Ctrl-C, then shut down.
    pub async fn wait_for_shutdown(mut self) -> Result<()> {
        let Some(mut task) = self.task.take() else {
            return Ok(());
        };
        tokio::select! {
            result = &mut task => result
                .map_err(|error| Error::Network(format!("IMAP server task failed: {error}"))),
            _ = tokio::signal::ctrl_c() => {
                log::info!("shutdown signal received");
                let _ = self.shutdown.send(true);
                task.await
                    .map_err(|error| Error::Network(format!("IMAP server task failed: {error}")))
            }
        }
    }

    pub async fn wait(mut self) -> Result<()> {
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        task.await
            .map_err(|error| Error::Network(format!("IMAP server task failed: {error}")))
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// Bind the local IMAP listener and start accepting clients.
pub async fn bind(
    config: ServerConfig,
    backend: Arc<LocalBackend>,
    auth: Arc<dyn LocalAuthenticator>,
) -> Result<ServerHandle> {
    bind_with_attention(config, backend, auth, None).await
}

/// Bind the local IMAP listener and report missing credentials to the user when
/// a client starts using an account.
pub async fn bind_with_attention(
    config: ServerConfig,
    backend: Arc<LocalBackend>,
    auth: Arc<dyn LocalAuthenticator>,
    attention: Option<Arc<AuthAttention>>,
) -> Result<ServerHandle> {
    bind_with_sync_demand(config, backend, auth, attention, None).await
}

/// Bind the local IMAP listener, additionally forwarding client mailbox
/// demand (`SELECT`/`EXAMINE`/`STATUS`) to `sync_demand` so synchronization
/// can prioritize the mailbox the client just asked for.
pub async fn bind_with_sync_demand(
    config: ServerConfig,
    backend: Arc<LocalBackend>,
    auth: Arc<dyn LocalAuthenticator>,
    attention: Option<Arc<AuthAttention>>,
    sync_demand: Option<Arc<crate::upstream::scheduler::SyncScheduler>>,
) -> Result<ServerHandle> {
    config.validate()?;
    let listener = TcpListener::bind(config.local_addr)
        .await
        .map_err(|error| Error::Network(format!("bind {}: {error}", config.local_addr)))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| Error::Network(format!("listener address: {error}")))?;
    let tls = match (&config.tls_cert, &config.tls_key) {
        (Some(cert), Some(key)) => Some(tokio_rustls::TlsAcceptor::from(Arc::new(
            load_server_tls(cert, key)?,
        ))),
        _ => None,
    };
    let (shutdown, mut receiver) = watch::channel(false);
    let fetch_limiter = Arc::new(Semaphore::new(config.max_concurrent_fetches));
    let max_fetch_bytes = config.max_fetch_bytes;
    let task = tokio::spawn(async move {
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                changed = receiver.changed() => {
                    if changed.is_err() || *receiver.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        let backend = Arc::clone(&backend);
                        let auth = Arc::clone(&auth);
                        let attention = attention.clone();
                        let sync_demand = sync_demand.clone();
                        let fetch_limiter = Arc::clone(&fetch_limiter);
                        let tls = tls.clone();
                        clients.spawn(async move {
                            let stream = match tls {
                                Some(acceptor) => match acceptor.accept(stream).await {
                                    Ok(stream) => {
                                        session::ClientStream::Tls(Box::new(stream))
                                    }
                                    Err(error) => {
                                        log::warn!(
                                            "local IMAP TLS handshake failed for {peer}: {error}"
                                        );
                                        return;
                                    }
                                },
                                None => session::ClientStream::Plain(stream),
                            };
                            if let Err(error) = session::handle_connection(
                                stream,
                                backend,
                                auth,
                                fetch_limiter,
                                max_fetch_bytes,
                                attention,
                                sync_demand,
                            )
                            .await
                            {
                                log::debug!("local IMAP client {peer} disconnected: {error}");
                            }
                        });
                    }
                    Err(error) => {
                        log::warn!("local IMAP accept failed: {error}");
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                },
            }
        }
        clients.abort_all();
        while clients.join_next().await.is_some() {}
        log::info!("local IMAP listener stopped");
    });
    Ok(ServerHandle {
        local_addr,
        task: Some(task),
        shutdown,
    })
}

pub(crate) fn load_server_tls(
    cert: &std::path::Path,
    key: &std::path::Path,
) -> Result<rustls::ServerConfig> {
    let cert_file = File::open(cert)
        .map_err(|error| Error::Tls(format!("open TLS certificate {}: {error}", cert.display())))?;
    let certificates = rustls_pemfile::certs(&mut BufReader::new(cert_file))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| Error::Tls(format!("read TLS certificate {}: {error}", cert.display())))?;
    if certificates.is_empty() {
        return Err(Error::Tls(format!(
            "TLS certificate {} contains no certificates",
            cert.display()
        )));
    }
    let key_file = File::open(key)
        .map_err(|error| Error::Tls(format!("open TLS private key {}: {error}", key.display())))?;
    let private_key = rustls_pemfile::private_key(&mut BufReader::new(key_file))
        .map_err(|error| Error::Tls(format!("read TLS private key {}: {error}", key.display())))?
        .ok_or_else(|| {
            Error::Tls(format!(
                "TLS private key {} contains no private key",
                key.display()
            ))
        })?;
    rustls::ServerConfig::builder_with_provider(crate::upstream::tls::crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(|error| Error::Tls(format!("configure TLS protocol versions: {error}")))?
        .with_no_client_auth()
        .with_single_cert(certificates, private_key)
        .map_err(|error| Error::Tls(format!("configure local TLS certificate: {error}")))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use tokio::io::{
        AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, BufWriter,
        ReadHalf, WriteHalf,
    };
    use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::net::TcpStream;

    use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
    use crate::database::{Database, DatabaseConfig};
    use crate::mailbox::{
        AccountId, Envelope, Flags, MailboxAttributes, MessageId, MimePart, MimeStructure,
    };
    use crate::storage::{publish_message, FilesystemMessageStore, MessageStore};
    use crate::upstream::{RemoteMailbox, RemoteMessageMetadata};

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestEnv {
        dir: PathBuf,
        database: Arc<Database>,
        store: Arc<dyn MessageStore>,
        account_id: AccountId,
    }

    impl Drop for TestEnv {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    async fn setup() -> TestEnv {
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "imapcacheproxy-server-test-{}-{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&dir).unwrap();
        let database = Arc::new(
            Database::connect(&DatabaseConfig::sqlite(dir.join("metadata.db")).unwrap())
                .await
                .unwrap(),
        );
        database.run_migrations().await.unwrap();
        let account = AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.com".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "alice@example.com".to_string(),
            },
            auth_reference: "work-credentials".to_string(),
            ..AccountConfig::default()
        };
        let stored = database.sync_accounts(&[account]).await.unwrap();
        let account_id = AccountId::new(stored[0].id as u64);
        let mailbox = database
            .upsert_mailbox(
                account_id,
                &RemoteMailbox {
                    remote_name: "INBOX".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: MailboxAttributes::default(),
                    uidvalidity: Some(7),
                    uidnext: Some(103),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap();

        database
            .upsert_mailbox(
                account_id,
                &RemoteMailbox {
                    remote_name: "Archive".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: MailboxAttributes::default(),
                    uidvalidity: Some(8),
                    uidnext: Some(1),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap();
        let store: Arc<dyn MessageStore> =
            Arc::new(FilesystemMessageStore::open(dir.join("messages")).unwrap());
        let first_content = b"Subject: hello\r\nFrom: Alice <alice@example.com>\r\nTo: Bob <bob@example.com>\r\n\r\nfirst body\r\n";
        let second_content =
            b"Subject: second\r\nFrom: Carol <carol@example.com>\r\n\r\nsecond body\r\n";
        let first = database
            .upsert_message_metadata(
                &mailbox,
                &RemoteMessageMetadata {
                    uid: 101,
                    flags: Flags {
                        seen: true,
                        ..Flags::default()
                    },
                    internal_date: Some(1_797_292_800),
                    size: first_content.len() as u64,
                    envelope: Some(Envelope {
                        date: Some("Tue, 15 Dec 2026 00:00:00 +0000".to_string()),
                        subject: Some("hello".to_string()),
                        from: vec!["Alice <alice@example.com>".to_string()],
                        to: vec!["Bob <bob@example.com>".to_string()],
                        ..Envelope::default()
                    }),
                    headers: Some(
                        "Subject: hello\r\nFrom: Alice <alice@example.com>\r\nTo: Bob <bob@example.com>\r\n\r\n"
                            .to_string(),
                    ),
                    mime: Some(
                        MimeStructure::new(MimePart {
                            section: String::new(),
                            media_type: "text".to_string(),
                            media_subtype: "plain".to_string(),
                            encoding: Some("7bit".to_string()),
                            size: Some(first_content.len() as u64),
                            children: Vec::new(),
                        })
                        .unwrap(),
                    ),
                },
            )
            .await
            .unwrap();
        publish_message(
            store.as_ref(),
            database.as_ref(),
            MessageId::new(first.id.get()),
            first_content,
        )
        .await
        .unwrap();

        let second = database
            .upsert_message_metadata(
                &mailbox,
                &RemoteMessageMetadata {
                    uid: 102,
                    flags: Flags::default(),
                    internal_date: Some(1_797_398_400),
                    size: second_content.len() as u64,
                    envelope: Some(Envelope {
                        subject: Some("second".to_string()),
                        from: vec!["Carol <carol@example.com>".to_string()],
                        ..Envelope::default()
                    }),
                    headers: Some(
                        "Subject: second\r\nFrom: Carol <carol@example.com>\r\n\r\n".to_string(),
                    ),
                    mime: None,
                },
            )
            .await
            .unwrap();
        publish_message(
            store.as_ref(),
            database.as_ref(),
            MessageId::new(second.id.get()),
            second_content,
        )
        .await
        .unwrap();

        TestEnv {
            dir,
            database,
            store,
            account_id,
        }
    }

    struct TestClient<R = OwnedReadHalf, W = OwnedWriteHalf> {
        reader: BufReader<R>,
        writer: BufWriter<W>,
    }

    impl TestClient<OwnedReadHalf, OwnedWriteHalf> {
        async fn connect(addr: SocketAddr) -> Self {
            let stream = TcpStream::connect(addr).await.unwrap();
            let (read_half, write_half) = stream.into_split();
            Self {
                reader: BufReader::new(read_half),
                writer: BufWriter::new(write_half),
            }
        }
    }

    impl<R, W> TestClient<R, W>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        async fn line(&mut self) -> String {
            let mut line = String::new();
            self.reader.read_line(&mut line).await.unwrap();
            line
        }

        async fn command(&mut self, tag: &str, command: &str) -> String {
            self.writer.write_all(command.as_bytes()).await.unwrap();
            self.writer.write_all(b"\r\n").await.unwrap();
            self.writer.flush().await.unwrap();
            self.read_until(tag).await
        }

        async fn read_until(&mut self, tag: &str) -> String {
            let mut output = String::new();
            loop {
                let line = self.line().await;
                output.push_str(&line);
                if let Some(length) = literal_length(&line) {
                    let mut bytes = vec![0u8; length];
                    self.reader.read_exact(&mut bytes).await.unwrap();
                    output.push_str(&String::from_utf8_lossy(&bytes));
                }
                if line.starts_with(&format!("{tag} ")) {
                    break;
                }
            }
            output
        }
    }

    impl
        TestClient<
            ReadHalf<tokio_rustls::client::TlsStream<TcpStream>>,
            WriteHalf<tokio_rustls::client::TlsStream<TcpStream>>,
        >
    {
        async fn connect_tls(
            addr: SocketAddr,
            certificate: rustls::pki_types::CertificateDer<'static>,
        ) -> Self {
            let mut roots = rustls::RootCertStore::empty();
            roots.add(certificate).unwrap();
            let config = rustls::ClientConfig::builder_with_provider(
                crate::upstream::tls::crypto_provider(),
            )
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
            let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
            let stream = TcpStream::connect(addr).await.unwrap();
            let stream = connector
                .connect(
                    rustls::pki_types::ServerName::try_from("localhost").unwrap(),
                    stream,
                )
                .await
                .unwrap();
            let (read_half, write_half) = tokio::io::split(stream);
            Self {
                reader: BufReader::new(read_half),
                writer: BufWriter::new(write_half),
            }
        }
    }

    fn literal_length(line: &str) -> Option<usize> {
        let end = line.trim_end_matches(['\r', '\n']);
        let start = end.rfind('{')?;
        if !end.ends_with('}') {
            return None;
        }
        end[start + 1..end.len() - 1].parse().ok()
    }

    async fn start(env: &TestEnv) -> ServerHandle {
        start_with_config(
            env,
            ServerConfig {
                local_addr: "127.0.0.1:0".parse().unwrap(),
                ..ServerConfig::default()
            },
        )
        .await
    }

    async fn start_with_config(env: &TestEnv, config: ServerConfig) -> ServerHandle {
        start_with_config_result(env, config).await.unwrap()
    }

    async fn start_with_config_result(env: &TestEnv, config: ServerConfig) -> Result<ServerHandle> {
        let mut auth = StaticAuthenticator::new();
        auth.add_user("alice", "secret", vec![env.account_id])
            .unwrap();
        let backend = Arc::new(LocalBackend::new(
            Arc::clone(&env.database),
            Arc::clone(&env.store),
        ));
        bind(config, backend, Arc::new(auth)).await
    }

    #[tokio::test]
    async fn select_and_status_register_sync_demand() {
        // G138: a client's SELECT/STATUS must hand its mailbox to the sync
        // scheduler as demand (newest first), without needing a pass.
        let env = setup().await;
        let account = env.account_id;
        let mailboxes = env.database.list_mailboxes(account).await.unwrap();
        let archive = mailboxes
            .iter()
            .find(|mailbox| mailbox.remote_name == "Archive")
            .unwrap();
        let (inbox_id, archive_id) = (
            mailboxes
                .iter()
                .find(|mailbox| mailbox.remote_name == "INBOX")
                .unwrap()
                .id,
            archive.id,
        );
        let scheduler = Arc::new(crate::upstream::SyncScheduler::new(
            crate::upstream::SchedulerConfig::default(),
        ));
        scheduler.register_account(account, 0);
        let mut auth = StaticAuthenticator::new();
        auth.add_user("alice", "secret", vec![account]).unwrap();
        let backend = Arc::new(LocalBackend::new(
            Arc::clone(&env.database),
            Arc::clone(&env.store),
        ));
        let server = bind_with_sync_demand(
            ServerConfig {
                local_addr: "127.0.0.1:0".parse().unwrap(),
                ..ServerConfig::default()
            },
            backend,
            Arc::new(auth),
            None,
            Some(Arc::clone(&scheduler)),
        )
        .await
        .unwrap();
        let mut client = TestClient::connect(server.local_addr).await;
        assert!(client.line().await.starts_with("* OK"));
        let login = client.command("A1", "A1 LOGIN \"alice\" \"secret\"").await;
        assert!(login.contains("A1 OK"));

        let status = client
            .command("A2", "A2 STATUS \"work/Archive\" (MESSAGES)")
            .await;
        assert!(status.contains("A2 OK"), "{status}");
        assert!(scheduler.has_demand(account), "STATUS must register demand");
        assert_eq!(
            scheduler.demanded_mailboxes(account, &[inbox_id, archive_id]),
            vec![archive_id],
            "only the requested mailbox is demanded"
        );
        // A newer SELECT of another mailbox jumps ahead (newest first).
        let select = client.command("A3", "A3 SELECT \"work/INBOX\"").await;
        assert!(select.contains("A3 OK"), "{select}");
        assert_eq!(
            scheduler.demanded_mailboxes(account, &[inbox_id, archive_id]),
            vec![inbox_id, archive_id]
        );
        assert_eq!(
            scheduler.claim_demand(account).map(|(id, _)| id),
            Some(inbox_id)
        );
        assert_eq!(
            scheduler.claim_demand(account).map(|(id, _)| id),
            Some(archive_id)
        );
        assert_eq!(scheduler.claim_demand(account), None);

        let _ = client.command("A4", "A4 LOGOUT").await;
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn select_reports_an_unsynchronized_mailbox_instead_of_an_empty_one() {
        let env = setup().await;
        let account = env.account_id;
        let scheduler = Arc::new(crate::upstream::SyncScheduler::new(
            crate::upstream::SchedulerConfig::default(),
        ));
        scheduler.register_account(account, 0);
        let mut auth = StaticAuthenticator::new();
        auth.add_user("alice", "secret", vec![account]).unwrap();
        let backend = Arc::new(LocalBackend::new(
            Arc::clone(&env.database),
            Arc::clone(&env.store),
        ));
        let server = bind_with_sync_demand(
            ServerConfig {
                local_addr: "127.0.0.1:0".parse().unwrap(),
                ..ServerConfig::default()
            },
            backend,
            Arc::new(auth),
            None,
            Some(Arc::clone(&scheduler)),
        )
        .await
        .unwrap();
        let mut client = TestClient::connect(server.local_addr).await;
        assert!(client.line().await.starts_with("* OK"));
        assert!(client
            .command("A1", "A1 LOGIN \"alice\" \"secret\"")
            .await
            .contains("A1 OK"));
        let select = client.command("A2", "A2 SELECT \"work/Archive\"").await;
        assert!(select.contains("A2 NO"), "{select}");
        assert!(select.contains("not available yet"), "{select}");
        assert!(scheduler.has_demand(account));
        let _ = client.command("A3", "A3 LOGOUT").await;
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn client_can_list_select_search_and_fetch_cached_messages() {
        let env = setup().await;
        let server = start(&env).await;
        let mut client = TestClient::connect(server.local_addr).await;
        assert!(client.line().await.starts_with("* OK"));

        let capability = client.command("A1", "A1 CAPABILITY").await;
        assert!(capability.contains("IMAP4rev1"));
        assert!(capability.contains("A1 OK"));

        let login = client.command("A2", "A2 LOGIN \"alice\" \"secret\"").await;
        assert!(login.contains("A2 OK"));

        let list = client.command("A3", "A3 LIST \"\" \"*\"").await;
        assert!(list.contains("\"work/INBOX\""));

        let select = client.command("A4", "A4 SELECT \"work/INBOX\"").await;
        assert!(select.contains("* 2 EXISTS"));
        assert!(select.contains("[UIDVALIDITY 7]"));
        assert!(select.contains("[UIDNEXT 103]"));
        assert!(select.contains("[READ-WRITE]"));

        let status = client
            .command(
                "A5",
                "A5 STATUS \"work/INBOX\" (MESSAGES RECENT UNSEEN UIDNEXT UIDVALIDITY)",
            )
            .await;
        assert!(status.contains("MESSAGES 2"));
        assert!(status.contains("UNSEEN 1"));
        assert!(status.contains("UIDVALIDITY 7"));

        let search = client.command("A6", "A6 SEARCH UNSEEN").await;
        assert!(search.contains("* SEARCH 2"));

        let uid_search = client.command("A7", "A7 UID SEARCH ALL").await;
        assert!(uid_search.contains("* SEARCH 101 102"));

        let fetch = client
            .command(
                "A8",
                "A8 FETCH 1 (UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE BODYSTRUCTURE)",
            )
            .await;
        assert!(fetch.contains("UID 101"));
        assert!(fetch.contains("FLAGS (\\Seen)"));
        assert!(fetch.contains("INTERNALDATE \"15-Dec-2026 00:00:00 +0000\""));
        assert!(fetch.contains("RFC822.SIZE 90"));
        assert!(fetch.contains("ENVELOPE ("));
        assert!(fetch.contains("BODYSTRUCTURE ("));

        let headers = client
            .command("A9", "A9 UID FETCH 102 (BODY.PEEK[HEADER])")
            .await;
        assert!(headers.contains("BODY[HEADER] {"));
        assert!(headers.contains("Subject: second"));

        let full = client
            .command("A10", "A10 UID FETCH 101 (BODY[]<0.10>)")
            .await;
        assert!(full.contains("BODY[]<0> {10}"));
        assert!(full.contains("Subject: h"));

        let body = client
            .command("A11", "A11 SEARCH BODY \"first body\"")
            .await;
        assert!(body.contains("* SEARCH 1"));
        assert!(!body.contains("[INCOMPLETE]"));

        let header = client
            .command("A12", "A12 SEARCH HEADER Subject \"second\"")
            .await;
        assert!(header.contains("* SEARCH 2"));

        let logout = client.command("A13", "A13 LOGOUT").await;
        assert!(logout.contains("A13 OK"));
    }

    #[tokio::test]
    async fn client_can_modify_flags_copy_move_and_expunge() {
        let env = setup().await;
        let server = start(&env).await;
        let mut client = TestClient::connect(server.local_addr).await;
        client.line().await;
        assert!(client
            .command("M1", "M1 LOGIN \"alice\" \"secret\"")
            .await
            .contains("M1 OK"));
        assert!(client
            .command("M2", "M2 SELECT \"work/INBOX\"")
            .await
            .contains("M2 OK"));

        let store = client.command("M3", "M3 STORE 1 +FLAGS (\\Flagged)").await;
        assert!(store.contains("* 1 FETCH"));
        assert!(store.contains("\\Flagged"));
        let fetched = client.command("M4", "M4 UID FETCH 101 (FLAGS)").await;
        assert!(fetched.contains("\\Flagged"));

        assert!(client
            .command("M5", "M5 COPY 1 \"work/Archive\"")
            .await
            .contains("M5 OK"));
        let archive = client.command("M6", "M6 SELECT \"work/Archive\"").await;
        assert!(archive.contains("* 1 EXISTS"));
        assert!(client
            .command("M7", "M7 SEARCH ALL")
            .await
            .contains("* SEARCH 1"));

        assert!(client
            .command("M8", "M8 SELECT \"work/INBOX\"")
            .await
            .contains("* 2 EXISTS"));
        assert!(client
            .command("M9", "M9 STORE 1 +FLAGS.SILENT (\\Deleted)")
            .await
            .contains("M9 OK"));
        let expunge = client.command("M10", "M10 EXPUNGE").await;
        assert!(expunge.contains("* 1 EXPUNGE"));
        assert!(client
            .command("M11", "M11 SEARCH ALL")
            .await
            .contains("* SEARCH 1"));

        let moved = client.command("M12", "M12 MOVE 1 \"work/Archive\"").await;
        assert!(moved.contains("* 1 EXPUNGE"));
        assert!(moved.contains("M12 OK"));
        assert!(client
            .command("M13", "M13 SEARCH ALL")
            .await
            .contains("* SEARCH"));
        assert!(client
            .command("M14", "M14 SELECT \"work/Archive\"")
            .await
            .contains("* 2 EXISTS"));

        let mut queued = env
            .database
            .pending_mailbox_operations(env.account_id)
            .await
            .unwrap()
            .into_iter()
            .map(|operation| operation.operation_type)
            .collect::<Vec<_>>();
        queued.sort();
        assert_eq!(queued, vec!["copy", "expunge", "move"]);
    }

    #[tokio::test]
    async fn shutdown_stops_listener_and_releases_address() {
        let env = setup().await;
        let server = start(&env).await;
        let addr = server.local_addr;
        server.shutdown().await.unwrap();
        assert!(TcpStream::connect(addr).await.is_err());
    }

    #[tokio::test]
    async fn authentication_failure_and_read_only_select_are_reported() {
        let env = setup().await;
        let server = start(&env).await;
        let mut client = TestClient::connect(server.local_addr).await;
        client.line().await;

        let failure = client.command("B1", "B1 LOGIN \"alice\" \"wrong\"").await;
        assert!(failure.contains("B1 NO [AUTHENTICATIONFAILED]"));

        let login = client.command("B2", "B2 LOGIN \"alice\" \"secret\"").await;
        assert!(login.contains("B2 OK"));

        let examine = client.command("B3", "B3 EXAMINE \"work/INBOX\"").await;
        assert!(examine.contains("[READ-ONLY]"));

        let missing = client.command("B4", "B4 SELECT \"work/MISSING\"").await;
        assert!(missing.contains("B4 NO [NONEXISTENT]"));
    }

    #[tokio::test]
    async fn multiple_clients_have_independent_sessions() {
        let env = setup().await;
        let server = start(&env).await;
        let mut first = TestClient::connect(server.local_addr).await;
        first.line().await;
        first.command("D1", "D1 LOGIN \"alice\" \"secret\"").await;
        first.command("D2", "D2 SELECT \"work/INBOX\"").await;

        let mut second = TestClient::connect(server.local_addr).await;
        second.line().await;
        second.command("E1", "E1 LOGIN \"alice\" \"secret\"").await;
        let list = second.command("E2", "E2 LIST \"\" \"*\"").await;
        assert!(list.contains("\"work/INBOX\""));

        first.writer.write_all(b"D3 LOGOUT\r\n").await.unwrap();
        first.writer.flush().await.unwrap();
        let logout = first.read_until("D3").await;
        assert!(logout.contains("D3 OK"));

        let status = second
            .command("E3", "E3 STATUS \"work/INBOX\" (MESSAGES)")
            .await;
        assert!(status.contains("MESSAGES 2"));
    }

    #[tokio::test]
    async fn offline_cache_miss_is_distinct_from_missing_message() {
        let env = setup().await;
        let mailbox = env
            .database
            .list_mailboxes(env.account_id)
            .await
            .unwrap()
            .into_iter()
            .find(|mailbox| mailbox.remote_name == "INBOX")
            .unwrap();
        let missing = env
            .database
            .upsert_message_metadata(
                &mailbox,
                &RemoteMessageMetadata {
                    uid: 104,
                    flags: Flags::default(),
                    internal_date: Some(1_797_398_400),
                    size: 123,
                    envelope: Some(Envelope {
                        subject: Some("metadata only".to_string()),
                        ..Envelope::default()
                    }),
                    headers: Some("Subject: metadata only\r\n\r\n".to_string()),
                    mime: None,
                },
            )
            .await
            .unwrap();
        assert!(missing.storage_reference.is_none());

        let server = start(&env).await;
        let mut client = TestClient::connect(server.local_addr).await;
        client.line().await;
        client.command("F1", "F1 LOGIN \"alice\" \"secret\"").await;
        let select = client.command("F2", "F2 SELECT \"work/INBOX\"").await;
        assert!(select.contains("* 3 EXISTS"));

        let metadata = client.command("F3", "F3 UID FETCH 104 (UID FLAGS)").await;
        assert!(metadata.contains("UID 104"));

        let content = client
            .command("F4", "F4 UID FETCH 104 (BODY[] RFC822)")
            .await;
        assert!(content.contains("BODY[] NIL"));
        assert!(content.contains("RFC822 NIL"));

        let missing_uid = client.command("F5", "F5 UID FETCH 999 (UID)").await;
        assert!(missing_uid.contains("F5 OK"));
        assert!(!missing_uid.contains("UID 999"));
    }

    #[tokio::test]
    async fn offline_large_and_mime_sections_are_served() {
        let env = setup().await;
        let mailbox = env
            .database
            .list_mailboxes(env.account_id)
            .await
            .unwrap()
            .into_iter()
            .find(|mailbox| mailbox.remote_name == "INBOX")
            .unwrap();
        let large_body = "x".repeat(100_000);
        let large_content = format!("Subject: large\r\n\r\n{large_body}");
        let large = env
            .database
            .upsert_message_metadata(
                &mailbox,
                &RemoteMessageMetadata {
                    uid: 105,
                    flags: Flags::default(),
                    internal_date: Some(1_797_398_400),
                    size: large_content.len() as u64,
                    envelope: Some(Envelope {
                        subject: Some("large".to_string()),
                        ..Envelope::default()
                    }),
                    headers: Some("Subject: large\r\n\r\n".to_string()),
                    mime: None,
                },
            )
            .await
            .unwrap();
        publish_message(
            env.store.as_ref(),
            env.database.as_ref(),
            MessageId::new(large.id.get()),
            large_content.as_bytes(),
        )
        .await
        .unwrap();

        let mime_content = "Subject: multipart\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\npart one\r\n--b--\r\n";
        let mime = env
            .database
            .upsert_message_metadata(
                &mailbox,
                &RemoteMessageMetadata {
                    uid: 106,
                    flags: Flags::default(),
                    internal_date: Some(1_797_398_400),
                    size: mime_content.len() as u64,
                    envelope: Some(Envelope {
                        subject: Some("multipart".to_string()),
                        ..Envelope::default()
                    }),
                    headers: Some("Subject: multipart\r\n\r\n".to_string()),
                    mime: None,
                },
            )
            .await
            .unwrap();
        publish_message(
            env.store.as_ref(),
            env.database.as_ref(),
            MessageId::new(mime.id.get()),
            mime_content.as_bytes(),
        )
        .await
        .unwrap();

        let server = start(&env).await;
        let mut client = TestClient::connect(server.local_addr).await;
        client.line().await;
        client.command("G1", "G1 LOGIN \"alice\" \"secret\"").await;
        client.command("G2", "G2 SELECT \"work/INBOX\"").await;

        let full = client.command("G3", "G3 UID FETCH 105 (BODY[])").await;
        assert!(full.contains(&format!("BODY[] {{{}}}", large_content.len())));
        assert!(full.contains(&large_body));

        let part = client.command("G4", "G4 UID FETCH 106 (BODY[1])").await;
        assert!(part.contains("BODY[1] {"));
        assert!(part.contains("part one"));

        let fields = client
            .command(
                "G5",
                "G5 UID FETCH 105 (BODY.PEEK[HEADER.FIELDS (SUBJECT)])",
            )
            .await;
        assert!(fields.contains("BODY[HEADER.FIELDS (SUBJECT)] {"));
        assert!(fields.contains("Subject: large"));
        assert!(!fields.contains(&"x".repeat(100)));

        let excluded = client
            .command(
                "G6",
                "G6 UID FETCH 105 (BODY.PEEK[HEADER.FIELDS.NOT (SUBJECT)])",
            )
            .await;
        assert!(excluded.contains("BODY[HEADER.FIELDS.NOT (SUBJECT)] {"));
        assert!(!excluded.contains("Subject: large"));
    }

    #[tokio::test]
    async fn streamed_mime_part_ignores_buffering_limit() {
        let env = setup().await;
        let server = start_with_config(
            &env,
            ServerConfig {
                local_addr: "127.0.0.1:0".parse().unwrap(),
                max_fetch_bytes: 1,
                ..ServerConfig::default()
            },
        )
        .await;
        let mut client = TestClient::connect(server.local_addr).await;
        client.line().await;
        client.command("H1", "H1 LOGIN \"alice\" \"secret\"").await;
        client.command("H2", "H2 SELECT \"work/INBOX\"").await;
        let response = client.command("H3", "H3 UID FETCH 101 (BODY[1])").await;
        assert!(response.contains("BODY[1] {12}"), "{response:?}");
        assert!(response.contains("first body"), "{response:?}");
    }

    #[tokio::test]
    async fn idle_reports_new_local_messages() {
        let env = setup().await;
        let server = start(&env).await;
        let mut client = TestClient::connect(server.local_addr).await;
        client.line().await;
        client.command("C1", "C1 LOGIN \"alice\" \"secret\"").await;
        client.command("C2", "C2 SELECT \"work/INBOX\"").await;

        client.writer.write_all(b"C3 IDLE\r\n").await.unwrap();
        client.writer.flush().await.unwrap();
        assert!(client.line().await.starts_with("+ idling"));

        let mailbox = env
            .database
            .list_mailboxes(env.account_id)
            .await
            .unwrap()
            .into_iter()
            .find(|mailbox| mailbox.remote_name == "INBOX")
            .unwrap();
        let third = env
            .database
            .upsert_message_metadata(
                &mailbox,
                &RemoteMessageMetadata {
                    uid: 103,
                    flags: Flags::default(),
                    internal_date: Some(1_797_398_400),
                    size: 0,
                    envelope: None,
                    headers: None,
                    mime: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(third.identity.uid(), 103);

        let exists = client.line().await;
        assert!(exists.contains("EXISTS"), "unexpected line: {exists}");

        client.writer.write_all(b"DONE\r\n").await.unwrap();
        client.writer.flush().await.unwrap();
        let done = client.read_until("C3").await;
        assert!(done.contains("C3 OK"));
    }
    #[tokio::test]
    async fn local_tls_accepts_a_tls_client() {
        let env = setup().await;
        let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let cert_path = env.dir.join("local-cert.pem");
        let key_path = env.dir.join("local-key.pem");
        std::fs::write(&cert_path, certified.cert.pem()).unwrap();
        std::fs::write(&key_path, certified.signing_key.serialize_pem()).unwrap();
        let server = start_with_config(
            &env,
            ServerConfig {
                local_addr: "127.0.0.1:0".parse().unwrap(),
                tls_cert: Some(cert_path),
                tls_key: Some(key_path),
                ..ServerConfig::default()
            },
        )
        .await;
        let mut client =
            TestClient::connect_tls(server.local_addr, certified.cert.der().clone()).await;
        assert!(client.line().await.starts_with("* OK"));
        let login = client.command("T1", "T1 LOGIN \"alice\" \"secret\"").await;
        assert!(login.contains("T1 OK"), "login response: {login}");

        let mut plaintext = TestClient::connect(server.local_addr).await;
        let greeting =
            tokio::time::timeout(std::time::Duration::from_millis(200), plaintext.line()).await;
        assert!(
            greeting.is_err() || !greeting.unwrap().starts_with("* OK"),
            "plaintext client received an IMAP greeting"
        );
    }

    #[tokio::test]
    async fn invalid_local_tls_material_fails_startup() {
        let env = setup().await;
        let cert_path = env.dir.join("bad-cert.pem");
        let key_path = env.dir.join("bad-key.pem");
        std::fs::write(&cert_path, "not a certificate").unwrap();
        std::fs::write(&key_path, "not a key").unwrap();
        let result = start_with_config_result(
            &env,
            ServerConfig {
                local_addr: "127.0.0.1:0".parse().unwrap(),
                tls_cert: Some(cert_path),
                tls_key: Some(key_path),
                ..ServerConfig::default()
            },
        )
        .await;
        assert!(result.is_err());
    }
}
