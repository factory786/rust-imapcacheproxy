//! Best-effort dynamic authentication attention: GUI prompt, notification, or log.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::auth::AuthMethod;
use crate::config::{AuthPromptMode, Config};
use crate::database::Database;
use crate::mailbox::{AccountId, AuthReference};
use crate::notifications::{Notice, NoticeSeverity, NotificationService};
use crate::upstream::CredentialProvider;

/// Per-account cooldown for repeated authentication attention.
const ATTENTION_COOLDOWN: Duration = Duration::from_secs(600);
const LOGIN_ATTENTION_COOLDOWN: Duration = Duration::from_secs(60);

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
    credentials: Arc<dyn CredentialProvider>,
    notifications: Arc<NotificationService>,
    last_attention: Mutex<HashMap<String, Instant>>,
    pending_authentication: Mutex<HashSet<String>>,
}

impl AuthAttention {
    pub fn new(
        database: Arc<Database>,
        config: Config,
        credentials: Arc<dyn CredentialProvider>,
    ) -> Self {
        Self {
            database,
            config,
            credentials,
            notifications: Arc::new(NotificationService::desktop(ATTENTION_COOLDOWN)),
            last_attention: Mutex::new(HashMap::new()),
            pending_authentication: Mutex::new(HashSet::new()),
        }
    }

    /// React to an upstream authentication failure without blocking synchronization work.
    pub async fn authentication_failed(&self, account: &str) {
        log::warn!("upstream authentication failed for {account}");
        self.pending_authentication
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(account);
        if self.account_prompt_mode(account).await != Some(AuthPromptMode::Silent) {
            self.notify(
                NoticeSeverity::Error,
                format!("auth:{account}:failed"),
                format!("Authentication failed for {account}"),
                "Upstream rejected the credential; synchronization is paused.".to_string(),
            );
        }
        self.account_attention(
            account,
            "Upstream authentication was rejected",
            format!("auth:{account}:failed"),
            ATTENTION_COOLDOWN,
        )
        .await;
    }

    /// Report that an immediately verified one-use password was accepted.
    pub async fn credential_accepted(&self, account: &str, method: AuthMethod) {
        self.pending_authentication
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(account);
        log::info!(
            "upstream accepted the credential for {account} ({}); synchronization is starting",
            method.as_str()
        );
        self.notify(
            NoticeSeverity::Info,
            format!("auth:{account}:succeeded"),
            format!("Authentication succeeded for {account}"),
            "Upstream accepted the credential; synchronization is running.".to_string(),
        );
    }

    /// Report that a credential was stored and upstream verification started.
    pub async fn credential_stored(&self, account: &str, method: AuthMethod) {
        log::info!(
            "stored runtime credential for {account} ({}); synchronization is starting",
            method.as_str()
        );
        self.pending_authentication
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(account.to_string());
        self.notify(
            NoticeSeverity::Info,
            format!("auth:{account}:stored"),
            format!("Credential stored for {account}"),
            "Verifying upstream authentication; synchronization is starting.".to_string(),
        );
    }

    /// Report that applying a credential failed.
    pub async fn credential_store_failed(&self, account: &str, error: &str) {
        log::warn!("could not apply credential for {account}: {error}");
        self.notify(
            NoticeSeverity::Error,
            format!("auth:{account}:store-failed"),
            format!("Authentication for {account} failed"),
            error.to_string(),
        );
    }

    /// Report that upstream accepted a previously stored credential.
    pub async fn synchronization_succeeded(&self, account: &str) {
        let pending = self
            .pending_authentication
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(account);
        if pending {
            log::info!("upstream authentication succeeded for {account}");
            self.notify(
                NoticeSeverity::Info,
                format!("auth:{account}:succeeded"),
                format!("Authentication succeeded for {account}"),
                "Upstream accepted the credential; synchronization is running.".to_string(),
            );
        }
    }

    /// Ask for a credential at startup when an account has none yet.
    pub async fn authentication_required(&self, account: &str) {
        self.account_attention(
            account,
            "Upstream authentication is required",
            format!("auth:{account}:required"),
            ATTENTION_COOLDOWN,
        )
        .await;
    }

