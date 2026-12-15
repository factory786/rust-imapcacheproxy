use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
use crate::mailbox::{AccountId, Flags};
use crate::upstream::RemoteMailbox;

use super::{Database, DatabaseConfig};

static COUNTER: AtomicU64 = AtomicU64::new(0);

async fn database() -> (
    Database,
    std::path::PathBuf,
    AccountId,
    crate::mailbox::MailboxId,
) {
    let path = std::env::temp_dir().join(format!(
        "imapcacheproxy-operation-tests-{}-{}.sqlite",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let database = Database::connect(&DatabaseConfig::sqlite(&path).unwrap())
        .await
        .unwrap();
    database.run_migrations().await.unwrap();
    let account = database
        .sync_accounts(&[AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.test".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "alice".to_string(),
            },
            auth_reference: "WORK_PASSWORD".to_string(),
            ..Default::default()
        }])
        .await
        .unwrap()[0]
        .id;
    let mailbox = database
        .upsert_mailbox(
            AccountId::new(account as u64),
            &RemoteMailbox {
                remote_name: "INBOX".to_string(),
                delimiter: Some("/".to_string()),
                attributes: Default::default(),
                uidvalidity: Some(1),
                uidnext: Some(10),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();
    (database, path, AccountId::new(account as u64), mailbox.id)
}

#[tokio::test]
async fn queued_operation_survives_database_reopen() {
    let (database, path, account, mailbox) = database().await;
    let id = database
        .enqueue_mailbox_operation(
            account,
            mailbox,
            None,
            "set_flags",
            &json!({
                "uid": 3,
                "mode": "add",
                "flags": Flags { seen: true, ..Flags::default() },
                "base_flags": Flags::default(),
            }),
        )
        .await
        .unwrap();
    database.close().await.unwrap();

    let reopened = Database::connect(&DatabaseConfig::sqlite(&path).unwrap())
        .await
        .unwrap();
    let pending = reopened.pending_mailbox_operations(account).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, id);
    assert_eq!(pending[0].operation_type, "set_flags");
    assert_eq!(pending[0].status, "pending");
    assert_eq!(pending[0].data["uid"], 3);
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn conflict_and_retry_states_are_persistent() {
    let (database, path, account, mailbox) = database().await;
    let conflict = database
        .enqueue_mailbox_operation(
            account,
            mailbox,
            None,
            "set_flags",
            &json!({"uid": 1, "mode": "add", "flags": {}}),
        )
        .await
        .unwrap();
    let retry = database
        .enqueue_mailbox_operation(account, mailbox, None, "expunge", &json!({"uids": [1]}))
        .await
        .unwrap();
    database
        .conflict_mailbox_operation(conflict, "upstream changed")
        .await
        .unwrap();
    database
        .retry_mailbox_operation(retry, "connection reset")
        .await
        .unwrap();

    let pending = database.pending_mailbox_operations(account).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, retry);
    assert_eq!(pending[0].status, "retry");
    assert_eq!(pending[0].retry_count, 1);
    assert!(pending[0]
        .last_error
        .as_deref()
        .unwrap()
        .contains("connection reset"));
    database.close().await.unwrap();

    let reopened = Database::connect(&DatabaseConfig::sqlite(&path).unwrap())
        .await
        .unwrap();
    let pending = reopened.pending_mailbox_operations(account).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].status, "retry");
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn pending_flag_uids_exclude_other_operations() {
    let (database, _path, account, mailbox) = database().await;
    database
        .enqueue_mailbox_operation(
            account,
            mailbox,
            None,
            "set_flags",
            &json!({"uid": 3, "mode": "add", "flags": {}}),
        )
        .await
        .unwrap();
    database
        .enqueue_mailbox_operation(account, mailbox, None, "expunge", &json!({"uids": [4]}))
        .await
        .unwrap();
    let uids = database.pending_flag_uids(mailbox).await.unwrap();
    assert_eq!(uids.into_iter().collect::<Vec<_>>(), vec![3]);
    database.close().await.unwrap();
}
