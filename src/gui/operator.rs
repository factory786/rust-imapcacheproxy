//! Thin operator backend shared by the web and native GUIs.
//!
//! The backend invokes the existing CLI command surface so the GUI never grows
//! a second account or authentication implementation.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use anyhow::{bail, Context, Result};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroize;

use crate::cli::GuiArgs;

/// Account summary returned by `account list --json`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AccountRow {
    pub name: String,
    pub uuid: String,
    pub lifecycle: String,
    pub status: String,
    pub host: String,
    pub port: u16,
    pub security: String,
    pub cached_only_serving: bool,
}

/// Account authentication row returned by `auth list --json`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AuthRow {
    pub name: String,
    pub lifecycle: String,
    pub method: String,
    pub state: String,
    pub has_secret: bool,
}

/// One consistent view of accounts and authentication state.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Snapshot {
    pub accounts: Vec<AccountRow>,
    pub auth: Vec<AuthRow>,
}

/// Account creation request shared by both GUI modes.
#[derive(Deserialize)]
pub struct AddAccountRequest {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub security: String,
    pub username: String,
    pub auth_reference: String,
    pub tls_server_name: Option<String>,
    pub allow_plaintext: bool,
    pub connection_limit: u16,
    pub backoff_seconds: u64,
}

/// Authentication start request shared by both GUI modes.
#[derive(Deserialize)]
pub struct StartAuthRequest {
    pub account: String,
    pub method: String,
    pub secret: Option<String>,
    #[serde(default)]
    pub save_password: bool,
    pub certificate_file: Option<String>,
    pub oauth_token_endpoint: Option<String>,
    pub oauth_client_id: Option<String>,
    pub oauth_scope: Option<String>,
}

impl Drop for StartAuthRequest {
    fn drop(&mut self) {
        zeroize_option(&mut self.secret);
    }
}

/// Revoke one account's runtime credential.
#[derive(Deserialize)]
pub struct RevokeRequest {
    pub account: String,
}

/// Store an already verified password in the system keyring.
#[derive(Deserialize)]
pub struct SavePasswordRequest {
    pub account: String,
    pub secret: String,
}

impl Drop for SavePasswordRequest {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

fn zeroize_option(value: &mut Option<String>) {
    if let Some(value) = value {
        value.zeroize();
    }
}

/// Backend that runs the project binary with the documented operator commands.
#[derive(Clone)]
pub struct Operator {
    executable: PathBuf,
    base_args: Vec<String>,
}

impl Operator {
    /// Build a backend from the GUI command arguments.
    pub fn new(args: &GuiArgs) -> Result<Self> {
        let executable = std::env::current_exe().context("resolve current executable")?;
        let mut base_args = Vec::new();
        if let Some(path) = &args.config.config_file {
            base_args.push("--config-file".to_string());
            base_args.push(path.display().to_string());
        }
        for (flag, path) in [
            ("--data", &args.config.data),
            ("--database-path", &args.config.database_path),
            ("--storage-path", &args.config.storage_path),
            ("--control-socket", &args.config.control_socket),
        ] {
            if let Some(path) = path {
                base_args.push(flag.to_string());
                base_args.push(path.display().to_string());
            }
        }
        if let Some(days) = args.config.content_retention_days {
            base_args.push("--content-retention-days".to_string());
            base_args.push(days.to_string());
        }
        if let Some(bytes) = args.config.storage_limit_bytes {
            base_args.push("--storage-limit-bytes".to_string());
            base_args.push(bytes.to_string());
        }
        if let Some(level) = &args.config.log_level {
            base_args.push("--log-level".to_string());
            base_args.push(level.clone());
        }
        Ok(Self {
            executable,
            base_args,
        })
    }

    /// Load a complete GUI snapshot.
    pub fn snapshot(&self) -> Result<Snapshot> {
        let accounts: Vec<AccountRow> =
            serde_json::from_value(self.accounts()?).context("decode account list")?;
        let auth: Vec<AuthRow> =
            serde_json::from_value(self.auth_accounts()?).context("decode auth list")?;
        Ok(Snapshot { accounts, auth })
    }

