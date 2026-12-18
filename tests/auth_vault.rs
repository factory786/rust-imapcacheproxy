#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-auth-vault-{}-{}",
            std::process::id(),
            name
        ));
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

fn write_secret(path: &std::path::Path, value: &str) {
    std::fs::write(path, value).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(binary()).args(args).output().unwrap()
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
fn auth_cli_initializes_stores_lists_and_revokes_without_disclosure() {
    let dir = TestDir::new("lifecycle");
    let database = dir.0.join("metadata.db");
    let passphrase = dir.0.join("passphrase");
    let secret = dir.0.join("secret");
    write_secret(&passphrase, "vault-passphrase");
    write_secret(&secret, "upstream-password");
    let database_arg = database.to_string_lossy().to_string();
    let passphrase_arg = passphrase.to_string_lossy().to_string();
    let secret_arg = secret.to_string_lossy().to_string();

    let output = run(&[
        "auth",
        "init",
        "--database-path",
        &database_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "account",
        "add",
        "work",
        "--database-path",
        &database_arg,
        "--host",
        "imap.example.test",
        "--username",
        "alice@example.test",
        "--auth",
        "later",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "auth",
        "start",
        "work",
        "--database-path",
        &database_arg,
        "--method",
        "password",
        "--secret-file",
        &secret_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("upstream-password"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("upstream-password"));

    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "completed",
        "--json",
    ]);
    assert!(output.status.success());
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("\"state\":\"authenticated\""));
    assert!(listing.contains("\"has_secret\":true"));
    assert!(!listing.contains("upstream-password"));

    let import_file = dir.0.join("import.json");
    write_secret(
        &import_file,
        r#"[{"account":"work","secret_type":"password","secret":"imported-password"}]"#,
    );
    let import_arg = import_file.to_string_lossy().to_string();
    let output = run(&[
        "auth",
        "import",
        "--database-path",
        &database_arg,
        "--file",
        &import_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("imported-password"));

    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "all",
        "--json",
    ]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("\"name\":\"work\""));

    let output = run(&[
        "auth",
        "revoke",
        "work",
        "--database-path",
        &database_arg,
        "--secret-type",
        "password",
        "--vault-passphrase-file",
        &passphrase_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "pending",
        "--json",
    ]);
    assert!(output.status.success());
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("\"state\":\"pending\""));
    assert!(listing.contains("\"has_secret\":false"));
}

#[test]
fn auth_cli_rejects_writable_secret_files() {
    let dir = TestDir::new("permissions");
    let database = dir.0.join("metadata.db");
    let passphrase = dir.0.join("passphrase");
    let secret = dir.0.join("secret");
    write_secret(&passphrase, "vault-passphrase");
    std::fs::write(&secret, "upstream-password").unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o666)).unwrap();
    let database_arg = database.to_string_lossy().to_string();
    let passphrase_arg = passphrase.to_string_lossy().to_string();
    let secret_arg = secret.to_string_lossy().to_string();

    let output = run(&[
        "auth",
        "init",
        "--database-path",
        &database_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
    ]);
    assert!(output.status.success());
    let output = run(&[
        "account",
        "add",
        "work",
        "--database-path",
        &database_arg,
        "--host",
        "imap.example.test",
        "--username",
        "alice@example.test",
    ]);
    assert!(output.status.success());
    let output = run(&[
        "auth",
        "start",
        "work",
        "--database-path",
        &database_arg,
        "--secret-file",
        &secret_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
    ]);
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("upstream-password"));
}

