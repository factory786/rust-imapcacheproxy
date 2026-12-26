#![cfg(unix)]

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new(_name: &str) -> Self {
        // Unix socket paths are limited to 107 bytes. Keep the test directory
        // short even when TMPDIR is a long Guix build directory.
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("imc-cp-{}-{nonce}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_imapcacheproxy")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(binary())
        .args(args)
        .env("IMAPCACHEPROXY_LOCAL_USER", "local")
        .env("IMAPCACHEPROXY_LOCAL_PASSWORD", "secret")
        .output()
        .unwrap()
}

fn wait_for_socket(path: &std::path::Path, child: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if path.exists() {
            return;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("server exited before control socket was ready: {status}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("control socket did not appear");
}

#[test]
fn startup_reports_auth_command_without_prompting() {
    let dir = TestDir::new("startup-auth");
    let database = dir.0.join("metadata.db");
    let storage = dir.0.join("messages");
    let socket = dir.0.join("control.sock");
    let database_arg = database.to_string_lossy().to_string();
    let storage_arg = storage.to_string_lossy().to_string();
    let socket_arg = socket.to_string_lossy().to_string();

    let added = run(&[
        "account",
        "add",
        "office",
        "--host",
        "imap.example.com",
        "--username",
        "alice@example.com",
        "--auth",
        "later",
        "--database-path",
        &database_arg,
        "--storage-path",
        &storage_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(added.status.success(), "{added:?}");

    let mut child = Command::new(binary())
        .args([
            "server",
            "run",
            "--database-path",
            &database_arg,
            "--storage-path",
            &storage_arg,
            "--local-addr",
            "127.0.0.1:0",
            "--control-socket",
            &socket_arg,
        ])
        .env("IMAPCACHEPROXY_LOCAL_USER", "local")
        .env("IMAPCACHEPROXY_LOCAL_PASSWORD", "secret")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_socket(&socket, &mut child);
    child.kill().unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("authentication required for:"), "{stdout}");
    assert!(
        stderr.contains("authentication required for office"),
        "{stderr}"
    );
    assert!(
        stdout.contains("office: imapcacheproxy auth start office --secret-prompt"),
        "{stdout}"
    );
    assert!(!stdout.contains("Upstream password for"), "{stdout}");
}

#[test]
fn account_auth_prompt_policy_is_configurable() {
    let dir = TestDir::new("auth-prompt-policy");
    let database = dir.0.join("metadata.db");
    let storage = dir.0.join("messages");
    let socket = dir.0.join("control.sock");
    let database_arg = database.to_string_lossy().to_string();
    let storage_arg = storage.to_string_lossy().to_string();
    let socket_arg = socket.to_string_lossy().to_string();

    let added = run(&[
        "account",
        "add",
        "office",
        "--host",
        "imap.example.com",
        "--username",
        "alice@example.com",
        "--auth-prompt",
        "notify",
        "--database-path",
        &database_arg,
        "--storage-path",
        &storage_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(added.status.success(), "{added:?}");

    let shown = run(&[
        "account",
        "show",
        "office",
        "--json",
        "--database-path",
        &database_arg,
        "--storage-path",
        &storage_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(shown.status.success(), "{shown:?}");
    let json = String::from_utf8_lossy(&shown.stdout);
    assert!(json.contains("\"auth_prompt\":\"notify\""), "{json}");

    let updated = run(&[
        "account",
        "auth-prompt",
        "office",
        "--mode",
        "silent",
        "--database-path",
        &database_arg,
        "--storage-path",
        &storage_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(updated.status.success(), "{updated:?}");

    let shown = run(&[
        "account",
        "show",
        "office",
        "--json",
        "--database-path",
        &database_arg,
        "--storage-path",
        &storage_arg,
        "--control-socket",
        &socket_arg,
    ]);
    let json = String::from_utf8_lossy(&shown.stdout);
    assert!(json.contains("\"auth_prompt\":\"silent\""), "{json}");
}

#[test]
fn server_starts_with_zero_accounts_and_accepts_runtime_changes() {
    let dir = TestDir::new("runtime");
    let database = dir.0.join("metadata.db");
    let storage = dir.0.join("messages");
    let socket = dir.0.join("control.sock");
    let database_arg = database.to_string_lossy().to_string();
    let storage_arg = storage.to_string_lossy().to_string();
    let socket_arg = socket.to_string_lossy().to_string();

    let mut child = Command::new(binary())
        .args([
            "server",
            "run",
            "--database-path",
            &database_arg,
            "--storage-path",
            &storage_arg,
            "--local-addr",
            "127.0.0.1:0",
            "--control-socket",
            &socket_arg,
        ])
        .env("IMAPCACHEPROXY_LOCAL_USER", "local")
        .env("IMAPCACHEPROXY_LOCAL_PASSWORD", "secret")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for_socket(&socket, &mut child);

    let status = run(&[
        "server",
        "status",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    assert!(status.status.success(), "{status:?}");
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(text.contains("\"running\":true"), "{text}");
    assert!(text.contains("\"accounts\":[]"), "{text}");

    let added = run(&[
        "account",
        "add",
        "work",
        "--host",
        "imap.example.com",
        "--username",
        "alice@example.com",
        "--auth",
        "now",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(added.status.success(), "{added:?}");
    let text = String::from_utf8_lossy(&added.stdout);
    assert!(text.contains("added via running server"), "{text}");

    let status = run(&[
        "server",
        "status",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(text.contains("\"name\":\"work\""), "{text}");
    assert!(text.contains("\"lifecycle\":\"active\""), "{text}");
    let uuid = text
        .split("\"uuid\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap()
        .to_string();

    let policy = run(&[
        "policy",
        "set",
        "--account",
        "work",
        "--mailbox",
        "INBOX",
        "--download-recent-days",
        "7",
        "--yes",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(policy.status.success(), "{policy:?}");

    let export = dir.0.join("accounts.toml");
    let export_arg = export.to_string_lossy().to_string();
    let exported = run(&[
        "account",
        "export",
        "--file",
        &export_arg,
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(exported.status.success(), "{exported:?}");
    let exported_text = std::fs::read_to_string(&export).unwrap();
    assert!(exported_text.contains("version = 1"), "{exported_text}");
    assert!(exported_text.contains("name = \"work\""), "{exported_text}");
    assert!(
        exported_text.contains("download_recent_days = 7"),
        "{exported_text}"
    );
    assert!(
        !exported_text.to_lowercase().contains("password"),
        "{exported_text}"
    );
    assert!(
        !exported_text.to_lowercase().contains("secret"),
        "{exported_text}"
    );

    let disabled = run(&[
        "account",
        "disable",
        "work",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(disabled.status.success(), "{disabled:?}");

    let status = run(&[
        "server",
        "status",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(text.contains("\"lifecycle\":\"disabled\""), "{text}");

    let purged = run(&[
        "account",
        "purge",
        "work",
        "--yes",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(purged.status.success(), "{purged:?}");

    let status = run(&[
        "server",
        "status",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(text.contains("\"accounts\":[]"), "{text}");

    let imported = run(&[
        "account",
        "import",
        "--file",
        &export_arg,
        "--yes",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(imported.status.success(), "{imported:?}");
    let status = run(&[
        "server",
        "status",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(text.contains(&format!("\"uuid\":\"{uuid}\"")), "{text}");
    let shown = run(&[
        "account",
        "show",
        "work",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    let shown = String::from_utf8_lossy(&shown.stdout);
    assert!(shown.contains("\"mailboxes\":1"), "{shown}");

    let removed = run(&[
        "account",
        "remove",
        "work",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(removed.status.success(), "{removed:?}");
    let status = run(&[
        "server",
        "status",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(text.contains("\"lifecycle\":\"cached_only\""), "{text}");

    let enabled = run(&[
        "account",
        "enable",
        "work",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(enabled.status.success(), "{enabled:?}");
    let status = run(&[
        "server",
        "status",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(text.contains("\"lifecycle\":\"active\""), "{text}");

    child.kill().unwrap();
    let _ = child.wait();
}
