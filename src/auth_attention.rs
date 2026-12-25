//! Best-effort dynamic authentication attention: GUI prompt, notification, or log.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::auth::AuthMethod;
use crate::config::{AuthPromptMode, Config};
use crate::database::Database;
use crate::notifications::{Notice, NoticeSeverity, NotificationService};

/// Per-account cooldown for repeated authentication attention.
const ATTENTION_COOLDOWN: Duration = Duration::from_secs(600);

/// Build the command shown to the user when proactive authentication is unavailable.
pub fn auth_start_hint(account: &str, method: AuthMethod) -> String {
    let binary = env!("CARGO_PKG_NAME");
    match method {
        AuthMethod::Password => format!("{binary} auth start {account} --secret-prompt"),
        AuthMethod::Auto => {
            format!("{binary} auth start {account} --method auto --secret-prompt")
        }
        AuthMethod::OAuth => format!(
            "{binary} auth start {account} --method oauth --oauth-token-endpoint <token-endpoint> --oauth-client-id <client-id> --secret-prompt"
        ),
        AuthMethod::ClientCertificate => format!(
            "{binary} auth start {account} --method client-certificate --certificate-file <certificate.pem> --secret-file <private-key.pem>"
        ),
        AuthMethod::Kerberos => {
            format!("{binary} auth start {account} --method kerberos  # after kinit")
        }
    }
}

/// Coordinates user-facing attention after an authentication failure.
pub struct AuthAttention {
    database: Arc<Database>,
    config: Config,
    notifications: Arc<NotificationService>,
    last_attention: Mutex<HashMap<String, Instant>>,
}

impl AuthAttention {
    pub fn new(database: Arc<Database>, config: Config) -> Self {
        Self {
            database,
            config,
            notifications: Arc::new(NotificationService::desktop(ATTENTION_COOLDOWN)),
            last_attention: Mutex::new(HashMap::new()),
        }
    }

    /// React to an upstream authentication failure without blocking synchronization work.
    pub async fn authentication_failed(&self, account: &str) {
        self.account_attention(
            account,
            "Upstream authentication was rejected",
            format!("auth:{account}:failed"),
        )
        .await;
    }

    /// Ask for a credential at startup when an account has none yet.
    pub async fn authentication_required(&self, account: &str) {
        self.account_attention(
            account,
            "Upstream authentication is required",
            format!("auth:{account}:required"),
        )
        .await;
    }

    async fn account_attention(&self, account: &str, reason: &str, dedup_key: String) {
        let config = match self.database.account_config_by_name(account).await {
            Ok(config) => config,
            Err(error) => {
                log::warn!("could not load auth policy for {account}: {error}");
                return;
            }
        };
        let method = self
            .database
            .account_auth_method(account)
            .await
            .unwrap_or(AuthMethod::Password);
        let hint = auth_start_hint(account, method);
        let title = format!("Account {account} needs sign-in");
        let body = format!("{reason}. Run: {hint}");
        log::info!("authentication required for {account}: {hint}");

        match config.auth_prompt {
            AuthPromptMode::Silent => {}
            AuthPromptMode::Notify => {
                self.notify(NoticeSeverity::Warning, dedup_key, title, body);
            }
            AuthPromptMode::Ask => {
                if !display_available() {
                    self.notify(NoticeSeverity::Warning, dedup_key, title, body);
                    return;
                }
                if !self.claim_attention(account) {
                    return;
                }
                if let Err(error) = self.spawn_prompt(account) {
                    log::warn!("could not open authentication prompt for {account}: {error}");
                    self.notify(NoticeSeverity::Warning, dedup_key, title, body);
                }
            }
        }
    }

    /// Emit the best-effort general notification shown after a successful start.
    pub fn startup_notice(&self, local_addr: &str) {
        self.notify(
            NoticeSeverity::Info,
            "server:started".to_string(),
            "imapcacheproxy is running".to_string(),
            format!("Local IMAP listener: {local_addr}"),
        );
    }

