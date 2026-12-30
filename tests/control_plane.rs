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
        "work",
        "INBOX",
        "download_recent_days",
        "7",
        "--yes",
        "--database-path",
        &database_arg,
        "--control-socket",
        &socket_arg,
    ]);
    assert!(policy.status.success(), "{policy:?}");

    for (option, value) in [
        ("connection_limit", "3"),
        ("interactive_reserve_connections", "1"),
        ("download_on_demand", "false"),
        ("interactive_max_wait_seconds", "15"),
    ] {
        let account_policy = run(&[
            "policy",
            "set",
            "work",
            "-a",
            option,
            value,
            "--yes",
            "--database-path",
            &database_arg,
            "--control-socket",
            &socket_arg,
        ]);
        assert!(account_policy.status.success(), "{account_policy:?}");
    }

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
        exported_text.contains("connection_limit = 3"),
        "{exported_text}"
    );
    assert!(
        exported_text.contains("interactive_max_wait_seconds = 15"),
        "{exported_text}"
    );
    assert!(
        exported_text.contains("download_on_demand = false"),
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

#[test]
fn policy_set_global_edits_the_shared_config_file() {
    let dir = TestDir::new("global-policy");
    let config = dir.0.join("config.toml");
    std::fs::write(
        &config,
        "database-path = 'metadata.db'\nstorage-path = 'messages'\nuser = 'alice'\n\
         [sync_policy]\nheaders_recent_days = 30\n",
    )
    .unwrap();
    let config_arg = config.to_string_lossy().to_string();

    let set = run(&[
        "policy",
        "set",
        "-g",
        "headers_recent_days",
        "45",
        "--yes",
        "--config-file",
        &config_arg,
    ]);
    assert!(set.status.success(), "{set:?}");
    let set = run(&[
        "policy",
        "set",
        "-g",
        "content_retention_days",
        "30",
        "--yes",
        "--config-file",
        &config_arg,
    ]);
    assert!(set.status.success(), "{set:?}");

    let set = run(&[
        "config",
        "set",
        "secret-ttl",
        "3600",
        "--yes",
        "--config-file",
        &config_arg,
    ]);
    assert!(set.status.success(), "{set:?}");

    let contents = std::fs::read_to_string(&config).unwrap();
    assert!(contents.contains("user = 'alice'"), "{contents}");
    assert!(
        contents.contains("database-path = 'metadata.db'"),
        "{contents}"
    );
    assert!(contents.contains("storage-path = 'messages'"), "{contents}");
    assert!(contents.contains("headers_recent_days = 45"), "{contents}");
    assert!(
        contents.contains("content_retention_days = 30"),
        "{contents}"
    );
    assert!(
        contents.contains("secret_memory_ttl_seconds = 3600"),
        "{contents}"
    );

    let shown = run(&["config", "show", "--json", "--config-file", &config_arg]);
    let shown: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(shown["retention"]["content_retention_days"], 30);
    assert_eq!(shown["secret_memory_ttl_seconds"], 3600);

    let unset = run(&[
        "policy",
        "unset",
        "-g",
        "headers_recent_days",
        "--yes",
        "--config-file",
        &config_arg,
    ]);
    assert!(unset.status.success(), "{unset:?}");
    let unset = run(&[
        "config",
        "unset",
        "secret-ttl",
        "--yes",
        "--config-file",
        &config_arg,
    ]);
    assert!(unset.status.success(), "{unset:?}");
    let contents = std::fs::read_to_string(&config).unwrap();
    assert!(!contents.contains("headers_recent_days"), "{contents}");
    assert!(
        !contents.contains("secret_memory_ttl_seconds"),
        "{contents}"
    );
    assert!(
        contents.contains("content_retention_days = 30"),
        "{contents}"
    );
}

#[test]
fn policy_set_help_lists_hyphenated_options_and_scopes() {
    let output = run(&["policy", "set", "-h"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Policy options"), "{stdout}");
    assert!(stdout.contains("headers-recent-days"), "{stdout}");
    assert!(!stdout.contains("secret-ttl"), "{stdout}");
    assert!(stdout.contains("global, account, mailbox"), "{stdout}");
    assert!(!stdout.contains("headers_recent_days"), "{stdout}");
}

#[test]
fn policy_show_prints_readable_tables() {
    let dir = TestDir::new("policy-show-table");
    let config = dir.0.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "database-path = '{}'\nstorage-path = '{}'\nuser = 'alice'\n",
            dir.0.join("metadata.db").display(),
            dir.0.join("messages").display()
        ),
    )
    .unwrap();
    let config_arg = config.to_string_lossy().to_string();
    let added = run(&[
        "account",
        "add",
        "work",
        "--host",
        "example.invalid",
        "--username",
        "alice",
        "--auth",
        "later",
        "--config-file",
        &config_arg,
    ]);
    assert!(added.status.success(), "{added:?}");

    let shown = run(&["policy", "show", "--config-file", &config_arg]);
    assert!(shown.status.success(), "{shown:?}");
    let stdout = String::from_utf8(shown.stdout).unwrap();
    assert!(stdout.contains("Global policy"), "{stdout}");
    assert!(stdout.contains("Account: work"), "{stdout}");
    assert!(stdout.contains("headers-recent-days"), "{stdout}");
    assert!(stdout.contains("365 days"), "{stdout}");
    assert!(!stdout.contains("secret-ttl"), "{stdout}");
    assert!(stdout.contains("+---"), "{stdout}");
    assert!(!stdout.contains("{\"global\""), "{stdout}");

    let json = run(&["policy", "show", "--json", "--config-file", &config_arg]);
    assert!(json.status.success(), "{json:?}");
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert!(json["global"].get("secret_memory_ttl_seconds").is_none());

    let account = run(&["policy", "show", "work", "--config-file", &config_arg]);
    assert!(account.status.success(), "{account:?}");
    let account = String::from_utf8(account.stdout).unwrap();
    assert!(account.contains("Account: work"), "{account}");
    assert!(!account.contains("Global policy"), "{account}");

    let mailbox = run(&[
        "policy",
        "show",
        "work",
        "INBOX",
        "--config-file",
        &config_arg,
    ]);
    assert!(mailbox.status.success(), "{mailbox:?}");
    let mailbox = String::from_utf8(mailbox.stdout).unwrap();
    assert!(mailbox.contains("Mailbox: INBOX"), "{mailbox}");

    let option = run(&[
        "policy",
        "show",
        "work",
        "INBOX",
        "headers-recent-days",
        "--config-file",
        &config_arg,
    ]);
    assert!(option.status.success(), "{option:?}");
    let option = String::from_utf8(option.stdout).unwrap();
    assert!(option.contains("headers-recent-days"), "{option}");
    assert!(option.contains("365 days"), "{option}");

    let missing = run(&["policy", "show", "missing", "--config-file", &config_arg]);
    assert!(!missing.status.success());
    assert!(String::from_utf8(missing.stderr)
        .unwrap()
        .contains("not configured"));
}

#[test]
fn config_set_help_lists_hyphenated_options() {
    let output = run(&["config", "set", "-h"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Configuration options"), "{stdout}");
    assert!(stdout.contains("polling-interval-seconds"), "{stdout}");
    assert!(stdout.contains("cached-only-serving"), "{stdout}");
    assert!(stdout.contains("secret-ttl"), "{stdout}");
    assert!(!stdout.contains("polling_interval_seconds"), "{stdout}");
}

#[test]
fn config_show_prints_tables_and_single_values() {
    let dir = TestDir::new("config-show-table");
    let config = dir.0.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "database-path = '{}'\nstorage-path = '{}'\nuser = 'alice'\n",
            dir.0.join("metadata.db").display(),
            dir.0.join("messages").display()
        ),
    )
    .unwrap();
    let config_arg = config.to_string_lossy().to_string();

    let shown = run(&["config", "show", "--config-file", &config_arg]);
    assert!(shown.status.success(), "{shown:?}");
    let stdout = String::from_utf8(shown.stdout).unwrap();
    assert!(stdout.contains("Configuration"), "{stdout}");
    assert!(stdout.contains("polling-interval-seconds"), "{stdout}");
    assert!(stdout.contains("secret-ttl"), "{stdout}");
    assert!(stdout.contains("+---"), "{stdout}");
    assert!(!stdout.trim_start().starts_with('{'), "{stdout}");

    let single = run(&[
        "config",
        "show",
        "max-concurrent-fetches",
        "--config-file",
        &config_arg,
    ]);
    assert!(single.status.success(), "{single:?}");
    let single = String::from_utf8(single.stdout).unwrap();
    assert!(single.contains("max-concurrent-fetches"), "{single}");

    let secret = run(&[
        "config",
        "show",
        "secret-ttl",
        "--json",
        "--config-file",
        &config_arg,
    ]);
    assert!(secret.status.success(), "{secret:?}");
    let secret: serde_json::Value = serde_json::from_slice(&secret.stdout).unwrap();
    assert_eq!(secret["value"], 0);
}

#[test]
fn config_set_and_unset_manage_startup_settings() {
    let dir = TestDir::new("config-set");
    let config = dir.0.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "database-path = '{}'\nstorage-path = '{}'\nuser = 'alice'\n",
            dir.0.join("metadata.db").display(),
            dir.0.join("messages").display()
        ),
    )
    .unwrap();
    let config_arg = config.to_string_lossy().to_string();

    let set = run(&[
        "config",
        "set",
        "polling-interval-seconds",
        "120",
        "--yes",
        "--config-file",
        &config_arg,
    ]);
    assert!(set.status.success(), "{set:?}");
    let contents = std::fs::read_to_string(&config).unwrap();
    assert!(
        contents.contains("polling_interval_seconds = 120"),
        "{contents}"
    );

    let shown = run(&[
        "config",
        "show",
        "polling-interval-seconds",
        "--json",
        "--config-file",
        &config_arg,
    ]);
    let shown: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(shown["value"], 120);

    let unset = run(&[
        "config",
        "unset",
        "polling-interval-seconds",
        "--yes",
        "--config-file",
        &config_arg,
    ]);
    assert!(unset.status.success(), "{unset:?}");
    let contents = std::fs::read_to_string(&config).unwrap();
    assert!(!contents.contains("polling_interval_seconds"), "{contents}");

    let rejected = run(&[
        "policy",
        "set",
        "-g",
        "secret-ttl",
        "60",
        "--yes",
        "--config-file",
        &config_arg,
    ]);
    assert!(!rejected.status.success());
    assert!(String::from_utf8(rejected.stderr)
        .unwrap()
        .contains("unknown policy option"));
}