    pub fn accounts(&self) -> Result<Value> {
        self.json(&["account", "list", "--json"], Vec::new())
    }

    pub fn account(&self, name: &str) -> Result<Value> {
        self.json(&["account", "show", name, "--json"], Vec::new())
    }

    pub fn auth_accounts(&self) -> Result<Value> {
        self.json(&["auth", "list", "--json"], Vec::new())
    }

    pub fn add_account(&self, request: AddAccountRequest) -> Result<Value> {
        let mut command = vec![
            "account".to_string(),
            "add".to_string(),
            request.name.clone(),
            "--host".to_string(),
            request.host.clone(),
            "--port".to_string(),
            request.port.to_string(),
            "--security".to_string(),
            request.security.clone(),
            "--username".to_string(),
            request.username.clone(),
            "--auth-reference".to_string(),
            request.auth_reference.clone(),
            "--connection-limit".to_string(),
            request.connection_limit.to_string(),
            "--backoff-seconds".to_string(),
            request.backoff_seconds.to_string(),
            "--auth".to_string(),
            "later".to_string(),
            "--json".to_string(),
        ];
        if let Some(value) = &request.tls_server_name {
            command.push("--tls-server-name".to_string());
            command.push(value.clone());
        }
        if request.allow_plaintext {
            command.push("--allow-plaintext".to_string());
        }
        self.json(&command, Vec::new())
    }

    pub fn set_lifecycle(&self, name: &str, action: &str) -> Result<Value> {
        self.json(&["account", action, name, "--json"], Vec::new())
    }

    pub fn set_cached_only(&self, name: &str, enabled: bool) -> Result<Value> {
        self.json(
            &[
                "account",
                "cached-only",
                name,
                "--enabled",
                if enabled { "true" } else { "false" },
                "--json",
            ],
            Vec::new(),
        )
    }

    pub fn purge_account(&self, name: &str) -> Result<String> {
        self.text(&["account", "purge", name, "--yes"], Vec::new())
    }

    pub fn start_auth(&self, request: StartAuthRequest) -> Result<Value> {
        let mut command = vec![
            "auth".to_string(),
            "start".to_string(),
            request.account.clone(),
            "--method".to_string(),
            request.method.clone(),
        ];
        if request.save_password {
            command.push("--save-password".to_string());
        }
        if let Some(path) = &request.certificate_file {
            command.push("--certificate-file".to_string());
            command.push(path.clone());
        }
        if let Some(value) = &request.oauth_token_endpoint {
            command.push("--oauth-token-endpoint".to_string());
            command.push(value.clone());
        }
        if let Some(value) = &request.oauth_client_id {
            command.push("--oauth-client-id".to_string());
            command.push(value.clone());
        }
        if let Some(value) = &request.oauth_scope {
            command.push("--oauth-scope".to_string());
            command.push(value.clone());
        }
        command.push("--json".to_string());
        let mut secrets = Vec::new();
        if let Some(value) = request.secret.as_deref() {
            secrets.push(("--secret-fd", SecretString::from(value)));
        }
        self.json(&command, secrets)
    }

    pub fn revoke(&self, request: RevokeRequest) -> Result<Value> {
        self.json(&["auth", "revoke", &request.account, "--json"], Vec::new())
    }

    /// Save a verified password without running another login.
    pub fn save_password(&self, request: SavePasswordRequest) -> Result<Value> {
        let command = vec![
            "auth".to_string(),
            "save-password".to_string(),
            request.account.clone(),
            "--json".to_string(),
        ];
        let secrets = vec![("--secret-fd", SecretString::from(request.secret.as_str()))];
        self.json(&command, secrets)
    }

