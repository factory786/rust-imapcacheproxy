use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use imapcacheproxy::config::{
    AccountConfig, SecurityMode, SmtpConfig, SmtpListenerConfig, UpstreamConfig,
};
use imapcacheproxy::database::{Database, DatabaseConfig};
use imapcacheproxy::mailbox::AccountId;
use imapcacheproxy::notifications::{Notice, NoticeSink, NotificationService};
use imapcacheproxy::server::{LocalAuthenticator, StaticAuthenticator};
use imapcacheproxy::service::MailboxService;
use imapcacheproxy::smtp::{bind_smtp_listener, SmtpFallbackRoute, SmtpListenerHandle, SmtpRoute};
use imapcacheproxy::storage::{FilesystemMessageStore, MessageStore};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestSink {
    notices: Mutex<Vec<Notice>>,
}

impl NoticeSink for TestSink {
    fn send(&self, notice: &Notice) -> Result<(), String> {
        self.notices.lock().unwrap().push(notice.clone());
        Ok(())
    }
}

struct TestEnv {
    dir: std::path::PathBuf,
    service: Arc<MailboxService>,
    account: AccountId,
    auth: Arc<dyn LocalAuthenticator>,
    notifications: Arc<NotificationService>,
    sink: Arc<TestSink>,
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn fixture() -> TestEnv {
    let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "imapcacheproxy-smtp-listener-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let database = Arc::new(
        Database::connect(&DatabaseConfig::sqlite(dir.join("metadata.db")).unwrap())
            .await
            .unwrap(),
    );
    database.run_migrations().await.unwrap();
    let account = AccountId::new(
        database
            .sync_accounts(&[AccountConfig {
                name: "work".to_string(),
                upstream: UpstreamConfig {
                    host: "imap.example.test".to_string(),
                    port: 993,
                    security: SecurityMode::Tls,
                    username: "alice@example.com".to_string(),
                },
                auth_reference: "WORK_PASSWORD".to_string(),
                smtp: Some(SmtpConfig {
                    host: "smtp.example.test".to_string(),
                    port: 587,
                    security: SecurityMode::StartTls,
                    username: "alice@example.com".to_string(),
                    auth_reference: String::new(),
                    from: "Alice <Alice@Example.COM>".to_string(),
                    tls_server_name: None,
                    allow_plaintext: false,
                    max_attempts: 3,
                    retry_backoff: Duration::from_secs(1),
                }),
                ..AccountConfig::default()
            }])
            .await
            .unwrap()[0]
            .id as u64,
    );
    let store: Arc<dyn MessageStore> =
        Arc::new(FilesystemMessageStore::open(dir.join("content")).unwrap());
    let service = Arc::new(MailboxService::new(database, store));
    service
        .create_mailbox(&[account], "work/Outbox")
        .await
        .unwrap();
    let mut auth = StaticAuthenticator::new();
    auth.add_user("local", "secret", vec![account]).unwrap();
    let sink = Arc::new(TestSink {
        notices: Mutex::new(Vec::new()),
    });
    TestEnv {
        dir,
        service,
        account,
        auth: Arc::new(auth),
        notifications: Arc::new(NotificationService::with_sink(
            Arc::clone(&sink) as Arc<dyn NoticeSink>,
            Duration::ZERO,
        )),
        sink,
    }
}

async fn start_listener(
    env: &TestEnv,
    fallback: Option<SmtpFallbackRoute>,
    max_message_bytes: u64,
    max_recipients: usize,
    rate_limit_per_minute: u32,
) -> SmtpListenerHandle {
    bind_smtp_listener(
        SmtpListenerConfig {
            enabled: true,
            listen: Some("127.0.0.1:0".parse().unwrap()),
            security: SecurityMode::Plaintext,
            max_message_bytes,
            max_recipients,
            rate_limit_per_minute,
            ..SmtpListenerConfig::default()
        },
        Arc::clone(&env.service),
        Arc::clone(&env.auth),
        vec![SmtpRoute {
            account: env.account,
            outbox_name: "work/Outbox".to_string(),
            identity: "alice@example.com".to_string(),
        }],
        fallback,
        Arc::clone(&env.notifications),
    )
    .await
    .unwrap()
}

async fn read_reply<S: AsyncRead + Unpin>(reader: &mut BufReader<S>, expected: u16) -> String {
    let mut reply = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        reply.push_str(&line);
        if line.starts_with(&format!("{expected} ")) {
            break;
        }
        if !line.starts_with(&format!("{expected}-")) {
            break;
        }
    }
    assert!(
        reply.starts_with(&format!("{expected}")),
        "expected {expected}, got {reply:?}"
    );
    reply
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(reader: &mut BufReader<S>, command: &str) {
    reader
        .get_mut()
        .write_all(format!("{command}\r\n").as_bytes())
        .await
        .unwrap();
}

