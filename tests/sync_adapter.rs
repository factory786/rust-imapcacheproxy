use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use imapcacheproxy::config::{AccountConfig, SecurityMode, SyncToken, UpstreamConfig};
use imapcacheproxy::database::{Database, DatabaseConfig};
use imapcacheproxy::internal::imap_sync::{bind, SyncServerConfig};
use imapcacheproxy::mailbox::{AccountId, Flags, MailboxId, MessageId};
use imapcacheproxy::service::MailboxService;
use imapcacheproxy::storage::{FilesystemMessageStore, MessageStore};
use imapcacheproxy::upstream::{RemoteMailbox, RemoteMessageMetadata};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::TcpStream;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestEnv {
    dir: PathBuf,
    service: Arc<MailboxService>,
    database: Arc<Database>,
    account: AccountId,
    mailbox: MailboxId,
    message: MessageId,
    server: imapcacheproxy::internal::imap_sync::SyncServerHandle,
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn setup() -> TestEnv {
    let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "imapcacheproxy-sync-adapter-{}-{}",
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
    let server = bind(
        SyncServerConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            token: SyncToken::new("test-sync-token").unwrap(),
            max_literal_bytes: 1024 * 1024,
        },
        Arc::clone(&service),
    )
    .await
    .unwrap();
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
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Client {
    async fn connect(addr: std::net::SocketAddr) -> Self {
        let stream = TcpStream::connect(addr).await.unwrap();
        let (read, write) = stream.into_split();
        Self {
            reader: BufReader::new(read),
            writer: write,
        }
    }

    async fn command(&mut self, line: &str) -> Vec<String> {
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.write_all(b"\r\n").await.unwrap();
        self.writer.flush().await.unwrap();
        self.read_until_tagged(tag_of(line)).await
    }

    async fn read_until_tagged(&mut self, tag: &str) -> Vec<String> {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            let read = self.reader.read_line(&mut line).await.unwrap();
            assert!(read > 0, "connection closed before {tag}");
            let line = line.trim_end_matches(['\r', '\n']).to_string();
            let done = line.starts_with(&format!("{tag} "));
            lines.push(line);
            if done {
                return lines;
            }
        }
    }

    async fn literal(&mut self, tag: &str, content: &[u8]) -> Vec<String> {
        self.writer.write_all(content).await.unwrap();
        self.writer.write_all(b"\r\n").await.unwrap();
        self.writer.flush().await.unwrap();
        self.read_until_tagged(tag).await
    }

    async fn content_get(&mut self, tag: &str, message: u64) -> Vec<u8> {
        self.writer
            .write_all(format!("{tag} XSYNC CONTENT-GET {message}\r\n").as_bytes())
            .await
            .unwrap();
        self.writer.flush().await.unwrap();
        let mut header = String::new();
        self.reader.read_line(&mut header).await.unwrap();
        assert!(header.starts_with("* XSYNC CONTENT {"), "{header}");
        let length: usize = header
            .trim()
            .trim_start_matches("* XSYNC CONTENT {")
            .trim_end_matches('}')
            .parse()
            .unwrap();
        let mut body = vec![0u8; length];
        self.reader.read_exact(&mut body).await.unwrap();
        let mut terminator = [0u8; 2];
        self.reader.read_exact(&mut terminator).await.unwrap();
        let lines = self.read_until_tagged(tag).await;
        assert!(lines.last().unwrap().contains("OK"));
        body
    }
}