#[test]
fn commands_share_user_configuration_and_explicit_path_overrides() {
    let dir = TestDir::new("user-config");
    let config_dir = dir.0.join(".config/imapcacheproxy");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("config.toml"),
        "database-path = 'custom/metadata.db'\nstorage-path = 'custom/messages'\nuser = 'alice'\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(binary())
            .current_dir(&dir.0)
            .env("HOME", &dir.0)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    run(&["server", "health"]);
    assert!(dir.0.join("custom/metadata.db").is_file());
    assert!(dir.0.join("custom/messages").is_dir());
    assert_eq!(run(&["account", "list", "--json"]).trim(), "[]");
    assert_eq!(run(&["sync", "status", "--json"]).trim(), "[]");

    let shown = run(&[
        "config",
        "show",
        "--json",
        "--database-path",
        "data/imapcacheproxy.db",
    ]);
    let config: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(config["database_path"], "data/imapcacheproxy.db");
    assert_eq!(config["storage_path"], "custom/messages");
    for (extra, database, storage) in [
        (None, "chosen/imapcacheproxy.db", "chosen/messages"),
        (Some("--database-path"), "override", "chosen/messages"),
        (
            Some("--storage-path"),
            "chosen/imapcacheproxy.db",
            "override",
        ),
    ] {
        let mut args = vec!["config", "show", "--json", "--data", "chosen"];
        if let Some(flag) = extra {
            args.extend([flag, "override"]);
        }
        let config: serde_json::Value = serde_json::from_str(&run(&args)).unwrap();
        assert_eq!(config["database_path"], database);
        assert_eq!(config["storage_path"], storage);
    }

    std::fs::write(
        dir.0.join("other.toml"),
        "database_path = 'other.db'\nstorage_path = 'other/messages'\n",
    )
    .unwrap();
    let shown = run(&[
        "config",
        "show",
        "--json",
        "--config-file",
        "other.toml",
        "--storage-path",
        "override/messages",
    ]);
    let config: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(config["database_path"], "other.db");
    assert_eq!(config["storage_path"], "override/messages");

    let socket = dir.0.join("control.sock");
    let mut child = Command::new(binary())
        .current_dir(&dir.0)
        .env("HOME", &dir.0)
        .env_remove("IMAPCACHEPROXY_LOCAL_USER")
        .env_remove("IMAPCACHEPROXY_LOCAL_USERNAME")
        .env("IMAPCACHEPROXY_LOCAL_PASSWORD", "secret")
        .args([
            "server",
            "run",
            "--local-addr",
            "127.0.0.1:0",
            "--control-socket",
        ])
        .arg(&socket)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for_socket(&socket, &mut child);
    let status = Command::new(binary())
        .current_dir(&dir.0)
        .env("HOME", &dir.0)
        .args(["server", "status", "--json", "--control-socket"])
        .arg(&socket)
        .output()
        .unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(status.status.success(), "{status:?}");
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["local_user"], "alice");
}