async fn authenticate<S: AsyncRead + AsyncWrite + Unpin>(reader: &mut BufReader<S>) {
    let payload = base64::engine::general_purpose::STANDARD.encode("\0local\0secret");
    send(reader, &format!("AUTH PLAIN {payload}")).await;
    read_reply(reader, 235).await;
}

async fn connect(listener: &SmtpListenerHandle) -> BufReader<TcpStream> {
    let stream = TcpStream::connect(listener.local_addr).await.unwrap();
    let mut reader = BufReader::new(stream);
    read_reply(&mut reader, 220).await;
    reader
}

async fn start_tls_listener(
    env: &TestEnv,
    security: SecurityMode,
) -> (
    SmtpListenerHandle,
    rustls::pki_types::CertificateDer<'static>,
) {
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert_path = env.dir.join("smtp-cert.pem");
    let key_path = env.dir.join("smtp-key.pem");
    std::fs::write(&cert_path, certified.cert.pem()).unwrap();
    std::fs::write(&key_path, certified.signing_key.serialize_pem()).unwrap();
    let listener = bind_smtp_listener(
        SmtpListenerConfig {
            enabled: true,
            listen: Some("127.0.0.1:0".parse().unwrap()),
            security,
            tls_cert: Some(cert_path),
            tls_key: Some(key_path),
            ..SmtpListenerConfig::default()
        },
        Arc::clone(&env.service),
        Arc::clone(&env.auth),
        vec![SmtpRoute {
            account: env.account,
            outbox_name: "work/Outbox".to_string(),
            identity: "alice@example.com".to_string(),
        }],
        None,
        Arc::clone(&env.notifications),
    )
    .await
    .unwrap();
    (listener, certified.cert.der().clone())
}

#[allow(deprecated)]
async fn tls_connect(
    addr: std::net::SocketAddr,
    certificate: rustls::pki_types::CertificateDer<'static>,
) -> BufReader<tokio_rustls::client::TlsStream<TcpStream>> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(certificate).unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let stream = TcpStream::connect(addr).await.unwrap();
    tls_connect_stream(connector, stream).await
}

async fn tls_connect_stream(
    connector: TlsConnector,
    stream: TcpStream,
) -> BufReader<tokio_rustls::client::TlsStream<TcpStream>> {
    let stream = connector
        .connect(
            rustls::pki_types::ServerName::try_from("localhost").unwrap(),
            stream,
        )
        .await
        .unwrap();
    BufReader::new(stream)
}

#[tokio::test]
async fn requires_authentication_before_mail_from() {
    let env = fixture().await;
    let listener = start_listener(&env, None, 1024 * 1024, 10, 10).await;
    let mut reader = connect(&listener).await;
    send(&mut reader, "EHLO test").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "MAIL FROM:<alice@example.com>").await;
    read_reply(&mut reader, 530).await;
}

#[tokio::test]
async fn routes_account_identity_to_the_account_outbox() {
    let env = fixture().await;
    let listener = start_listener(&env, None, 1024 * 1024, 10, 10).await;
    let mut reader = connect(&listener).await;
    send(&mut reader, "EHLO test").await;
    read_reply(&mut reader, 250).await;
    authenticate(&mut reader).await;
    send(&mut reader, "MAIL FROM:<Alice@Example.COM>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "RCPT TO:<bob@example.net>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "DATA").await;
    read_reply(&mut reader, 354).await;
    reader
        .get_mut()
        .write_all(
            b"From: Alice <Alice@Example.COM>\r\nTo: bob@example.net\r\nSubject: test\r\n\r\nbody\r\n.\r\n",
        )
        .await
        .unwrap();
    read_reply(&mut reader, 250).await;

    let entries = env.service.list_outbox(env.account).await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].envelope_from, "alice@example.com");
    assert_eq!(entries[0].recipients, vec!["bob@example.net"]);
}

#[tokio::test]
async fn rejects_mail_from_mismatch_for_account_routing() {
    let env = fixture().await;
    let listener = start_listener(&env, None, 1024 * 1024, 10, 10).await;
    let mut reader = connect(&listener).await;
    send(&mut reader, "EHLO test").await;
    read_reply(&mut reader, 250).await;
    authenticate(&mut reader).await;
    send(&mut reader, "MAIL FROM:<other@example.com>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "RCPT TO:<bob@example.net>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "DATA").await;
    read_reply(&mut reader, 354).await;
    reader
        .get_mut()
        .write_all(b"From: Alice <alice@example.com>\r\nTo: bob@example.net\r\n\r\nbody\r\n.\r\n")
        .await
        .unwrap();
    read_reply(&mut reader, 550).await;
    assert!(env
        .service
        .list_outbox(env.account)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn routes_unmatched_sender_to_global_outbox_with_warning() {
    let env = fixture().await;
    let listener = start_listener(
        &env,
        Some(SmtpFallbackRoute {
            envelope_from: "fallback@example.com".to_string(),
        }),
        1024 * 1024,
        10,
        10,
    )
    .await;
    let mut reader = connect(&listener).await;
    send(&mut reader, "EHLO test").await;
    read_reply(&mut reader, 250).await;
    authenticate(&mut reader).await;
    send(&mut reader, "MAIL FROM:<other@example.com>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "RCPT TO:<bob@example.net>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "DATA").await;
    read_reply(&mut reader, 354).await;
    reader
        .get_mut()
        .write_all(b"From: Other <other@example.com>\r\nTo: bob@example.net\r\n\r\nbody\r\n.\r\n")
        .await
        .unwrap();
    read_reply(&mut reader, 250).await;

    let entries = env.service.list_global_outbox().await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].envelope_from, "fallback@example.com");
    let notices = env.sink.notices.lock().unwrap();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].body.contains("other@example.com"));
}