fn tag_of(line: &str) -> &str {
    line.split_whitespace().next().unwrap()
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn request(tag: &str, value: Value) -> String {
    format!("{tag} XSYNC REQUEST {}", quote(&value.to_string()))
}

fn request_with_id(tag: &str, request_id: &str, mut value: Value) -> String {
    value.as_object_mut().unwrap().insert(
        "request_id".to_string(),
        Value::String(request_id.to_string()),
    );
    request(tag, value)
}

fn response_json(lines: &[String]) -> Value {
    let line = lines
        .iter()
        .find(|line| line.starts_with("* XSYNC RESPONSE "))
        .expect("response line");
    serde_json::from_str(line.trim_start_matches("* XSYNC RESPONSE ")).unwrap()
}

#[tokio::test]
async fn adapter_requires_its_own_token_and_exposes_the_contract() {
    let env = setup().await;
    let mut client = Client::connect(env.server.local_addr).await;

    let lines = client.command("a1 CAPABILITY").await;
    assert!(lines.iter().any(|line| line.contains("X-IMAPCACHE-SYNC=1")));

    let lines = client
        .command(&request("a2", json!({"op": "version"})))
        .await;
    assert!(lines.last().unwrap().contains("NO [AUTHENTICATION]"));

    let lines = client.command("a3 AUTHENTICATE XSYNC \"wrong\"").await;
    assert!(lines.last().unwrap().contains("NO [AUTHENTICATION]"));

    let lines = client
        .command("a4 AUTHENTICATE XSYNC \"test-sync-token\"")
        .await;
    assert!(lines.last().unwrap().contains("OK"));

    let lines = client
        .command(&request("a5", json!({"op": "version"})))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["kind"], "version");
    assert_eq!(response["version"], 1);

    let lines = client
        .command(&request("a6", json!({"op": "accounts"})))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["accounts"][0]["name"], "work");

    let lines = client
        .command(&request(
            "a7",
            json!({"op": "mailboxes", "account": env.account.get()}),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["mailboxes"][0]["remote_name"], "INBOX");

    let lines = client
        .command(&request(
            "a8",
            json!({
                "op": "flags-apply",
                "mailbox": env.mailbox.get(),
                "uidvalidity": 7,
                "uid": 1,
                "flags": {"seen": true}
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["kind"], "flags-applied");
    assert_eq!(response["changed"], true);
    assert!(env
        .service
        .pending_mailbox_operations(env.account)
        .await
        .unwrap()
        .is_empty());

    let lines = client
        .command(&request(
            "a9",
            json!({
                "op": "message-upsert",
                "mailbox": env.mailbox.get(),
                "message": {
                    "uid": 2,
                    "flags": {"seen": false},
                    "internal_date": 2,
                    "size": 3,
                    "headers": "Subject: two\r\n\r\n"
                }
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["kind"], "message");
    assert_eq!(response["message"]["uid"], 2);

    let lines = client
        .command(&request(
            "a10",
            json!({
                "op": "cursor-set",
                "mailbox": env.mailbox.get(),
                "cursor": {"last_uid_checked": 2, "highest_modseq": 9},
                "status": "idle"
            }),
        ))
        .await;
    assert!(lines.last().unwrap().contains("OK"));
    let lines = client
        .command(&request(
            "a11",
            json!({"op": "cursor", "mailbox": env.mailbox.get()}),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["checkpoint"]["cursor"]["last_uid_checked"], 2);

    let lines = client
        .command(&request_with_id(
            "a11a",
            "cursor-idempotent",
            json!({
                "op": "cursor-set",
                "mailbox": env.mailbox.get(),
                "cursor": {"last_uid_checked": 5}
            }),
        ))
        .await;
    assert!(lines.last().unwrap().contains("OK"));
    let lines = client
        .command(&request_with_id(
            "a11b",
            "cursor-idempotent",
            json!({
                "op": "cursor-set",
                "mailbox": env.mailbox.get(),
                "cursor": {"last_uid_checked": 6}
            }),
        ))
        .await;
    assert!(lines.last().unwrap().contains("OK"));
    let lines = client
        .command(&request(
            "a11c",
            json!({"op": "cursor", "mailbox": env.mailbox.get()}),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["checkpoint"]["cursor"]["last_uid_checked"], 5);

    let content = b"Subject: test\r\n\r\nbody";
    let tag = "a12";
    let command = format!(
        "{tag} XSYNC CONTENT-PUT {} \"put-1\" {{{}}}",
        env.message.get(),
        content.len()
    );
    client.writer.write_all(command.as_bytes()).await.unwrap();
    client.writer.write_all(b"\r\n").await.unwrap();
    client.writer.flush().await.unwrap();
    let mut ready = String::new();
    client.reader.read_line(&mut ready).await.unwrap();
    assert!(ready.starts_with('+'));
    let lines = client.literal(tag, content).await;
    assert!(lines.last().unwrap().contains("OK"));

    let body = client.content_get("a13", env.message.get()).await;
    assert_eq!(body, content);

    let tag = "a14";
    let command = format!(
        "{tag} XSYNC CONTENT-PUT {} \"put-1\" {{{}}}",
        env.message.get(),
        b"other".len()
    );
    client.writer.write_all(command.as_bytes()).await.unwrap();
    client.writer.write_all(b"\r\n").await.unwrap();
    client.writer.flush().await.unwrap();
    let mut ready = String::new();
    client.reader.read_line(&mut ready).await.unwrap();
    let lines = client.literal(tag, b"other").await;
    assert!(lines.last().unwrap().contains("OK"));
    let stored = env.service.find_message_by_id(env.message).await.unwrap();
    assert_eq!(env.service.load_content(&stored).unwrap().unwrap(), content);

    let batch = json!([
        {"op": "version"},
        {"op": "cursor", "mailbox": env.mailbox.get()}
    ]);
    let lines = client
        .command(&format!("a15 XSYNC BATCH {}", quote(&batch.to_string())))
        .await;
    let line = lines
        .iter()
        .find(|line| line.starts_with("* XSYNC RESPONSES "))
        .unwrap();
    let outcomes: Value =
        serde_json::from_str(line.trim_start_matches("* XSYNC RESPONSES ")).unwrap();
    assert_eq!(outcomes[0]["result"], "ok");
    assert_eq!(outcomes[0]["response"]["kind"], "version");
    assert_eq!(outcomes[1]["result"], "ok");

    env.database.close().await.unwrap();
}

#[tokio::test]
async fn adapter_drives_body_and_operation_queues() {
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
    let mut client = Client::connect(env.server.local_addr).await;
    let lines = client
        .command("b1 AUTHENTICATE XSYNC \"test-sync-token\"")
        .await;
    assert!(lines.last().unwrap().contains("OK"));

    let lines = client
        .command(&request(
            "b2",
            json!({"op": "body-pending", "account": env.account.get()}),
        ))
        .await;
    let response = response_json(&lines);
    let download_id = response["downloads"][0]["id"].as_i64().unwrap();
    assert_eq!(response["downloads"][0]["message"], env.message.get());

    let lines = client
        .command(&request(
            "b3",
            json!({"op": "body-complete", "id": download_id}),
        ))
        .await;
    assert!(lines.last().unwrap().contains("OK"));
    assert!(env
        .service
        .pending_body_downloads(env.account)
        .await
        .unwrap()
        .is_empty());

    let lines = client
        .command(&request(
            "b4",
            json!({"op": "ops-pending", "account": env.account.get()}),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["operations"][0]["id"], operation);
    assert_eq!(response["operations"][0]["operation_type"], "set_flags");

    let lines = client
        .command(&request(
            "b5",
            json!({"op": "ops-complete", "id": operation}),
        ))
        .await;
    assert!(lines.last().unwrap().contains("OK"));
    assert!(env
        .service
        .pending_mailbox_operations(env.account)
        .await
        .unwrap()
        .is_empty());

    let lines = client
        .command(&request(
            "b6",
            json!({
                "op": "message-upsert",
                "mailbox": 999_999,
                "message": {"uid": 1, "size": 1}
            }),
        ))
        .await;
    assert!(lines.last().unwrap().contains("NO [NOTFOUND]"));

    let lines = client
        .command(&request(
            "b7",
            json!({
                "op": "message-delete",
                "mailbox": env.mailbox.get(),
                "uidvalidity": 7,
                "uid": 1
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["kind"], "deleted");
    assert_eq!(response["message"]["uid"], 1);

    env.database.close().await.unwrap();
}

#[tokio::test]
async fn adapter_exposes_durable_ordered_event_log() {
    let env = setup().await;
    let mut client = Client::connect(env.server.local_addr).await;
    let lines = client
        .command("e0 AUTHENTICATE XSYNC \"test-sync-token\"")
        .await;
    assert!(lines.last().unwrap().contains("OK"));
    let mut events = Vec::new();
    for index in 1..=3 {
        let lines = client
            .command(&request(
                &format!("e{index}"),
                json!({
                    "op": "event-append",
                    "account": env.account.get(),
                    "mailbox": env.mailbox.get(),
                    "event_type": "message.flags",
                    "payload": {"uid": index}
                }),
            ))
            .await;
        let response = response_json(&lines);
        assert_eq!(response["kind"], "event");
        assert_eq!(response["event"]["sequence"], index);
        events.push(response["event"]["id"].as_i64().unwrap());
    }

    let lines = client
        .command(&request(
            "e10",
            json!({
                "op": "events-read",
                "consumer": "worker-a",
                "mailbox": env.mailbox.get(),
                "limit": 10
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["kind"], "events");
    assert_eq!(response["checkpoint"], 0);
    assert_eq!(response["events"].as_array().unwrap().len(), 3);
    assert_eq!(response["events"][0]["payload"]["uid"], 1);

    let lines = client
        .command(&request(
            "e11",
            json!({
                "op": "events-read",
                "consumer": "worker-a",
                "mailbox": env.mailbox.get(),
                "limit": 10
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["events"].as_array().unwrap().len(), 3);

    let lines = client
        .command(&request(
            "e12",
            json!({
                "op": "event-ack",
                "consumer": "worker-a",
                "event": events[1]
            }),
        ))
        .await;
    assert!(lines.last().unwrap().contains("NO [CONFLICT]"));

    let lines = client
        .command(&request(
            "e13",
            json!({
                "op": "event-ack",
                "consumer": "worker-a",
                "event": events[0]
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["kind"], "event-ack");
    assert_eq!(response["sequence"], 1);

    let lines = client
        .command(&request(
            "e14",
            json!({
                "op": "event-ack",
                "consumer": "worker-a",
                "event": events[0]
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["sequence"], 1);

    let lines = client
        .command(&request(
            "e15",
            json!({
                "op": "events-read",
                "consumer": "worker-a",
                "mailbox": env.mailbox.get(),
                "limit": 10
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["checkpoint"], 1);
    assert_eq!(response["events"].as_array().unwrap().len(), 2);
    assert_eq!(response["events"][0]["sequence"], 2);

    for (tag, id) in [("e16", events[1]), ("e17", events[2])] {
        let lines = client
            .command(&request(
                tag,
                json!({"op": "event-ack", "consumer": "worker-a", "event": id}),
            ))
            .await;
        assert!(lines.last().unwrap().contains("OK"));
    }
    let lines = client
        .command(&request(
            "e18",
            json!({
                "op": "events-read",
                "consumer": "worker-a",
                "mailbox": env.mailbox.get(),
                "limit": 10
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["checkpoint"], 3);
    assert!(response["events"].as_array().unwrap().is_empty());

    let lines = client
        .command(&request(
            "e19",
            json!({
                "op": "event-checkpoint-reset",
                "consumer": "worker-a",
                "mailbox": env.mailbox.get()
            }),
        ))
        .await;
    assert!(lines.last().unwrap().contains("OK"));
    let lines = client
        .command(&request(
            "e20",
            json!({
                "op": "events-read",
                "consumer": "worker-a",
                "mailbox": env.mailbox.get(),
                "limit": 10
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["checkpoint"], 0);
    assert_eq!(response["events"].as_array().unwrap().len(), 3);

    let other = env
        .service
        .upsert_mailbox(
            env.account,
            &RemoteMailbox {
                remote_name: "Other".to_string(),
                delimiter: Some("/".to_string()),
                attributes: Default::default(),
                uidvalidity: Some(8),
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();
    for index in 1..=2 {
        let lines = client
            .command(&request(
                &format!("o{index}"),
                json!({
                    "op": "event-append",
                    "account": env.account.get(),
                    "mailbox": other.id.get(),
                    "event_type": "mailbox.sync",
                    "payload": {"step": index}
                }),
            ))
            .await;
        assert_eq!(response_json(&lines)["event"]["sequence"], index);
    }
    let lines = client
        .command(&request(
            "o3",
            json!({
                "op": "events-read",
                "consumer": "worker-a",
                "mailbox": other.id.get(),
                "limit": 10
            }),
        ))
        .await;
    let response = response_json(&lines);
    assert_eq!(response["events"].as_array().unwrap().len(), 2);
    assert_eq!(response["events"][0]["sequence"], 1);
    assert_eq!(response["events"][1]["sequence"], 2);

    let idempotent = env
        .service
        .upsert_mailbox(
            env.account,
            &RemoteMailbox {
                remote_name: "Idempotent".to_string(),
                delimiter: Some("/".to_string()),
                attributes: Default::default(),
                uidvalidity: Some(10),
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();
    let mut ids = Vec::new();
    for tag in ["i1", "i2"] {
        let lines = client
            .command(&request_with_id(
                tag,
                "event-append-idempotent",
                json!({
                    "op": "event-append",
                    "account": env.account.get(),
                    "mailbox": idempotent.id.get(),
                    "event_type": "message.flags",
                    "payload": {"uid": 1}
                }),
            ))
            .await;
        ids.push(response_json(&lines)["event"]["id"].as_i64().unwrap());
    }
    assert_eq!(ids[0], ids[1]);
    let lines = client
        .command(&request(
            "i3",
            json!({
                "op": "events-read",
                "consumer": "worker-a",
                "mailbox": idempotent.id.get(),
                "limit": 10
            }),
        ))
        .await;
    assert_eq!(response_json(&lines)["events"].as_array().unwrap().len(), 1);

    let concurrent = env
        .service
        .upsert_mailbox(
            env.account,
            &RemoteMailbox {
                remote_name: "Concurrent".to_string(),
                delimiter: Some("/".to_string()),
                attributes: Default::default(),
                uidvalidity: Some(9),
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();
    let account = env.account;
    let mailbox = concurrent.id;
    let mut tasks = Vec::new();
    for index in 0..10 {
        let service = Arc::clone(&env.service);
        tasks.push(tokio::spawn(async move {
            service
                .append_sync_event(account, mailbox, "message.flags", &json!({"uid": index}))
                .await
                .unwrap()
                .sequence
        }));
    }
    let mut sequences = Vec::new();
    for task in tasks {
        sequences.push(task.await.unwrap());
    }
    sequences.sort_unstable();
    assert_eq!(sequences, (1..=10).collect::<Vec<_>>());

    assert!(env
        .service
        .pending_mailbox_operations(env.account)
        .await
        .unwrap()
        .is_empty());

    env.database.close().await.unwrap();
}