#[test]
fn locked_server_starts_and_reports_locked_vault() {
    let dir = TestDir::new("locked-startup");
    let database = dir.0.join("metadata.db");
    let storage = dir.0.join("messages");
    let passphrase = dir.0.join("passphrase");
    let socket = dir.0.join("control.sock");
    write_secret(&passphrase, "vault-passphrase");
    let database_arg = database.to_string_lossy().to_string();
    let storage_arg = storage.to_string_lossy().to_string();
    let passphrase_arg = passphrase.to_string_lossy().to_string();
    let socket_arg = socket.to_string_lossy().to_string();

    let output = run(&[
        "auth",
        "init",
        "--database-path",
        &database_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "account",
        "add",
        "work",
        "--database-path",
        &database_arg,
        "--host",
        "imap.example.test",
        "--username",
        "alice@example.test",
        "--auth",
        "later",
    ]);
    assert!(output.status.success());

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

    let output = run(&[
        "server",
        "status",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    let status = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{status}");
    assert!(status.contains("\"vault_configured\":true"));
    assert!(status.contains("\"vault_unlocked\":false"));
    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "pending",
        "--json",
    ]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("\"state\":\"locked\""));

    let output = run(&[
        "auth",
        "unlock",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run(&[
        "server",
        "status",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    let status = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{status}");
    assert!(status.contains("\"vault_unlocked\":true"));
    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "pending",
        "--json",
    ]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("\"state\":\"pending\""));

    let output = run(&[
        "auth",
        "lock",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
        "--json",
    ]);
    assert!(output.status.success());
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn auth_cli_supports_client_certificate_and_kerberos_methods() {
    let dir = TestDir::new("methods");
    let database = dir.0.join("metadata.db");
    let passphrase = dir.0.join("passphrase");
    let key = dir.0.join("client-key.pem");
    let certificate = dir.0.join("client-cert.pem");
    let refresh = dir.0.join("refresh-token");
    write_secret(&passphrase, "vault-passphrase");
    write_secret(&key, "private-key-material");
    write_secret(&certificate, "certificate-material");
    write_secret(&refresh, "refresh-token-material");
    let database_arg = database.to_string_lossy().to_string();
    let passphrase_arg = passphrase.to_string_lossy().to_string();
    let key_arg = key.to_string_lossy().to_string();
    let certificate_arg = certificate.to_string_lossy().to_string();
    let refresh_arg = refresh.to_string_lossy().to_string();

    let output = run(&[
        "auth",
        "init",
        "--database-path",
        &database_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
    ]);
    assert!(output.status.success());
    let output = run(&[
        "account",
        "add",
        "work",
        "--database-path",
        &database_arg,
        "--host",
        "imap.example.test",
        "--username",
        "alice@example.test",
    ]);
    assert!(output.status.success());

    let output = run(&[
        "auth",
        "start",
        "work",
        "--database-path",
        &database_arg,
        "--method",
        "client-certificate",
        "--secret-file",
        &key_arg,
        "--certificate-file",
        &certificate_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("private-key-material"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("certificate-material"));

    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "completed",
        "--json",
    ]);
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("\"method\":\"client_certificate\""));
    assert!(listing.contains("\"has_secret\":true"));

    let output = run(&[
        "auth",
        "start",
        "work",
        "--database-path",
        &database_arg,
        "--method",
        "oauth",
        "--secret-file",
        &refresh_arg,
        "--oauth-token-endpoint",
        "https://example.test/token",
        "--oauth-client-id",
        "client",
        "--oauth-scope",
        "imap",
        "--vault-passphrase-file",
        &passphrase_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("refresh-token-material"));
    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "completed",
        "--json",
    ]);
    assert!(String::from_utf8_lossy(&output.stdout).contains("\"method\":\"oauth\""));

    let output = run(&[
        "auth",
        "start",
        "work",
        "--database-path",
        &database_arg,
        "--method",
        "kerberos",
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "completed",
        "--json",
    ]);
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("\"method\":\"kerberos\""));
}

