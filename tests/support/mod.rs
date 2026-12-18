#![allow(dead_code)]

use std::fs;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use imapcacheproxy::config::{AccountConfig, SecurityMode, UpstreamConfig};
use imapcacheproxy::database::{Database, DatabaseConfig};
use imapcacheproxy::mailbox::{
    Account, AccountId, Envelope, Flags, Mailbox, MailboxAttributes, Message, MessageId,
};
use imapcacheproxy::server::{bind, LocalBackend, ServerConfig, StaticAuthenticator};
use imapcacheproxy::service::UpstreamContentSource;
use imapcacheproxy::storage::{publish_message, FilesystemMessageStore, MessageStore};
use imapcacheproxy::upstream::{RemoteMailbox, RemoteMessageMetadata};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct Fixture {
    pub dir: std::path::PathBuf,
    pub database: Arc<Database>,
    pub store: Arc<dyn MessageStore>,
    pub account_id: AccountId,
    pub mailbox: Mailbox,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    pub async fn new() -> Self {
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "imapcacheproxy-test-{}-{}",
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
        let stored = database
            .sync_accounts(&[AccountConfig {
                name: "work".to_string(),
                upstream: UpstreamConfig {
                    host: "127.0.0.1".to_string(),
                    port: 1,
                    security: SecurityMode::Plaintext,
                    username: "alice".to_string(),
                },
                auth_reference: "test".to_string(),
                allow_plaintext: true,
                ..AccountConfig::default()
            }])
            .await
            .unwrap();
        let account_id = AccountId::new(stored[0].id as u64);
        let mailbox = database
            .upsert_mailbox(
                account_id,
                &RemoteMailbox {
                    remote_name: "INBOX".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: MailboxAttributes::default(),
                    uidvalidity: Some(1),
                    uidnext: Some(2),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap();
        let store: Arc<dyn MessageStore> =
            Arc::new(FilesystemMessageStore::open(dir.join("messages")).unwrap());
        let fixture = Self {
            dir,
            database,
            store,
            account_id,
            mailbox,
        };
        fixture
            .add_message(
                &fixture.mailbox,
                1,
                "integration test",
                b"Subject: integration test\r\nFrom: Alice <alice@example.com>\r\n\r\nbody for integration tests\r\n",
                Flags::default(),
            )
            .await;
        fixture
    }

    pub async fn add_mailbox(&self, name: &str) -> Mailbox {
        self.database
            .upsert_mailbox(
                self.account_id,
                &RemoteMailbox {
                    remote_name: name.to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: MailboxAttributes::default(),
                    uidvalidity: Some(1),
                    uidnext: Some(1),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap()
    }

    pub async fn add_header_only_message(
        &self,
        mailbox: &Mailbox,
        uid: u32,
        subject: &str,
        headers: &str,
        flags: Flags,
    ) -> Message {
        self.database
            .upsert_message_metadata(
                mailbox,
                &RemoteMessageMetadata {
                    uid,
                    flags,
                    internal_date: Some(1_797_292_800 + i64::from(uid)),
                    size: headers.len() as u64,
                    envelope: Some(Envelope {
                        subject: Some(subject.to_string()),
                        from: vec!["Alice <alice@example.com>".to_string()],
                        ..Envelope::default()
                    }),
                    headers: Some(headers.to_string()),
                    mime: None,
                },
            )
            .await
            .unwrap()
    }

    pub async fn add_envelope_only_message(
        &self,
        mailbox: &Mailbox,
        uid: u32,
        subject: &str,
        flags: Flags,
    ) -> Message {
        self.database
            .upsert_message_metadata(
                mailbox,
                &RemoteMessageMetadata {
                    uid,
                    flags,
                    internal_date: Some(1_797_292_800 + i64::from(uid)),
                    size: 128,
                    envelope: Some(Envelope {
                        subject: Some(subject.to_string()),
                        from: vec!["Alice <alice@example.com>".to_string()],
                        to: vec!["Bob <bob@example.com>".to_string()],
                        ..Envelope::default()
                    }),
                    headers: None,
                    mime: None,
                },
            )
            .await
            .unwrap()
    }

    pub async fn add_message(
        &self,
        mailbox: &Mailbox,
        uid: u32,
        subject: &str,
        content: &[u8],
        flags: Flags,
    ) -> Message {
        let headers = format!("Subject: {subject}\r\nFrom: Alice <alice@example.com>\r\n\r\n");
        let message = self
            .database
            .upsert_message_metadata(
                mailbox,
                &RemoteMessageMetadata {
                    uid,
                    flags,
                    internal_date: Some(1_797_292_800 + i64::from(uid)),
                    size: content.len() as u64,
                    envelope: Some(Envelope {
                        subject: Some(subject.to_string()),
                        from: vec!["Alice <alice@example.com>".to_string()],
                        ..Envelope::default()
                    }),
                    headers: Some(headers),
                    mime: None,
                },
            )
            .await
            .unwrap();
        publish_message(
            self.store.as_ref(),
            self.database.as_ref(),
            MessageId::new(message.id.get()),
            content,
        )
        .await
        .unwrap();
        message
    }

    pub async fn start_server(&self) -> imapcacheproxy::server::ServerHandle {
        self.start_server_with_config(ServerConfig {
            local_addr: "127.0.0.1:0".parse().unwrap(),
            ..ServerConfig::default()
        })
        .await
    }

    pub async fn enable_cached_only_serving(&self) {
        self.database
            .set_account_lifecycle("work", imapcacheproxy::config::AccountLifecycle::CachedOnly)
            .await
            .unwrap();
        self.database
            .set_cached_only_serving("work", true)
            .await
            .unwrap();
    }

    pub async fn start_cached_only_server(&self) -> imapcacheproxy::server::ServerHandle {
        let mut auth = StaticAuthenticator::new();
        auth.add_user("alice", "secret", vec![self.account_id])
            .unwrap();
        let backend = Arc::new(
            LocalBackend::new(Arc::clone(&self.database), Arc::clone(&self.store))
                .with_cached_only_serving(true),
        );
        bind(
            ServerConfig {
                local_addr: "127.0.0.1:0".parse().unwrap(),
                ..ServerConfig::default()
            },
            backend,
            Arc::new(auth),
        )
        .await
        .unwrap()
    }

    pub async fn start_server_with_source(
        &self,
        source: Arc<dyn UpstreamContentSource>,
    ) -> imapcacheproxy::server::ServerHandle {
        let mut auth = StaticAuthenticator::new();
        auth.add_user("alice", "secret", vec![self.account_id])
            .unwrap();
        let backend = Arc::new(
            LocalBackend::new(Arc::clone(&self.database), Arc::clone(&self.store))
                .with_content_source(source),
        );
        bind(
            ServerConfig {
                local_addr: "127.0.0.1:0".parse().unwrap(),
                ..ServerConfig::default()
            },
            backend,
            Arc::new(auth),
        )
        .await
        .unwrap()
    }

    pub async fn start_server_with_config(
        &self,
        config: ServerConfig,
    ) -> imapcacheproxy::server::ServerHandle {
        let mut auth = StaticAuthenticator::new();
        auth.add_user("alice", "secret", vec![self.account_id])
            .unwrap();
        let backend = Arc::new(LocalBackend::new(
            Arc::clone(&self.database),
            Arc::clone(&self.store),
        ));
        bind(config, backend, Arc::new(auth)).await.unwrap()
    }
}

pub struct FakeContentSource {
    content: Vec<u8>,
    calls: AtomicUsize,
}

impl FakeContentSource {
    pub fn new(content: &[u8]) -> Self {
        Self {
            content: content.to_vec(),
            calls: AtomicUsize::new(0),
        }
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

#[async_trait::async_trait]
impl UpstreamContentSource for FakeContentSource {
    async fn fetch_content(
        &self,
        _account: &Account,
        _mailbox: &Mailbox,
        _uid: u32,
    ) -> imapcacheproxy::error::Result<Vec<u8>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.content.clone())
    }
}

pub struct TestClient {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl TestClient {
    pub async fn connect(addr: std::net::SocketAddr) -> Self {
        let stream = TcpStream::connect(addr).await.unwrap();
        let (read_half, write_half) = stream.into_split();
        Self {
            reader: BufReader::new(read_half),
            writer: write_half,
        }
    }

    pub async fn line(&mut self) -> String {
        let mut line = String::new();
        self.reader.read_line(&mut line).await.unwrap();
        line
    }

    pub async fn command(&mut self, tag: &str, command: &str) -> String {
        self.writer.write_all(command.as_bytes()).await.unwrap();
        self.writer.write_all(b"\r\n").await.unwrap();
        self.writer.flush().await.unwrap();
        self.read_until(tag).await
    }

    pub async fn command_with_literal(
        &mut self,
        tag: &str,
        command: &str,
        content: &[u8],
    ) -> String {
        self.writer.write_all(command.as_bytes()).await.unwrap();
        self.writer.write_all(b"\r\n").await.unwrap();
        self.writer.flush().await.unwrap();
        let mut output = String::new();
        loop {
            let line = self.line().await;
            output.push_str(&line);
            if line.starts_with("+ ") {
                break;
            }
            if line.starts_with(&format!("{tag} ")) {
                return output;
            }
        }
        self.writer.write_all(content).await.unwrap();
        self.writer.write_all(b"\r\n").await.unwrap();
        self.writer.flush().await.unwrap();
        self.read_until_into(tag, &mut output).await;
        output
    }

    pub async fn command_with_literals(
        &mut self,
        tag: &str,
        parts: &[&str],
        literals: &[&[u8]],
    ) -> String {
        assert_eq!(parts.len(), literals.len() + 1);
        self.writer.write_all(parts[0].as_bytes()).await.unwrap();
        self.writer.write_all(b"\r\n").await.unwrap();
        self.writer.flush().await.unwrap();
        let mut output = String::new();
        for (index, content) in literals.iter().enumerate() {
            loop {
                let line = self.line().await;
                output.push_str(&line);
                if line.starts_with("+ ") {
                    break;
                }
                if line.starts_with(&format!("{tag} ")) {
                    return output;
                }
            }
            self.writer.write_all(content).await.unwrap();
            if index + 1 < parts.len() && !parts[index + 1].is_empty() {
                self.writer
                    .write_all(parts[index + 1].as_bytes())
                    .await
                    .unwrap();
            }
            self.writer.write_all(b"\r\n").await.unwrap();
            self.writer.flush().await.unwrap();
        }
        self.read_until_into(tag, &mut output).await;
        output
    }

    pub async fn command_with_non_sync_literal(
        &mut self,
        tag: &str,
        command: &str,
        content: &[u8],
    ) -> String {
        self.writer.write_all(command.as_bytes()).await.unwrap();
        self.writer.write_all(b"\r\n").await.unwrap();
        self.writer.write_all(content).await.unwrap();
        self.writer.write_all(b"\r\n").await.unwrap();
        self.writer.flush().await.unwrap();
        self.read_until(tag).await
    }

    pub async fn read_until(&mut self, tag: &str) -> String {
        let mut output = String::new();
        self.read_until_into(tag, &mut output).await;
        output
    }

    async fn read_until_into(&mut self, tag: &str, output: &mut String) {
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
    }
}

pub fn literal_length(line: &str) -> Option<usize> {
    let end = line.trim_end_matches(['\r', '\n']);
    let start = end.rfind('{')?;
    if !end.ends_with('}') {
        return None;
    }
    end[start + 1..end.len() - 1].parse().ok()
}
