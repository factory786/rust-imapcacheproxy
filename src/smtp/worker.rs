//! Persistent Outbox submission worker.

use std::sync::Arc;
use std::time::Duration;

use log::{info, warn};

use crate::config::SmtpConfig;
use crate::database::{GlobalOutboxMessage, OutboxMessage};
use crate::error::Result;
use crate::mailbox::{AccountId, AuthReference};
use crate::service::MailboxService;
use crate::upstream::credentials::CredentialProvider;
use crate::upstream::tls::TlsConnectorFactory;

use super::client::{submit, SmtpMessage};

/// SMTP settings for one account.
#[derive(Clone)]
pub struct OutboxAccount {
    pub account: AccountId,
    pub smtp: SmtpConfig,
    pub auth_reference: AuthReference,
}

/// SMTP settings for the global fallback queue.
#[derive(Clone)]
pub struct GlobalOutboxRoute {
    pub smtp: SmtpConfig,
    pub auth_reference: AuthReference,
}

/// Result of one Outbox submission pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OutboxReport {
    pub submitted: usize,
    pub retried: usize,
    pub failed: usize,
}

/// Submit every due Outbox message for the configured accounts.
pub async fn submit_due_outbox(
    service: &MailboxService,
    accounts: &[OutboxAccount],
    credentials: &dyn CredentialProvider,
    tls: &TlsConnectorFactory,
    now: i64,
) -> OutboxReport {
    let mut report = OutboxReport::default();
    for account in accounts {
        loop {
            let entry = match service.next_due_outbox(account.account, now).await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(error) => {
                    warn!(
                        "outbox: failed to read due messages for account {}: {error}",
                        account.account
                    );
                    break;
                }
            };
            match service.mark_outbox_submitting(entry.id).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    warn!("outbox: failed to claim message {}: {error}", entry.id);
                    break;
                }
            }
            let outcome = submit_one(service, account, credentials, tls, &entry).await;
            match outcome {
                Ok(()) => {
                    if let Err(error) = service.mark_outbox_submitted(entry.id).await {
                        warn!(
                            "outbox: message {} was submitted but status update failed: {error}",
                            entry.id
                        );
                    }
                    report.submitted += 1;
                    info!(
                        "outbox: submitted message {} for account {}",
                        entry.id, account.account
                    );
                }
                Err(error) => {
                    let attempts = entry.attempts.saturating_add(1);
                    if attempts >= i32::try_from(account.smtp.max_attempts).unwrap_or(i32::MAX) {
                        let _ = service
                            .mark_outbox_failed(entry.id, attempts, &error.to_string())
                            .await;
                        report.failed += 1;
                        warn!(
                            "outbox: message {} failed permanently after {} attempts: {error}",
                            entry.id, attempts
                        );
                    } else {
                        let next = now.saturating_add(backoff_seconds(&account.smtp, attempts));
                        let _ = service
                            .mark_outbox_retry(entry.id, attempts, next, &error.to_string())
                            .await;
                        report.retried += 1;
                        warn!(
                            "outbox: message {} will retry after {}s: {error}",
                            entry.id,
                            next.saturating_sub(now)
                        );
                    }
                }
            }
        }
    }
    report
}

