use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use imapcacheproxy::config::{AccountConfig, SecurityMode, UpstreamConfig};
use imapcacheproxy::database::{Database, DatabaseConfig};
use imapcacheproxy::mailbox::{AccountId, Envelope, Flags, MailboxAttributes, MessageId};
use imapcacheproxy::server::{bind, LocalBackend, ServerConfig, StaticAuthenticator};
use imapcacheproxy::storage::{publish_message, FilesystemMessageStore, MessageStore};
use imapcacheproxy::upstream::{RemoteMailbox, RemoteMessageMetadata};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    dir: std::path::PathBuf,
    database: Arc<Database>,
    store: Arc<dyn MessageStore>,
    account_id: AccountId,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn fixture() -> Fixture {
    let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "imapcacheproxy-real-client-{}-{}",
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
    let content = b"Subject: real client test\r\nFrom: Alice <alice@example.com>\r\n\r\nbody for real clients\r\n";
    let message = database
        .upsert_message_metadata(
            &mailbox,
            &RemoteMessageMetadata {
                uid: 1,
                flags: Flags::default(),
                internal_date: Some(1_797_292_800),
                size: content.len() as u64,
                envelope: Some(Envelope {
                    subject: Some("real client test".to_string()),
                    from: vec!["Alice <alice@example.com>".to_string()],
                    ..Envelope::default()
                }),
                headers: Some(
                    "Subject: real client test\r\nFrom: Alice <alice@example.com>\r\n\r\n"
                        .to_string(),
                ),
                mime: None,
            },
        )
        .await
        .unwrap();
    let store: Arc<dyn MessageStore> =
        Arc::new(FilesystemMessageStore::open(dir.join("messages")).unwrap());
    publish_message(
        store.as_ref(),
        database.as_ref(),
        MessageId::new(message.id.get()),
        content,
    )
    .await
    .unwrap();
    Fixture {
        dir,
        database,
        store,
        account_id,
    }
}

async fn start(fixture: &Fixture) -> imapcacheproxy::server::ServerHandle {
    let mut auth = StaticAuthenticator::new();
    auth.add_user("alice", "secret", vec![fixture.account_id])
        .unwrap();
    let backend = Arc::new(LocalBackend::new(
        Arc::clone(&fixture.database),
        Arc::clone(&fixture.store),
    ));
    bind(
        ServerConfig {
            local_addr: "127.0.0.1:0".parse().unwrap(),
            allow_external_listener: false,
            ..ServerConfig::default()
        },
        backend,
        Arc::new(auth),
    )
    .await
    .unwrap()
}

fn run_in_pty_with_input(command: &str, home: &std::path::Path, input: &str) -> String {
    let mut child = Command::new("script")
        .args([
            "-qec",
            &format!("stty rows 24 cols 80; {command}"),
            "/dev/null",
        ])
        .env("TERM", "vt100")
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn client under script");
    child
        .stdin
        .take()
        .expect("client stdin")
        .write_all(input.as_bytes())
        .expect("write client input");
    let output = child.wait_with_output().expect("wait for client");
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn run_in_pty_steps(command: &str, home: &std::path::Path, steps: &[(&str, u64)]) -> String {
    let mut child = Command::new("script")
        .args([
            "-qec",
            &format!("stty rows 24 cols 80; {command}"),
            "/dev/null",
        ])
        .env("TERM", "vt100")
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn client under script");
    {
        let mut stdin = child.stdin.take().expect("client stdin");
        for (input, delay_ms) in steps {
            std::thread::sleep(std::time::Duration::from_millis(*delay_ms));
            stdin
                .write_all(input.as_bytes())
                .expect("write client input");
            stdin.flush().expect("flush client input");
        }
    }
    let output = child.wait_with_output().expect("wait for client");
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn run_in_pty(command: &str, home: &std::path::Path) -> String {
    run_in_pty_with_input(command, home, "")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires mutt, alpine, and emacs; run explicitly"]
async fn real_clients_can_read_cached_mail() {
    let fixture = fixture().await;
    let server = start(&fixture).await;
    let home = fixture.dir.join("home");
    fs::create_dir_all(home.join("Mail")).unwrap();
    let port = server.local_addr.port();
    let authinfo = home.join(".authinfo");
    fs::write(
        &authinfo,
        format!("machine 127.0.0.1 port {port} login alice password secret\n"),
    )
    .unwrap();
    fs::set_permissions(&authinfo, fs::Permissions::from_mode(0o600)).unwrap();

    let mutt = format!(
        "timeout 5 mutt -n -F /dev/null -f imap://127.0.0.1:{port}/work/INBOX \
         -e 'set imap_user=alice' -e 'set imap_pass=secret' \
         -e 'set ssl_starttls=no' -e 'set ssl_force_tls=no' \
         -e 'set spoolfile=/dev/null' -e 'push <display-message><quit>'"
    );
    eprintln!("running mutt");
    let mutt_output = run_in_pty(&mutt, &home);
    eprintln!("mutt done");
    assert!(
        mutt_output.contains("real client test"),
        "mutt output: {mutt_output}"
    );

    let pinerc = fixture.dir.join("pinerc");
    fs::write(
        &pinerc,
        format!(
            "inbox-path={{127.0.0.1:{port}/notls/user=alice}}work/INBOX\n\
             folder-collections=\"Local\" {{127.0.0.1:{port}/notls/user=alice}}[]\n"
        ),
    )
    .unwrap();
    let alpine = format!("timeout 10 alpine -p {} -i", pinerc.display());
    eprintln!("running alpine");
    let alpine_output = run_in_pty_steps(
        &alpine,
        &home,
        &[("E", 1500), ("secret\n", 2500), ("n", 2000)],
    );
    eprintln!("alpine done");
    assert!(
        alpine_output.contains("real client test"),
        "alpine output: {alpine_output}"
    );

    fs::write(home.join(".newsrc"), "nnimap+local:work/INBOX:\n").unwrap();
    let gnus_script = fixture.dir.join("gnus.el");
    fs::write(
        &gnus_script,
        format!(
            r#"(require 'gnus)
(require 'nnimap)
(require 'nsm)
(advice-add 'nsm-query :override (lambda (&rest _) t))
(setq auth-sources (list "~/.authinfo")
      nnimap-user "alice"
      nnimap-authenticator 'login
      nntp-server-buffer (get-buffer-create " *nntp*"))
(let* ((server "local")
       (defs '((nnimap-address "127.0.0.1")
               (nnimap-server-port {port})
               (nnimap-stream network)
               (nnimap-user "alice")
               (nnimap-authenticator login))))
  (princ (format "OPEN=%S\n" (nnimap-open-server server defs)))
  (princ (format "GROUP=%S\n" (nnimap-request-group "work/INBOX" server)))
  (princ (format "HEADERS=%S\n" (nnimap-retrieve-headers '(1) "work/INBOX" server)))
  (princ (format "ARTICLE=%S\n" (nnimap-request-article 1 "work/INBOX" server)))
  (with-current-buffer nntp-server-buffer
    (princ "CONTENT:\n")
    (princ (buffer-string)))
  (nnimap-close-server server))
"#
        ),
    )
    .unwrap();
    let emacs = format!("timeout 15 emacs -Q --batch -l {}", gnus_script.display());
    eprintln!("running emacs");
    let emacs_output = run_in_pty(&emacs, &home);
    eprintln!("emacs done");
    assert!(
        emacs_output.contains("real client test"),
        "emacs output: {emacs_output}"
    );
}
