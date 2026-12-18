#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-gui-{}-{}",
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

fn run(args: &[&str]) {
    let output = Command::new(binary()).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

struct GuiServer {
    child: Child,
    base: String,
    cookie: String,
    client: Client,
}

impl GuiServer {
    async fn start(dir: &TestDir, page: &str) -> Self {
        let database = dir.0.join("metadata.db");
        let storage = dir.0.join("messages");
        let mut child = Command::new(binary())
            .args([
                "account",
                "gui",
                "--listen",
                "127.0.0.1:0",
                "--database-path",
                &database.to_string_lossy(),
                "--storage-path",
                &storage.to_string_lossy(),
            ])
            .env("RUST_LOG", "error")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let url = line
            .trim()
            .strip_prefix("GUI listening on ")
            .unwrap_or_else(|| panic!("unexpected GUI output: {line}"));
        let url = reqwest::Url::parse(url).unwrap();
        let token = url
            .query_pairs()
            .find(|(key, _)| key == "token")
            .map(|(_, value)| value.to_string())
            .unwrap();
        let port = url.port().unwrap();
        let base = format!("http://127.0.0.1:{port}");
        let client = Client::builder().no_proxy().build().unwrap();
        let response = client
            .get(format!("{base}/?token={token}&page={page}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        Self {
            child,
            base,
            cookie,
            client,
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        authorized: bool,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .request(method, format!("{}{}", self.base, path))
            .header("X-GUI-Request", "1");
        if authorized {
            request = request.header(reqwest::header::COOKIE, &self.cookie);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        request.send().await.unwrap()
    }
}

impl Drop for GuiServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn web_gui_requires_token_and_cookie_and_manages_accounts_and_auth() {
    let dir = TestDir::new("web");
    let database = dir.0.join("metadata.db");
    let storage = dir.0.join("messages");
    run(&[
        "account",
        "add",
        "demo",
        "--host",
        "imap.example.test",
        "--username",
        "alice",
        "--auth",
        "later",
        "--database-path",
        &database.to_string_lossy(),
        "--storage-path",
        &storage.to_string_lossy(),
    ]);
    let server = GuiServer::start(&dir, "accounts").await;

    let unauthorized = server
        .request(Method::GET, "/api/snapshot", None, false)
        .await;
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let unauthorized = server
        .client
        .get(format!("{}/", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let unauthorized = server
        .client
        .get(format!("{}/", server.base))
        .header(reqwest::header::COOKIE, &server.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::OK);

    let unauthorized = server
        .client
        .get(format!("{}/api/snapshot", server.base))
        .header(reqwest::header::COOKIE, &server.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let response = server
        .request(Method::GET, "/api/snapshot", None, true)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["data"]["accounts"][0]["name"], "demo");
    assert_eq!(body["data"]["vault"]["configured"], false);

    let response = server
        .request(
            Method::POST,
            "/api/accounts",
            Some(json!({
                "name": "second",
                "host": "imap2.example.test",
                "port": 993,
                "security": "tls",
                "username": "bob",
                "auth_reference": "default-credentials",
                "tls_server_name": null,
                "allow_plaintext": false,
                "connection_limit": 1,
                "backoff_seconds": 30,
                "local_users": ["bob"],
                "auth_now": false,
                "auth_method": "password",
                "secret": null,
                "certificate_file": null,
                "oauth_token_endpoint": null,
                "oauth_client_id": null,
                "oauth_scope": null,
                "vault_passphrase": null
            })),
            true,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = server
        .request(
            Method::POST,
            "/api/accounts/second/lifecycle",
            Some(json!({"action": "disable"})),
            true,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = server
        .request(
            Method::POST,
            "/api/accounts/second/cached-only",
            Some(json!({"enabled": true})),
            true,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = server
        .request(Method::DELETE, "/api/accounts/second", None, true)
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = server
        .request(
            Method::POST,
            "/api/auth/init",
            Some(json!({
                "username": "local",
                "passphrase": "correct horse battery staple"
            })),
            true,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = server
        .request(
            Method::POST,
            "/api/auth/start",
            Some(json!({
                "account": "demo",
                "method": "password",
                "secret": "upstream-password",
                "certificate_file": null,
                "oauth_token_endpoint": null,
                "oauth_client_id": null,
                "oauth_scope": null,
                "vault_passphrase": "correct horse battery staple"
            })),
            true,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = server
        .request(Method::GET, "/api/snapshot", None, true)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["data"]["auth"][0]["has_secret"], true);
    assert_eq!(body["data"]["vault"]["configured"], true);
    assert_eq!(body["data"]["users"][0]["username"], "local");

    let response = server
        .request(
            Method::POST,
            "/api/auth/revoke",
            Some(json!({
                "account": "demo",
                "secret_type": "password",
                "vault_passphrase": "correct horse battery staple"
            })),
            true,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = server
        .request(Method::GET, "/api/snapshot", None, true)
        .await;
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["data"]["auth"][0]["has_secret"], false);
}