/// Submit every due message in the global fallback Outbox.
pub async fn submit_due_global_outbox(
    service: &MailboxService,
    route: &GlobalOutboxRoute,
    credentials: &dyn CredentialProvider,
    tls: &TlsConnectorFactory,
    now: i64,
) -> OutboxReport {
    let mut report = OutboxReport::default();
    loop {
        let entry = match service.next_due_global_outbox(now).await {
            Ok(Some(entry)) => entry,
            Ok(None) => break,
            Err(error) => {
                warn!("global outbox: failed to read due messages: {error}");
                break;
            }
        };
        match service.mark_global_outbox_submitting(entry.id).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                warn!(
                    "global outbox: failed to claim message {}: {error}",
                    entry.id
                );
                break;
            }
        }
        match submit_global_one(route, credentials, tls, &entry).await {
            Ok(()) => {
                if let Err(error) = service.mark_global_outbox_submitted(entry.id).await {
                    warn!(
                        "global outbox: message {} was submitted but status update failed: {error}",
                        entry.id
                    );
                }
                report.submitted += 1;
                info!("global outbox: submitted message {}", entry.id);
            }
            Err(error) => {
                let attempts = entry.attempts.saturating_add(1);
                if attempts >= i32::try_from(route.smtp.max_attempts).unwrap_or(i32::MAX) {
                    let _ = service
                        .mark_global_outbox_failed(entry.id, attempts, &error.to_string())
                        .await;
                    report.failed += 1;
                    warn!(
                        "global outbox: message {} failed permanently after {} attempts: {error}",
                        entry.id, attempts
                    );
                } else {
                    let next = now.saturating_add(backoff_seconds(&route.smtp, attempts));
                    let _ = service
                        .mark_global_outbox_retry(entry.id, attempts, next, &error.to_string())
                        .await;
                    report.retried += 1;
                    warn!(
                        "global outbox: message {} will retry after {}s: {error}",
                        entry.id,
                        next.saturating_sub(now)
                    );
                }
            }
        }
    }
    report
}

async fn submit_global_one(
    route: &GlobalOutboxRoute,
    credentials: &dyn CredentialProvider,
    tls: &TlsConnectorFactory,
    entry: &GlobalOutboxMessage,
) -> Result<()> {
    submit(
        &route.smtp,
        &route.auth_reference,
        credentials,
        tls,
        &SmtpMessage {
            from: &entry.envelope_from,
            recipients: &entry.recipients,
            content: &entry.content,
        },
    )
    .await
}

async fn submit_one(
    service: &MailboxService,
    account: &OutboxAccount,
    credentials: &dyn CredentialProvider,
    tls: &TlsConnectorFactory,
    entry: &OutboxMessage,
) -> Result<()> {
    let message = service.find_message_by_id(entry.message).await?;
    let content = service
        .load_content(&message)?
        .ok_or_else(|| crate::error::Error::Unavailable("outbox content is missing".to_string()))?;
    let from = if entry.envelope_from.trim().is_empty() {
        account.smtp.from.clone()
    } else {
        entry.envelope_from.clone()
    };
    submit(
        &account.smtp,
        &account.auth_reference,
        credentials,
        tls,
        &SmtpMessage {
            from: &from,
            recipients: &entry.recipients,
            content: &content,
        },
    )
    .await
}