#[tokio::test]
async fn enforces_recipient_and_message_limits() {
    let env = fixture().await;
    let listener = start_listener(&env, None, 32, 1, 10).await;
    let mut reader = connect(&listener).await;
    send(&mut reader, "EHLO test").await;
    read_reply(&mut reader, 250).await;
    authenticate(&mut reader).await;
    send(&mut reader, "MAIL FROM:<alice@example.com>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "RCPT TO:<bob@example.net>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "RCPT TO:<carol@example.net>").await;
    read_reply(&mut reader, 452).await;
    send(&mut reader, "DATA").await;
    read_reply(&mut reader, 354).await;
    reader
        .get_mut()
        .write_all(
            b"From: alice@example.com\r\nTo: bob@example.net\r\nSubject: too large\r\n\r\n0123456789012345678901234567890123456789\r\n.\r\n",
        )
        .await
        .unwrap();
    read_reply(&mut reader, 552).await;
    assert!(env
        .service
        .list_outbox(env.account)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn implicit_tls_listener_accepts_a_tls_client() {
    let env = fixture().await;
    let (listener, certificate) = start_tls_listener(&env, SecurityMode::Tls).await;
    let mut reader = tls_connect(listener.local_addr, certificate).await;
    read_reply(&mut reader, 220).await;
    send(&mut reader, "EHLO test").await;
    read_reply(&mut reader, 250).await;
    authenticate(&mut reader).await;
}

#[allow(deprecated)]
#[tokio::test]
async fn starttls_listener_upgrades_before_auth() {
    let env = fixture().await;
    let (listener, certificate) = start_tls_listener(&env, SecurityMode::StartTls).await;
    let mut plain = connect(&listener).await;
    send(&mut plain, "EHLO test").await;
    let capabilities = read_reply(&mut plain, 250).await;
    assert!(capabilities.contains("STARTTLS"));
    send(&mut plain, "STARTTLS").await;
    read_reply(&mut plain, 220).await;
    let stream = plain.into_inner();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(certificate).unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let mut reader = tls_connect_stream(TlsConnector::from(Arc::new(config)), stream).await;
    send(&mut reader, "EHLO test").await;
    read_reply(&mut reader, 250).await;
    authenticate(&mut reader).await;
}

#[tokio::test]
async fn rejects_unmatched_sender_without_global_fallback() {
    let env = fixture().await;
    let listener = start_listener(&env, None, 1024 * 1024, 10, 10).await;
    let mut reader = connect(&listener).await;
    send(&mut reader, "EHLO test").await;
    read_reply(&mut reader, 250).await;
    authenticate(&mut reader).await;
    send(&mut reader, "MAIL FROM:<other@example.com>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "RCPT TO:<bob@example.net>").await;
    read_reply(&mut reader, 250).await;
    send(&mut reader, "DATA").await;
    read_reply(&mut reader, 354).await;
    reader
        .get_mut()
        .write_all(b"From: other@example.com\r\nTo: bob@example.net\r\n\r\nbody\r\n.\r\n")
        .await
        .unwrap();
    read_reply(&mut reader, 550).await;
}

#[tokio::test]
async fn enforces_submission_rate_limit() {
    let env = fixture().await;
    let listener = start_listener(&env, None, 1024 * 1024, 10, 1).await;
    let mut reader = connect(&listener).await;
    send(&mut reader, "EHLO test").await;
    read_reply(&mut reader, 250).await;
    authenticate(&mut reader).await;
    for expected in [250, 452] {
        send(&mut reader, "MAIL FROM:<alice@example.com>").await;
        read_reply(&mut reader, 250).await;
        send(&mut reader, "RCPT TO:<bob@example.net>").await;
        read_reply(&mut reader, 250).await;
        send(&mut reader, "DATA").await;
        if expected == 250 {
            read_reply(&mut reader, 354).await;
            reader
                .get_mut()
                .write_all(b"From: alice@example.com\r\nTo: bob@example.net\r\n\r\nbody\r\n.\r\n")
                .await
                .unwrap();
        }
        read_reply(&mut reader, expected).await;
    }
}