#[test]
fn existing_legacy_database_selects_both_default_paths() {
    let dir = TestDir::new("legacy-config");
    let run = || {
        let output = Command::new(binary())
            .current_dir(&dir.0)
            .env("HOME", &dir.0)
            .args(["config", "show", "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    std::fs::create_dir_all(dir.0.join("data/messages")).unwrap();
    let config = run();
    assert_eq!(
        config["database_path"],
        dir.0
            .join(".cache/imapcacheproxy/imapcacheproxy.db")
            .to_str()
            .unwrap()
    );
    assert_eq!(
        config["storage_path"],
        dir.0
            .join(".cache/imapcacheproxy/messages")
            .to_str()
            .unwrap()
    );
    std::fs::File::create(dir.0.join("data/imapcacheproxy.db")).unwrap();
    let config = run();
    assert_eq!(config["database_path"], "data/imapcacheproxy.db");
    assert_eq!(config["storage_path"], "data/messages");
}

#[test]
fn invalid_user_config_does_not_fall_back_or_print_file_contents() {
    let dir = TestDir::new("invalid-config");
    let config_dir = dir.0.join(".config/imapcacheproxy");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(config_dir.join("config.toml"), "password = 'test-secret\n").unwrap();
    let output = Command::new(binary())
        .current_dir(&dir.0)
        .env("HOME", &dir.0)
        .args(["config", "show", "--json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("config.toml"));
    assert!(!error.contains("test-secret"));
}

#[test]
fn toml_data_and_individual_paths_expand_home() {
    let dir = TestDir::new("home-config");
    let file = dir.0.join("config.toml");
    std::fs::write(
        &file,
        "data = '~/.cache/custom-cache/'\nstorage-path = '~/mail/messages'\n",
    )
    .unwrap();
    let show = |extra: &[&str]| {
        let output = Command::new(binary())
            .current_dir(&dir.0)
            .env("HOME", &dir.0)
            .args(["config", "show", "--json", "--config-file"])
            .arg(&file)
            .args(extra)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let config = show(&[]);
    assert_eq!(
        config["database_path"],
        dir.0
            .join(".cache/custom-cache/imapcacheproxy.db")
            .to_str()
            .unwrap()
    );
    assert_eq!(
        config["storage_path"],
        dir.0.join("mail/messages").to_str().unwrap()
    );
    let config = show(&["--data", "elsewhere"]);
    assert_eq!(config["database_path"], "elsewhere/imapcacheproxy.db");
    assert_eq!(config["storage_path"], "elsewhere/messages");
}