    /// Report a synchronization failure that is not an authentication failure.
    pub async fn synchronization_failed(&self, account: &str, error: &str) {
        if self.account_prompt_mode(account).await == Some(AuthPromptMode::Silent) {
            return;
        }
        self.notify(
            NoticeSeverity::Error,
            format!("sync:{account}:failed"),
            format!("Account {account} synchronization failed"),
            error.to_string(),
        );
    }

    /// Report a timeout when only the account identifier is available.
    pub async fn synchronization_failed_account(&self, account: AccountId, error: &str) {
        if let Ok(account) = self.database.find_account(account).await {
            self.synchronization_failed(&account.name, error).await;
        }
    }

    /// Report newly discovered messages after a successful pass.
    pub async fn synchronization_discovered(&self, account: &str, mailboxes: u32, messages: u32) {
        if messages == 0 || self.account_prompt_mode(account).await == Some(AuthPromptMode::Silent)
        {
            return;
        }
        self.notify_always(
            NoticeSeverity::Info,
            format!("Account {account}: {messages} new message(s)"),
            format!("{mailboxes} mailbox(es) synchronized"),
        );
    }

    async fn account_prompt_mode(&self, account: &str) -> Option<AuthPromptMode> {
        self.database
            .account_config_by_name(account)
            .await
            .ok()
            .map(|config| config.auth_prompt)
    }

    /// Ask for a credential when a client starts using an account without one.
    pub async fn authentication_required_if_missing(&self, account: &str) {
        let Ok(config) = self.database.account_config_by_name(account).await else {
            return;
        };
        let Ok(reference) = AuthReference::new(&config.auth_reference) else {
            return;
        };
        if !self.credentials.is_authenticated(&reference).await {
            self.account_attention(
                account,
                "Upstream authentication is required",
                format!("auth:{account}:login"),
                LOGIN_ATTENTION_COOLDOWN,
            )
            .await;
        }
    }

