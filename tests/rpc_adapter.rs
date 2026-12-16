#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use imapcacheproxy::config::{AccountConfig, SecurityMode, SyncToken, UpstreamConfig};
use imapcacheproxy::database::{Database, DatabaseConfig};
use imapcacheproxy::internal::rpc::{bind, RpcServerConfig};
use imapcacheproxy::mailbox::{AccountId, Flags, MailboxId, MessageId};
use imapcacheproxy::service::MailboxService;
use imapcacheproxy::storage::{FilesystemMessageStore, MessageStore};
use imapcacheproxy::upstream::{RemoteMailbox, RemoteMessageMetadata};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const JSON: u8 = 0;
const BINARY: u8 = 1;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestEnv {
    dir: PathBuf,
    service: Arc<MailboxService>,
    database: Arc<Database>,
    account: AccountId,
    mailbox: MailboxId,
    message: MessageId,
    server: imapcacheproxy::internal::rpc::RpcServerHandle,
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn setup() -> TestEnv {
    let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "imapcacheproxy-rpc-adapter-{}-{}",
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
                host: "imap.example.test".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "alice".to_string(),
            },
            auth_reference: "WORK_PASSWORD".to_string(),
            ..AccountConfig::default()
        }])
        .await
        .unwrap();
    let account = AccountId::new(stored[0].id as u64);
    let store: Arc<dyn MessageStore> =
        Arc::new(FilesystemMessageStore::open(dir.join("content")).unwrap());
    let service = Arc::new(MailboxService::new(Arc::clone(&database), store));
    let mailbox = service
        .upsert_mailbox(
            account,
            &RemoteMailbox {
                remote_name: "INBOX".to_string(),
                delimiter: Some("/".to_string()),
                attributes: Default::default(),
                uidvalidity: Some(7),
                uidnext: Some(10),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();
    let message = service
        .upsert_message_metadata(
            &mailbox,
            &RemoteMessageMetadata {
                uid: 1,
                flags: Flags::default(),
                internal_date: Some(1),
                size: 4,
                envelope: None,
                headers: Some("Subject: test\r\n\r\n".to_string()),
                mime: None,
            },
        )
        .await
        .unwrap();
    let socket_path = dir.join("sync.sock");
    let server = bind(
        RpcServerConfig {
            socket_path,
            token: SyncToken::new("rpc-token").unwrap(),
            max_frame_bytes: 1024 * 1024,
        },
        Arc::clone(&service),
    )
    .await
    .unwrap();
    let mode = fs::metadata(&server.socket_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    TestEnv {
        dir,
        service,
        database,
        account,
        mailbox: mailbox.id,
        message: message.id,
        server,
    }
}

struct Client {
    reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: tokio::net::unix::OwnedWriteHalf,
}

impl Client {
    async fn connect(env: &TestEnv) -> Self {
        let stream = UnixStream::connect(&env.server.socket_path).await.unwrap();
        let (read, write) = stream.into_split();
        Self {
            reader: BufReader::new(read),
            writer: write,
        }
    }

    async fn hello(&mut self, token: &str, version: u32) -> Value {
        self.write_json(&json!({"version": version, "token": token}))
            .await;
        self.read_json().await
    }

    async fn call(&mut self, call: Value) -> Value {
        self.write_json(&call).await;
        self.read_json().await
    }

    async fn content_put(&mut self, message: u64, request_id: &str, content: &[u8]) -> Value {
        self.write_json(&json!({
            "op": "content-put",
            "message": message,
            "request_id": request_id,
            "length": content.len()
        }))
        .await;
        self.write_frame(BINARY, content).await;
        self.read_json().await
    }

    async fn content_get(&mut self, message: u64) -> Vec<u8> {
        let response = self
            .call(json!({"op": "content-get", "message": message}))
            .await;
        assert_eq!(response["op"], "content");
        let length = response["length"].as_u64().unwrap() as usize;
        let (kind, content) = self.read_frame().await;
        assert_eq!(kind, BINARY);
        assert_eq!(content.len(), length);
        content
    }

    async fn write_json(&mut self, value: &Value) {
        self.write_frame(JSON, &serde_json::to_vec(value).unwrap())
            .await;
    }

    async fn write_frame(&mut self, kind: u8, payload: &[u8]) {
        self.writer.write_all(&[kind]).await.unwrap();
        self.writer
            .write_all(&(payload.len() as u32).to_be_bytes())
            .await
            .unwrap();
        self.writer.write_all(payload).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    async fn read_json(&mut self) -> Value {
        let (kind, payload) = self.read_frame().await;
        assert_eq!(kind, JSON);
        serde_json::from_slice(&payload).unwrap()
    }

    async fn read_frame(&mut self) -> (u8, Vec<u8>) {
        let mut header = [0u8; 5];
        self.reader.read_exact(&mut header).await.unwrap();
        let length = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        let mut payload = vec![0u8; length];
        self.reader.read_exact(&mut payload).await.unwrap();
        (header[0], payload)
    }
}

fn request(op: Value) -> Value {
    json!({"op": "request", "envelope": op})
}

#[tokio::test]
async fn rpc_adapter_negotiates_and_exposes_the_contract() {
    let env = setup().await;

    let mut client = Client::connect(&env).await;
    let response = client.hello("wrong", 1).await;
    assert_eq!(response["op"], "error");
    assert_eq!(response["kind"], "authentication");

    let mut client = Client::connect(&env).await;
    let response = client.hello("rpc-token", 99).await;
    assert_eq!(response["op"], "error");
    assert_eq!(response["kind"], "invalid");

    let mut client = Client::connect(&env).await;
    let response = client.hello("rpc-token", 1).await;
    assert_eq!(response["version"], 1);
    assert_eq!(response["capability"], "X-IMAPCACHE-SYNC");

    let response = client.call(request(json!({"op": "version"}))).await;
    assert_eq!(response["op"], "outcome");
    assert_eq!(response["outcome"]["result"], "ok");
    assert_eq!(response["outcome"]["response"]["kind"], "version");

    let response = client.call(request(json!({"op": "accounts"}))).await;
    assert_eq!(
        response["outcome"]["response"]["accounts"][0]["name"],
        "work"
    );

    let response = client
        .call(request(json!({
            "op": "flags-apply",
            "mailbox": env.mailbox.get(),
            "uidvalidity": 7,
            "uid": 1,
            "flags": {"seen": true}
        })))
        .await;
    assert_eq!(response["outcome"]["response"]["kind"], "flags-applied");
    assert!(env
        .service
        .pending_mailbox_operations(env.account)
        .await
        .unwrap()
        .is_empty());

    let response = client
        .call(json!({
            "op": "batch",
            "envelopes": [
                {"op": "version"},
                {"op": "cursor", "mailbox": env.mailbox.get()}
            ]
        }))
        .await;
    assert_eq!(response["op"], "outcomes");
    assert_eq!(response["outcomes"][0]["result"], "ok");
    assert_eq!(response["outcomes"][1]["result"], "ok");

    let content = b"Subject: rpc\r\n\r\nbody";
    let response = client
        .content_put(env.message.get(), "rpc-put-1", content)
        .await;
    assert_eq!(response["outcome"]["result"], "ok");
    assert_eq!(client.content_get(env.message.get()).await, content);

    let response = client
        .content_put(env.message.get(), "rpc-put-1", b"other")
        .await;
    assert_eq!(response["outcome"]["result"], "ok");
    let stored = env.service.find_message_by_id(env.message).await.unwrap();
    assert_eq!(env.service.load_content(&stored).unwrap().unwrap(), content);

    let response = client.call(json!({"op": "ping"})).await;
    assert_eq!(response["op"], "pong");

    let response = client
        .call(request(json!({
            "op": "message-upsert",
            "mailbox": 999_999,
            "message": {"uid": 1, "size": 1}
        })))
        .await;
    assert_eq!(response["outcome"]["result"], "error");
    assert_eq!(response["outcome"]["kind"], "not-found");

    env.database.close().await.unwrap();
}

#[tokio::test]
async fn rpc_adapter_drives_body_and_operation_queues() {
    let env = setup().await;
    assert!(env
        .service
        .enqueue_body_download(env.account, env.mailbox, env.message)
        .await
        .unwrap());
    let operation = env
        .service
        .enqueue_mailbox_operation(
            env.account,
            env.mailbox,
            Some(env.message),
            "set_flags",
            &json!({"uids": [1]}),
        )
        .await
        .unwrap();
    let mut client = Client::connect(&env).await;
    let response = client.hello("rpc-token", 1).await;
    assert_eq!(response["version"], 1);

    let response = client
        .call(request(
            json!({"op": "body-pending", "account": env.account.get()}),
        ))
        .await;
    let download_id = response["outcome"]["response"]["downloads"][0]["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        response["outcome"]["response"]["downloads"][0]["message"],
        env.message.get()
    );

    let response = client
        .call(request(json!({"op": "body-complete", "id": download_id})))
        .await;
    assert_eq!(response["outcome"]["result"], "ok");
    assert!(env
        .service
        .pending_body_downloads(env.account)
        .await
        .unwrap()
        .is_empty());

    let response = client
        .call(request(
            json!({"op": "ops-pending", "account": env.account.get()}),
        ))
        .await;
    assert_eq!(
        response["outcome"]["response"]["operations"][0]["id"],
        operation
    );

    let response = client
        .call(request(json!({"op": "ops-complete", "id": operation})))
        .await;
    assert_eq!(response["outcome"]["result"], "ok");
    assert!(env
        .service
        .pending_mailbox_operations(env.account)
        .await
        .unwrap()
        .is_empty());

    env.database.close().await.unwrap();
}

#[tokio::test]
async fn rpc_adapter_exposes_the_durable_event_log() {
    let env = setup().await;
    let mut client = Client::connect(&env).await;
    let response = client.hello("rpc-token", 1).await;
    assert_eq!(response["version"], 1);

    let mut ids = Vec::new();
    for index in 1..=2 {
        let response = client
            .call(request(json!({
                "op": "event-append",
                "account": env.account.get(),
                "mailbox": env.mailbox.get(),
                "event_type": "message.flags",
                "payload": {"uid": index}
            })))
            .await;
        let event = &response["outcome"]["response"]["event"];
        assert_eq!(event["sequence"], index);
        ids.push(event["id"].as_i64().unwrap());
    }

    let response = client
        .call(request(json!({
            "op": "events-read",
            "consumer": "worker-rpc",
            "mailbox": env.mailbox.get(),
            "limit": 10
        })))
        .await;
    let events = response["outcome"]["response"]["events"]
        .as_array()
        .unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(response["outcome"]["response"]["checkpoint"], 0);

    let response = client
        .call(request(json!({
            "op": "event-ack",
            "consumer": "worker-rpc",
            "event": ids[1]
        })))
        .await;
    assert_eq!(response["outcome"]["result"], "error");
    assert_eq!(response["outcome"]["kind"], "conflict");

    let response = client
        .call(request(json!({
            "op": "event-ack",
            "consumer": "worker-rpc",
            "event": ids[0]
        })))
        .await;
    assert_eq!(response["outcome"]["response"]["sequence"], 1);

    let response = client
        .call(request(json!({
            "op": "events-read",
            "consumer": "worker-rpc",
            "mailbox": env.mailbox.get(),
            "limit": 10
        })))
        .await;
    assert_eq!(
        response["outcome"]["response"]["events"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(response["outcome"]["response"]["checkpoint"], 1);

    let response = client
        .call(request(json!({
            "op": "event-checkpoint-reset",
            "consumer": "worker-rpc",
            "mailbox": env.mailbox.get()
        })))
        .await;
    assert_eq!(response["outcome"]["result"], "ok");

    let response = client
        .call(request(json!({
            "op": "events-read",
            "consumer": "worker-rpc",
            "mailbox": env.mailbox.get(),
            "limit": 10
        })))
        .await;
    assert_eq!(
        response["outcome"]["response"]["events"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(env
        .service
        .pending_mailbox_operations(env.account)
        .await
        .unwrap()
        .is_empty());

    env.database.close().await.unwrap();
}