#[test]
fn auth_cli_manages_multiple_vault_users() {
    let dir = TestDir::new("users");
    let database = dir.0.join("metadata.db");
    let alice = dir.0.join("alice");
    let bob = dir.0.join("bob");
    let bob2 = dir.0.join("bob2");
    let secret = dir.0.join("secret");
    write_secret(&alice, "alice-passphrase");
    write_secret(&bob, "bob-passphrase");
    write_secret(&bob2, "new-bob-passphrase");
    write_secret(&secret, "upstream-password");
    let database_arg = database.to_string_lossy().to_string();
    let alice_arg = alice.to_string_lossy().to_string();
    let bob_arg = bob.to_string_lossy().to_string();
    let bob2_arg = bob2.to_string_lossy().to_string();
    let secret_arg = secret.to_string_lossy().to_string();

    let output = run(&[
        "auth",
        "init",
        "--database-path",
        &database_arg,
        "--username",
        "alice",
        "--vault-passphrase-file",
        &alice_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("\"username\":\"alice\""));

    let output = run(&[
        "account",
        "add",
        "work",
        "--database-path",
        &database_arg,
        "--host",
        "imap.example.test",
        "--username",
        "alice@example.test",
    ]);
    assert!(output.status.success());
    let output = run(&[
        "auth",
        "start",
        "work",
        "--database-path",
        &database_arg,
        "--secret-file",
        &secret_arg,
        "--vault-passphrase-file",
        &alice_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "auth",
        "user",
        "add",
        "bob",
        "--database-path",
        &database_arg,
        "--new-passphrase-file",
        &bob_arg,
        "--vault-passphrase-file",
        &alice_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run(&[
        "auth",
        "user",
        "list",
        "--database-path",
        &database_arg,
        "--json",
    ]);
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("\"username\":\"alice\""));
    assert!(listing.contains("\"username\":\"bob\""));
    assert!(!listing.contains("passphrase"));

    let output = run(&[
        "auth",
        "verify",
        "--database-path",
        &database_arg,
        "--vault-user",
        "bob",
        "--vault-passphrase-file",
        &bob_arg,
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "auth",
        "user",
        "revoke",
        "bob",
        "work",
        "--database-path",
        &database_arg,
        "--vault-passphrase-file",
        &alice_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run(&[
        "auth",
        "user",
        "grant",
        "bob",
        "work",
        "--database-path",
        &database_arg,
        "--user-passphrase-file",
        &bob_arg,
        "--vault-passphrase-file",
        &alice_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "auth",
        "user",
        "passwd",
        "bob",
        "--database-path",
        &database_arg,
        "--old-passphrase-file",
        &bob_arg,
        "--new-passphrase-file",
        &bob2_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run(&[
        "auth",
        "verify",
        "--database-path",
        &database_arg,
        "--vault-user",
        "bob",
        "--vault-passphrase-file",
        &bob2_arg,
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "auth",
        "user",
        "remove",
        "bob",
        "--database-path",
        &database_arg,
        "--vault-passphrase-file",
        &alice_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run(&[
        "auth",
        "user",
        "list",
        "--database-path",
        &database_arg,
        "--json",
    ]);
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("\"username\":\"alice\""));
    assert!(!listing.contains("\"username\":\"bob\""));
    let output = run(&[
        "auth",
        "verify",
        "--database-path",
        &database_arg,
        "--vault-user",
        "bob",
        "--vault-passphrase-file",
        &bob2_arg,
    ]);
    assert!(!output.status.success());
}

#[test]
fn auth_cli_supports_auto_method() {
    let dir = TestDir::new("auto-method");
    let database = dir.0.join("metadata.db");
    let passphrase = dir.0.join("passphrase");
    let secret = dir.0.join("secret");
    write_secret(&passphrase, "vault-passphrase");
    write_secret(&secret, "upstream-password");
    let database_arg = database.to_string_lossy().to_string();
    let passphrase_arg = passphrase.to_string_lossy().to_string();
    let secret_arg = secret.to_string_lossy().to_string();

    let output = run(&[
        "auth",
        "init",
        "--database-path",
        &database_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "account",
        "add",
        "auto-work",
        "--database-path",
        &database_arg,
        "--host",
        "imap.example.test",
        "--username",
        "alice@example.test",
        "--auth",
        "later",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "auth",
        "start",
        "auto-work",
        "--database-path",
        &database_arg,
        "--method",
        "auto",
        "--secret-file",
        &secret_arg,
        "--vault-passphrase-file",
        &passphrase_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("upstream-password"));

    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "completed",
        "--json",
    ]);
    assert!(output.status.success());
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("\"method\":\"auto\""));
    assert!(listing.contains("\"state\":\"authenticated\""));
    assert!(!listing.contains("upstream-password"));

    let output = run(&[
        "auth",
        "revoke",
        "auto-work",
        "--database-path",
        &database_arg,
        "--secret-type",
        "password",
        "--vault-passphrase-file",
        &passphrase_arg,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run(&[
        "auth",
        "list",
        "--database-path",
        &database_arg,
        "--filter",
        "all",
        "--json",
    ]);
    assert!(output.status.success());
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("\"method\":\"auto\""));
    assert!(listing.contains("\"state\":\"pending\""));
}