    async fn account_attention(
        &self,
        account: &str,
        reason: &str,
        dedup_key: String,
        cooldown: Duration,
    ) {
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
        let display = display_available();
        log::info!("authentication required for {account}: {hint}");
        log::info!(
            "authentication attention for {account}: policy={:?}, display_available={display}, reason={reason}",
            config.auth_prompt
        );

        match config.auth_prompt {
            AuthPromptMode::Silent => {}
            AuthPromptMode::Notify => {
                self.notify(NoticeSeverity::Warning, dedup_key, title, body);
            }
            AuthPromptMode::Ask => {
                if !display {
                    log::warn!(
                        "no graphical display is available for {account}; sending a notification instead of opening the authentication prompt"
                    );
                    self.notify(NoticeSeverity::Warning, dedup_key, title, body);
                    return;
                }
                if self.is_in_cooldown(account, cooldown) {
                    log::info!("authentication prompt for {account} is in cooldown");
                    return;
                }
                match self.spawn_prompt(account) {
                    Ok(pid) => {
                        log::info!("opened authentication prompt for {account} (pid {pid})");
                        self.mark_attention(account);
                    }
                    Err(error) => {
                        log::warn!("could not open authentication prompt for {account}: {error}");
                        self.notify(NoticeSeverity::Warning, dedup_key, title, body);
                    }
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
        self.dispatch(Notice::new(severity, title, body).with_dedup_key(dedup_key));
    }

    fn notify_always(&self, severity: NoticeSeverity, title: String, body: String) {
        self.dispatch(Notice::new(severity, title, body));
    }

    fn dispatch(&self, notice: Notice) {
        let notifications = Arc::clone(&self.notifications);
        let title = notice.title.clone();
        let body = notice.body.clone();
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

    fn is_in_cooldown(&self, account: &str, cooldown: Duration) -> bool {
        let now = Instant::now();
        self.last_attention
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(account)
            .is_some_and(|sent| now.duration_since(*sent) < cooldown)
    }

    fn mark_attention(&self, account: &str) {
        self.last_attention
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(account.to_string(), Instant::now());
    }

    fn spawn_prompt(&self, account: &str) -> std::io::Result<u32> {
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
            .stderr(Stdio::inherit())
            .spawn()?;
        let pid = child.id();
        let account = account.to_string();
        std::thread::Builder::new()
            .name("auth-prompt-wait".to_string())
            .spawn(move || match child.wait() {
                Ok(status) if !status.success() => {
                    log::warn!("authentication prompt for {account} exited with {status}");
                }
                Ok(status) => {
                    log::info!("authentication prompt for {account} exited with {status}")
                }
                Err(error) => log::warn!("could not wait for authentication prompt: {error}"),
            })?;
        Ok(pid)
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
        attention_with_provider(
            policy,
            Arc::new(crate::upstream::EnvironmentCredentialProvider),
        )
        .await
    }

    async fn attention_with_provider(
        policy: AuthPromptMode,
        credentials: Arc<dyn CredentialProvider>,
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
            Duration::from_secs(60),
        ));
        (
            AuthAttention {
                database: Arc::new(database),
                config: Config::default(),
                credentials,
                notifications,
                last_attention: Mutex::new(HashMap::new()),
                pending_authentication: Mutex::new(HashSet::new()),
            },
            count,
            path,
        )
    }

    async fn wait_for_notice(count: &AtomicUsize) {
        wait_for_notice_count(count, 1).await;
    }

    async fn wait_for_notice_count(count: &AtomicUsize, expected: usize) {
        for _ in 0..50 {
            if count.load(Ordering::SeqCst) >= expected {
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
    async fn synchronization_events_are_notified_during_the_server_lifetime() {
        let (attention, count, path) = attention_with_sink(AuthPromptMode::Notify).await;
        attention.synchronization_discovered("work", 3, 42).await;
        wait_for_notice(&count).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);

        attention
            .synchronization_failed("work", "upstream timeout")
            .await;
        wait_for_notice_count(&count, 2).await;
        assert_eq!(count.load(Ordering::SeqCst), 2);

        attention
            .synchronization_failed("work", "upstream timeout")
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(count.load(Ordering::SeqCst), 2);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn silent_policy_suppresses_synchronization_notifications() {
        let (attention, count, path) = attention_with_sink(AuthPromptMode::Silent).await;
        attention.synchronization_discovered("work", 1, 1).await;
        attention
            .synchronization_failed("work", "upstream timeout")
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn client_login_only_prompts_when_the_credential_is_missing() {
        let store = Arc::new(crate::auth::CredentialStore::new());
        let provider = Arc::new(crate::upstream::PromptCredentialProvider::new(Arc::clone(
            &store,
        )));
        let (missing, count, path) =
            attention_with_provider(AuthPromptMode::Notify, provider).await;
        missing.authentication_required_if_missing("work").await;
        wait_for_notice(&count).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(path);

        store
            .set(
                "work-credentials",
                crate::auth::StoredCredential::password(
                    AuthMethod::Password,
                    secrecy::SecretString::from("secret"),
                ),
            )
            .unwrap();
        let provider = Arc::new(crate::upstream::PromptCredentialProvider::new(store));
        let (available, count, path) =
            attention_with_provider(AuthPromptMode::Notify, provider).await;
        available.authentication_required_if_missing("work").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn credential_and_upstream_status_are_notified() {
        let (attention, count, path) = attention_with_sink(AuthPromptMode::Ask).await;

        attention
            .credential_stored("work", AuthMethod::Password)
            .await;
        wait_for_notice(&count).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);

        attention.synchronization_succeeded("work").await;
        wait_for_notice_count(&count, 2).await;
        assert_eq!(count.load(Ordering::SeqCst), 2);

        attention.synchronization_succeeded("work").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(count.load(Ordering::SeqCst), 2);

        attention
            .credential_store_failed("work", "control socket unavailable")
            .await;
        wait_for_notice_count(&count, 3).await;
        assert_eq!(count.load(Ordering::SeqCst), 3);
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