    fn json(
        &self,
        command: &[impl AsRef<str>],
        secrets: Vec<(&'static str, SecretString)>,
    ) -> Result<Value> {
        let output = self.run(command, secrets)?;
        output.ensure_success()?;
        let stdout = output.stdout.trim();
        if stdout.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(stdout)
            .with_context(|| format!("decode JSON from `{}`", command_name(command)))
    }

    fn text(
        &self,
        command: &[impl AsRef<str>],
        secrets: Vec<(&'static str, SecretString)>,
    ) -> Result<String> {
        let output = self.run(command, secrets)?;
        output.ensure_success()?;
        Ok(output.stdout.trim().to_string())
    }

    fn run(
        &self,
        command: &[impl AsRef<str>],
        secrets: Vec<(&'static str, SecretString)>,
    ) -> Result<CommandOutput> {
        let mut args = command
            .iter()
            .map(|value| value.as_ref().to_string())
            .collect::<Vec<_>>();
        args.extend(self.base_args.iter().cloned());
        let mut process = Command::new(&self.executable);
        process
            .args(&args)
            .env("RUST_LOG", "error")
            .stdin(Stdio::null());
        let output = run_process(process, secrets)?;
        Ok(CommandOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        })
    }
}

struct CommandOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

impl CommandOutput {
    fn ensure_success(&self) -> Result<()> {
        if self.success {
            return Ok(());
        }
        let message = self.stderr.trim();
        if message.is_empty() {
            bail!("operator command failed");
        }
        bail!("{message}")
    }
}

fn command_name(command: &[impl AsRef<str>]) -> String {
    command
        .iter()
        .take(3)
        .map(|value| value.as_ref())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(unix)]
fn run_process(mut process: Command, secrets: Vec<(&'static str, SecretString)>) -> Result<Output> {
    use std::fs::File;
    use std::io::Write;
    use std::os::unix::io::{FromRawFd, RawFd};

    struct Pipe {
        read: Option<RawFd>,
        write: Option<File>,
    }

    impl Pipe {
        fn close_read(&mut self) {
            if let Some(fd) = self.read.take() {
                unsafe {
                    libc::close(fd);
                }
            }
        }
    }

    impl Drop for Pipe {
        fn drop(&mut self) {
            self.close_read();
        }
    }

    let mut pipes = Vec::with_capacity(secrets.len());
    for (flag, _) in &secrets {
        let mut fds = [0; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error()).context("create secret pipe");
        }
        let read_flags = unsafe { libc::fcntl(fds[0], libc::F_GETFD) };
        let write_flags = unsafe { libc::fcntl(fds[1], libc::F_GETFD) };
        if read_flags < 0
            || write_flags < 0
            || unsafe { libc::fcntl(fds[0], libc::F_SETFD, read_flags & !libc::FD_CLOEXEC) } < 0
            || unsafe { libc::fcntl(fds[1], libc::F_SETFD, write_flags | libc::FD_CLOEXEC) } < 0
        {
            unsafe {
                libc::close(fds[0]);
                libc::close(fds[1]);
            }
            return Err(std::io::Error::last_os_error()).context("configure secret pipe");
        }
        process.arg(flag).arg(fds[0].to_string());
        pipes.push(Pipe {
            read: Some(fds[0]),
            write: Some(unsafe { File::from_raw_fd(fds[1]) }),
        });
    }
    process.stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = process.spawn().context("start operator command")?;
    for pipe in &mut pipes {
        pipe.close_read();
    }
    for (pipe, (_, secret)) in pipes.iter_mut().zip(secrets.iter()) {
        if let Some(mut writer) = pipe.write.take() {
            let _ = writer.write_all(secret.expose_secret().as_bytes());
            let _ = writer.flush();
        }
    }
    child
        .wait_with_output()
        .context("wait for operator command")
}

#[cfg(not(unix))]
fn run_process(mut process: Command, secrets: Vec<(&'static str, SecretString)>) -> Result<Output> {
    if !secrets.is_empty() {
        bail!("GUI secret input requires Unix file-descriptor support");
    }
    process.output().context("run operator command")
}