fn backoff_seconds(config: &SmtpConfig, attempts: i32) -> i64 {
    let exponent = u32::try_from(attempts.saturating_sub(1))
        .unwrap_or(0)
        .min(16);
    let seconds = config
        .retry_backoff
        .as_secs()
        .saturating_mul(1u64 << exponent)
        .min(3_600);
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

/// Background worker lifecycle.
pub struct OutboxWorkerRuntime {
    handle: tokio::task::JoinHandle<()>,
    shutdown: tokio::sync::watch::Sender<bool>,
}

impl OutboxWorkerRuntime {
    pub fn request_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

impl Drop for OutboxWorkerRuntime {
    fn drop(&mut self) {
        self.request_shutdown();
        self.handle.abort();
    }
}

/// Start periodic Outbox submission. The worker stops when the runtime is dropped.
pub fn start_outbox_worker(
    service: Arc<MailboxService>,
    accounts: Vec<OutboxAccount>,
    credentials: Arc<dyn CredentialProvider>,
    tls: TlsConnectorFactory,
    interval: Duration,
) -> OutboxWorkerRuntime {
    start_outbox_worker_with_global(service, accounts, None, credentials, tls, interval)
}

/// Start periodic account and global fallback Outbox submission.
pub fn start_outbox_worker_with_global(
    service: Arc<MailboxService>,
    accounts: Vec<OutboxAccount>,
    global: Option<GlobalOutboxRoute>,
    credentials: Arc<dyn CredentialProvider>,
    tls: TlsConnectorFactory,
    interval: Duration,
) -> OutboxWorkerRuntime {
    let (shutdown, mut receiver) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        let interval = interval.max(Duration::from_secs(1));
        loop {
            let now = crate::database::now_epoch();
            let report =
                submit_due_outbox(&service, &accounts, credentials.as_ref(), &tls, now).await;
            if report != OutboxReport::default() {
                info!(
                    "outbox pass: {} submitted, {} retried, {} failed",
                    report.submitted, report.retried, report.failed
                );
            }
            if let Some(route) = &global {
                let report =
                    submit_due_global_outbox(&service, route, credentials.as_ref(), &tls, now)
                        .await;
                if report != OutboxReport::default() {
                    info!(
                        "global outbox pass: {} submitted, {} retried, {} failed",
                        report.submitted, report.retried, report.failed
                    );
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                changed = receiver.changed() => {
                    if changed.is_err() || *receiver.borrow() {
                        break;
                    }
                }
            }
        }
    });
    OutboxWorkerRuntime { handle, shutdown }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::*;
    use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
    use crate::database::{Database, DatabaseConfig};
    use crate::mailbox::Flags;
    use crate::storage::{FilesystemMessageStore, MessageStore};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-outbox-{name}-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    async fn fixture(name: &str) -> (Arc<MailboxService>, AccountId, std::path::PathBuf) {
        let dir = temp_dir(name);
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
                        username: "alice".to_string(),
                    },
                    auth_reference: "WORK_PASSWORD".to_string(),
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
        service
            .append_local_message(
                &[account],
                "work/Outbox",
                Flags::default(),
                None,
                b"From: alice@example.com\r\nTo: bob@example.com\r\nSubject: queued\r\n\r\nbody\r\n",
            )
            .await
            .unwrap();
        (service, account, dir)
    }

    async fn smtp_server(reject_mail: bool) -> (std::net::SocketAddr, Arc<Mutex<Vec<u8>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_server = Arc::clone(&captured);
        tokio::spawn(async move {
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
                    writer.write_all(b"250 test\r\n").await.unwrap();
                } else if upper.starts_with("MAIL FROM") {
                    if reject_mail {
                        writer.write_all(b"550 rejected\r\n").await.unwrap();
                    } else {
                        writer.write_all(b"250 OK\r\n").await.unwrap();
                    }
                } else if upper.starts_with("RCPT TO") {
                    writer.write_all(b"250 OK\r\n").await.unwrap();
                } else if upper.starts_with("DATA") {
                    writer.write_all(b"354 go\r\n").await.unwrap();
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
                    writer.write_all(b"250 queued\r\n").await.unwrap();
                } else if upper.starts_with("QUIT") {
                    writer.write_all(b"221 bye\r\n").await.unwrap();
                    break;
                }
            }
        });
        (addr, captured)
    }

    fn smtp_config(addr: std::net::SocketAddr) -> SmtpConfig {
        SmtpConfig {
            host: "127.0.0.1".to_string(),
            port: addr.port(),
            security: SecurityMode::Plaintext,
            username: String::new(),
            auth_reference: String::new(),
            from: "alice@example.com".to_string(),
            allow_plaintext: true,
            max_attempts: 2,
            retry_backoff: Duration::from_secs(5),
            ..SmtpConfig::default()
        }
    }

    fn tls() -> TlsConnectorFactory {
        let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        TlsConnectorFactory::with_extra_roots(None, vec![certified.cert.der().clone()]).unwrap()
    }

    #[tokio::test]
    async fn submits_due_outbox_message() {
        let (service, account, dir) = fixture("submit").await;
        let (addr, captured) = smtp_server(false).await;
        let config = smtp_config(addr);
        let accounts = vec![OutboxAccount {
            account,
            auth_reference: AuthReference::new("WORK_PASSWORD").unwrap(),
            smtp: config,
        }];
        let report = submit_due_outbox(
            &service,
            &accounts,
            &crate::upstream::credentials::StaticCredentialProvider::new("secret"),
            &tls(),
            crate::database::now_epoch(),
        )
        .await;
        assert_eq!(report.submitted, 1);
        assert_eq!(
            service.list_outbox(account).await.unwrap()[0].status,
            "submitted"
        );
        let body = captured.lock().unwrap().clone();
        assert!(String::from_utf8_lossy(&body).contains("Subject: queued"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn startup_requeues_interrupted_submissions() {
        let (service, account, dir) = fixture("recover").await;
        let entry = service
            .list_outbox(account)
            .await
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert!(service.mark_outbox_submitting(entry.id).await.unwrap());
        assert_eq!(service.recover_interrupted_outbox().await.unwrap(), 1);
        let entries = service.list_outbox(account).await.unwrap();
        assert_eq!(entries[0].status, "retry");
        assert_eq!(
            entries[0].last_error.as_deref(),
            Some("submission interrupted by restart")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn retries_transient_smtp_failure() {
        let (service, account, dir) = fixture("retry").await;
        let (addr, _) = smtp_server(true).await;
        let accounts = vec![OutboxAccount {
            account,
            auth_reference: AuthReference::new("WORK_PASSWORD").unwrap(),
            smtp: smtp_config(addr),
        }];
        let report = submit_due_outbox(
            &service,
            &accounts,
            &crate::upstream::credentials::StaticCredentialProvider::new("secret"),
            &tls(),
            crate::database::now_epoch(),
        )
        .await;
        assert_eq!(report.retried, 1);
        let entries = service.list_outbox(account).await.unwrap();
        assert_eq!(entries[0].status, "retry");
        assert_eq!(entries[0].attempts, 1);
        assert!(entries[0].next_attempt_at > crate::database::now_epoch());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn submits_due_global_outbox_message() {
        let (service, _, dir) = fixture("global").await;
        let (addr, captured) = smtp_server(false).await;
        service
            .enqueue_global_outbox(
                "fallback@example.com",
                &["bob@example.net".to_string()],
                b"From: Other <other@example.com>\r\nTo: bob@example.net\r\nSubject: global\r\n\r\nbody\r\n",
            )
            .await
            .unwrap();
        let route = GlobalOutboxRoute {
            smtp: smtp_config(addr),
            auth_reference: AuthReference::new("GLOBAL_PASSWORD").unwrap(),
        };
        let report = submit_due_global_outbox(
            &service,
            &route,
            &crate::upstream::credentials::StaticCredentialProvider::new("secret"),
            &tls(),
            crate::database::now_epoch(),
        )
        .await;
        assert_eq!(report.submitted, 1);
        let entries = service.list_global_outbox().await.unwrap();
        assert_eq!(entries[0].status, "submitted");
        let body = captured.lock().unwrap().clone();
        assert!(String::from_utf8_lossy(&body).contains("Subject: global"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn startup_requeues_interrupted_global_submissions() {
        let (service, _, dir) = fixture("global-recover").await;
        let id = service
            .enqueue_global_outbox(
                "fallback@example.com",
                &["bob@example.net".to_string()],
                b"From: other@example.com\r\nTo: bob@example.net\r\n\r\nbody\r\n",
            )
            .await
            .unwrap();
        assert!(service.mark_global_outbox_submitting(id).await.unwrap());
        assert_eq!(
            service.recover_interrupted_global_outbox().await.unwrap(),
            1
        );
        let entries = service.list_global_outbox().await.unwrap();
        assert_eq!(entries[0].status, "retry");
        assert_eq!(
            entries[0].last_error.as_deref(),
            Some("submission interrupted by restart")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn backoff_grows_and_caps() {
        let config = SmtpConfig {
            retry_backoff: Duration::from_secs(10),
            ..SmtpConfig::default()
        };
        assert_eq!(backoff_seconds(&config, 1), 10);
        assert_eq!(backoff_seconds(&config, 2), 20);
        assert_eq!(backoff_seconds(&config, 20), 3_600);
    }
}