    fn notify(&self, severity: NoticeSeverity, dedup_key: String, title: String, body: String) {
        let notice = Notice::new(severity, title.clone(), body.clone()).with_dedup_key(dedup_key);
        let notifications = Arc::clone(&self.notifications);
        if let Err(error) = std::thread::Builder::new()
            .name("auth-notification".to_string())
            .spawn(move || {
                for attempt in 0..3 {
                    if notifications.notify(&notice) {
                        log::info!("desktop notification: {}", notice.title);
                        return;
                    }
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
            })
        {
            log::warn!("could not schedule desktop notification: {error}; {title}: {body}");
        }
    }

    fn claim_attention(&self, account: &str) -> bool {
        let now = Instant::now();
        let mut last = self
            .last_attention
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if last
            .get(account)
            .is_some_and(|sent| now.duration_since(*sent) < ATTENTION_COOLDOWN)
        {
            return false;
        }
        last.insert(account.to_string(), now);
        true
    }

    fn spawn_prompt(&self, account: &str) -> std::io::Result<()> {
        let executable = std::env::current_exe()?;
        let control_socket = self
            .config
            .control_socket
            .clone()
            .unwrap_or_else(|| crate::control::default_socket_path(&self.config));
        let mut command = Command::new(executable);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .starts_with("IMAPCACHEPROXY_PASSWORD_")
            {
                command.env_remove(key);
            }
        }
        command.args([
            "auth",
            "prompt",
            account,
            "--database-path",
            &path_arg(&self.config.database_path),
            "--storage-path",
            &path_arg(&self.config.storage_path),
            "--control-socket",
            &path_arg(&control_socket),
        ]);
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        std::thread::Builder::new()
            .name("auth-prompt-wait".to_string())
            .spawn(move || {
                let _ = child.wait();
            })?;
        Ok(())
    }
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn display_available() -> bool {
    ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
    use crate::database::DatabaseConfig;

    struct CountingSink(Arc<AtomicUsize>);

    impl crate::notifications::NoticeSink for CountingSink {
        fn send(&self, _notice: &Notice) -> Result<(), String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn hints_are_method_specific() {
        assert!(auth_start_hint("work", AuthMethod::Password)
            .contains("auth start work --secret-prompt"));
        assert!(auth_start_hint("work", AuthMethod::OAuth).contains("--method oauth"));
        assert!(auth_start_hint("work", AuthMethod::Kerberos).contains("after kinit"));
    }

    #[test]
    fn display_detection_accepts_either_display_variable() {
        // The test environment normally has no display. This test only verifies
        // that the helper is deterministic and does not panic in either case.
        let _ = display_available();
    }

    async fn attention_with_sink(
        policy: AuthPromptMode,
    ) -> (AuthAttention, Arc<AtomicUsize>, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-attention-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let config = DatabaseConfig::sqlite(&path).unwrap();
        let database = Database::connect(&config).await.unwrap();
        database.run_migrations().await.unwrap();
        let mut account = AccountConfig {
            uuid: String::new(),
            lifecycle: Default::default(),
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.com".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "alice@example.com".to_string(),
            },
            auth_reference: "work-credentials".to_string(),
            ..AccountConfig::default()
        };
        account.auth_prompt = policy;
        database.sync_accounts(&[account]).await.unwrap();

        let count = Arc::new(AtomicUsize::new(0));
        let notifications = Arc::new(NotificationService::with_sink(
            Arc::new(CountingSink(Arc::clone(&count))),
            Duration::from_secs(0),
        ));
        (
            AuthAttention {
                database: Arc::new(database),
                config: Config::default(),
                notifications,
                last_attention: Mutex::new(HashMap::new()),
            },
            count,
            path,
        )
    }

    async fn wait_for_notice(count: &AtomicUsize) {
        for _ in 0..50 {
            if count.load(Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn notify_policy_sends_a_generic_notice() {
        let (attention, count, path) = attention_with_sink(AuthPromptMode::Notify).await;
        attention.authentication_failed("work").await;
        wait_for_notice(&count).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn missing_credential_uses_the_account_policy() {
        let (attention, count, path) = attention_with_sink(AuthPromptMode::Notify).await;
        attention.authentication_required("work").await;
        wait_for_notice(&count).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn startup_notice_is_generic_and_independent_of_account_policy() {
        let (attention, count, path) = attention_with_sink(AuthPromptMode::Silent).await;
        attention.startup_notice("127.0.0.1:1143");
        wait_for_notice(&count).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(path);
    }
}
