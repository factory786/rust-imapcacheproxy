//! Native desktop GUI backed by the shared operator service.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use eframe::egui::{self, ComboBox, Grid, RichText, ScrollArea, TextEdit, Ui};
use zeroize::Zeroize;

use crate::cli::GuiArgs;

use super::operator::{
    AddAccountRequest, AddUserRequest, GrantRequest, InitVaultRequest, Operator, PassphraseRequest,
    PasswdRequest, RemoveUserRequest, RevokeRequest, RevokeUserRequest, Snapshot, StartAuthRequest,
};
use super::GuiPage;

/// Start the native desktop GUI.
pub fn run(page: GuiPage, args: &GuiArgs) -> Result<()> {
    let operator = Operator::new(args)?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 780.0])
            .with_min_inner_size([820.0, 560.0])
            .with_title("imapcacheproxy operator"),
        ..Default::default()
    };
    eframe::run_native(
        "imapcacheproxy operator",
        options,
        Box::new(move |context| {
            context.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(NativeApp::new(operator, page)))
        }),
    )
    .map_err(|error| anyhow::anyhow!("native GUI failed: {error}"))
}

enum WorkerMessage {
    Snapshot(std::result::Result<Snapshot, String>),
    Action {
        result: std::result::Result<String, String>,
        message: String,
    },
    Detail(std::result::Result<String, String>),
}

struct AccountForm {
    name: String,
    host: String,
    port: String,
    security: String,
    username: String,
    auth_reference: String,
    tls_server_name: String,
    allow_plaintext: bool,
    connection_limit: String,
    backoff_seconds: String,
    local_users: String,
    auth_now: bool,
    auth_method: String,
    secret: String,
    certificate_file: String,
    oauth_token_endpoint: String,
    oauth_client_id: String,
    oauth_scope: String,
    vault_passphrase: String,
}

impl Default for AccountForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            host: String::new(),
            port: "993".to_string(),
            security: "tls".to_string(),
            username: String::new(),
            auth_reference: "default-credentials".to_string(),
            tls_server_name: String::new(),
            allow_plaintext: false,
            connection_limit: "1".to_string(),
            backoff_seconds: "30".to_string(),
            local_users: String::new(),
            auth_now: true,
            auth_method: "password".to_string(),
            secret: String::new(),
            certificate_file: String::new(),
            oauth_token_endpoint: String::new(),
            oauth_client_id: String::new(),
            oauth_scope: String::new(),
            vault_passphrase: String::new(),
        }
    }
}

impl AccountForm {
    fn clear_secrets(&mut self) {
        self.secret.zeroize();
        self.vault_passphrase.zeroize();
    }
}

struct AuthForm {
    account: String,
    method: String,
    secret: String,
    certificate_file: String,
    oauth_token_endpoint: String,
    oauth_client_id: String,
    oauth_scope: String,
    vault_passphrase: String,
    revoke_secret_type: String,
}

impl Default for AuthForm {
    fn default() -> Self {
        Self {
            account: String::new(),
            method: "password".to_string(),
            secret: String::new(),
            certificate_file: String::new(),
            oauth_token_endpoint: String::new(),
            oauth_client_id: String::new(),
            oauth_scope: String::new(),
            vault_passphrase: String::new(),
            revoke_secret_type: "password".to_string(),
        }
    }
}

impl AuthForm {
    fn clear_secrets(&mut self) {
        self.secret.zeroize();
        self.vault_passphrase.zeroize();
    }
}

#[derive(Default)]
struct UserForm {
    new_name: String,
    new_passphrase: String,
    vault_passphrase: String,
    user: String,
    account: String,
    user_passphrase: String,
    old_passphrase: String,
    replacement_passphrase: String,
}

impl UserForm {
    fn clear_secrets(&mut self) {
        self.new_passphrase.zeroize();
        self.vault_passphrase.zeroize();
        self.user_passphrase.zeroize();
        self.old_passphrase.zeroize();
        self.replacement_passphrase.zeroize();
    }
}

struct NativeApp {
    operator: Operator,
    page: GuiPage,
    snapshot: Snapshot,
    busy: bool,
    notice: Option<(String, bool)>,
    detail: Option<String>,
    confirm_purge: Option<String>,
    sender: Sender<WorkerMessage>,
    receiver: Receiver<WorkerMessage>,
    account_form: AccountForm,
    auth_form: AuthForm,
    user_form: UserForm,
    vault_username: String,
    vault_passphrase: String,
}

impl NativeApp {
    fn new(operator: Operator, page: GuiPage) -> Self {
        let (sender, receiver) = mpsc::channel();
        let mut app = Self {
            operator,
            page,
            snapshot: Snapshot::default(),
            busy: false,
            notice: None,
            detail: None,
            confirm_purge: None,
            sender,
            receiver,
            account_form: AccountForm::default(),
            auth_form: AuthForm::default(),
            user_form: UserForm::default(),
            vault_username: "local".to_string(),
            vault_passphrase: String::new(),
        };
        app.refresh();
        app
    }

    fn refresh(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        let operator = self.operator.clone();
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = operator.snapshot().map_err(|error| error.to_string());
            let _ = sender.send(WorkerMessage::Snapshot(result));
        });
    }

    fn action<F>(&mut self, message: impl Into<String>, action: F)
    where
        F: FnOnce(&Operator) -> Result<String> + Send + 'static,
    {
        if self.busy {
            return;
        }
        self.busy = true;
        let operator = self.operator.clone();
        let sender = self.sender.clone();
        let message = message.into();
        thread::spawn(move || {
            let result = action(&operator).map_err(|error| error.to_string());
            let _ = sender.send(WorkerMessage::Action { result, message });
        });
    }

    fn detail_action(&mut self, name: String) {
        if self.busy {
            return;
        }
        self.busy = true;
        let operator = self.operator.clone();
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = operator
                .account(&name)
                .map(|value| {
                    serde_json::to_string_pretty(&value)
                        .unwrap_or_else(|error| format!("failed to format account: {error}"))
                })
                .map_err(|error| error.to_string());
            let _ = sender.send(WorkerMessage::Detail(result));
        });
    }

    fn poll_worker(&mut self) {
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                WorkerMessage::Snapshot(result) => {
                    self.busy = false;
                    match result {
                        Ok(snapshot) => {
                            self.snapshot = snapshot;
                            self.ensure_selections();
                        }
                        Err(error) => self.set_error(error),
                    }
                }
                WorkerMessage::Action { result, message } => {
                    self.busy = false;
                    match result {
                        Ok(detail) => {
                            self.notice =
                                Some((if detail.is_empty() { message } else { detail }, false));
                            self.clear_form_secrets();
                            self.refresh();
                        }
                        Err(error) => self.set_error(error),
                    }
                }
                WorkerMessage::Detail(result) => {
                    self.busy = false;
                    match result {
                        Ok(detail) => self.detail = Some(detail),
                        Err(error) => self.set_error(error),
                    }
                }
            }
        }
    }

    fn set_error(&mut self, error: String) {
        self.notice = Some((error, true));
    }

    fn clear_form_secrets(&mut self) {
        self.account_form.clear_secrets();
        self.auth_form.clear_secrets();
        self.user_form.clear_secrets();
        self.vault_passphrase.zeroize();
    }

    fn ensure_selections(&mut self) {
        let account_names = self
            .snapshot
            .accounts
            .iter()
            .map(|account| account.name.clone())
            .collect::<Vec<_>>();
        if !account_names.contains(&self.auth_form.account) {
            self.auth_form.account = account_names.first().cloned().unwrap_or_default();
        }
        if !account_names.contains(&self.user_form.account) {
            self.user_form.account = account_names.first().cloned().unwrap_or_default();
        }
        let user_names = self
            .snapshot
            .users
            .iter()
            .map(|user| user.username.clone())
            .collect::<Vec<_>>();
        if !user_names.contains(&self.user_form.user) {
            self.user_form.user = user_names.first().cloned().unwrap_or_default();
        }
    }

    fn submit_account(&mut self) {
        let port = self.account_form.port.trim().parse::<u16>().unwrap_or(0);
        if self.account_form.name.trim().is_empty()
            || self.account_form.host.trim().is_empty()
            || self.account_form.username.trim().is_empty()
            || port == 0
        {
            self.set_error("Name, host, username, and a valid port are required.".to_string());
            return;
        }
        if self.account_form.auth_now && self.account_form.auth_method != "kerberos" {
            if self.account_form.secret.is_empty() && self.account_form.certificate_file.is_empty()
            {
                self.set_error(
                    "Authenticate now requires a secret or client certificate.".to_string(),
                );
                return;
            }
            if self.account_form.vault_passphrase.is_empty() {
                self.set_error("Authenticate now requires the vault passphrase.".to_string());
                return;
            }
        }
        let request = AddAccountRequest {
            name: self.account_form.name.trim().to_string(),
            host: self.account_form.host.trim().to_string(),
            port,
            security: self.account_form.security.clone(),
            username: self.account_form.username.trim().to_string(),
            auth_reference: self.account_form.auth_reference.trim().to_string(),
            tls_server_name: optional(&self.account_form.tls_server_name),
            allow_plaintext: self.account_form.allow_plaintext,
            connection_limit: self
                .account_form
                .connection_limit
                .trim()
                .parse()
                .unwrap_or(1),
            backoff_seconds: self
                .account_form
                .backoff_seconds
                .trim()
                .parse()
                .unwrap_or(30),
            local_users: self
                .account_form
                .local_users
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect(),
            auth_now: self.account_form.auth_now,
            auth_method: self.account_form.auth_method.clone(),
            secret: optional(&self.account_form.secret),
            certificate_file: optional(&self.account_form.certificate_file),
            oauth_token_endpoint: optional(&self.account_form.oauth_token_endpoint),
            oauth_client_id: optional(&self.account_form.oauth_client_id),
            oauth_scope: optional(&self.account_form.oauth_scope),
            vault_passphrase: optional(&self.account_form.vault_passphrase),
        };
        self.action("Account added.", move |operator| {
            operator.add_account(request).map(|_| String::new())
        });
    }

    fn submit_auth(&mut self) {
        if self.auth_form.account.is_empty() {
            self.set_error("Select an account.".to_string());
            return;
        }
        if self.auth_form.method != "kerberos" {
            if self.auth_form.secret.is_empty() && self.auth_form.certificate_file.is_empty() {
                self.set_error(
                    "This authentication method requires a secret or certificate.".to_string(),
                );
                return;
            }
            if self.auth_form.vault_passphrase.is_empty() {
                self.set_error(
                    "This authentication method requires the vault passphrase.".to_string(),
                );
                return;
            }
        }
        if self.auth_form.method == "oauth"
            && (self.auth_form.oauth_token_endpoint.trim().is_empty()
                || self.auth_form.oauth_client_id.trim().is_empty())
        {
            self.set_error("OAuth requires a token endpoint and client ID.".to_string());
            return;
        }
        let request = StartAuthRequest {
            account: self.auth_form.account.clone(),
            method: self.auth_form.method.clone(),
            secret: optional(&self.auth_form.secret),
            certificate_file: optional(&self.auth_form.certificate_file),
            oauth_token_endpoint: optional(&self.auth_form.oauth_token_endpoint),
            oauth_client_id: optional(&self.auth_form.oauth_client_id),
            oauth_scope: optional(&self.auth_form.oauth_scope),
            vault_passphrase: optional(&self.auth_form.vault_passphrase),
        };
        self.action("Authentication stored.", move |operator| {
            operator.start_auth(request).map(|_| String::new())
        });
    }

    fn submit_vault(&mut self, action: &'static str) {
        if self.vault_passphrase.is_empty() {
            self.set_error("Enter the vault passphrase.".to_string());
            return;
        }
        let passphrase = std::mem::take(&mut self.vault_passphrase);
        match action {
            "init" => {
                let request = InitVaultRequest {
                    username: self.vault_username.clone(),
                    passphrase,
                };
                self.action("Vault initialized.", move |operator| {
                    operator.init_vault(request).map(|_| String::new())
                });
            }
            "unlock" => {
                let request = PassphraseRequest { passphrase };
                self.action("Vault unlocked.", move |operator| {
                    operator.unlock(request).map(|_| String::new())
                });
            }
            "verify" => {
                let request = PassphraseRequest { passphrase };
                self.action("Vault passphrase verified.", move |operator| {
                    operator.verify(request).map(|_| String::new())
                });
            }
            _ => {}
        }
    }

    fn submit_user(&mut self, action: &'static str) {
        match action {
            "add" => {
                let request = AddUserRequest {
                    name: self.user_form.new_name.trim().to_string(),
                    new_passphrase: std::mem::take(&mut self.user_form.new_passphrase),
                    vault_passphrase: std::mem::take(&mut self.user_form.vault_passphrase),
                };
                if request.name.is_empty()
                    || request.new_passphrase.is_empty()
                    || request.vault_passphrase.is_empty()
                {
                    self.set_error(
                        "User name, new passphrase, and vault passphrase are required.".to_string(),
                    );
                    return;
                }
                self.action("Vault user added.", move |operator| {
                    operator.add_user(request).map(|_| String::new())
                });
            }
            "grant" => {
                let request = GrantRequest {
                    account: self.user_form.account.clone(),
                    user_passphrase: std::mem::take(&mut self.user_form.user_passphrase),
                    vault_passphrase: std::mem::take(&mut self.user_form.vault_passphrase),
                };
                if request.account.is_empty()
                    || request.user_passphrase.is_empty()
                    || request.vault_passphrase.is_empty()
                {
                    self.set_error(
                        "Account, target passphrase, and vault passphrase are required."
                            .to_string(),
                    );
                    return;
                }
                let user = self.user_form.user.clone();
                self.action("Access granted.", move |operator| {
                    operator.grant(&user, request).map(|_| String::new())
                });
            }
            "revoke" => {
                let request = RevokeUserRequest {
                    account: self.user_form.account.clone(),
                    vault_passphrase: std::mem::take(&mut self.user_form.vault_passphrase),
                };
                if request.account.is_empty() || request.vault_passphrase.is_empty() {
                    self.set_error("Account and vault passphrase are required.".to_string());
                    return;
                }
                let user = self.user_form.user.clone();
                self.action("Access revoked.", move |operator| {
                    operator.revoke_user(&user, request).map(|_| String::new())
                });
            }
            "remove" => {
                let request = RemoveUserRequest {
                    vault_passphrase: std::mem::take(&mut self.user_form.vault_passphrase),
                };
                if request.vault_passphrase.is_empty() {
                    self.set_error("Vault passphrase is required.".to_string());
                    return;
                }
                let user = self.user_form.user.clone();
                self.action("Vault user removed.", move |operator| {
                    operator.remove_user(&user, request).map(|_| String::new())
                });
            }
            "passwd" => {
                let request = PasswdRequest {
                    old_passphrase: std::mem::take(&mut self.user_form.old_passphrase),
                    new_passphrase: std::mem::take(&mut self.user_form.replacement_passphrase),
                };
                if request.old_passphrase.is_empty() || request.new_passphrase.is_empty() {
                    self.set_error("Old and new passphrases are required.".to_string());
                    return;
                }
                let user = self.user_form.user.clone();
                self.action("Passphrase changed.", move |operator| {
                    operator.passwd(&user, request).map(|_| String::new())
                });
            }
            _ => {}
        }
    }

    fn revoke_secret(&mut self, account: String) {
        let passphrase = std::mem::take(&mut self.auth_form.vault_passphrase);
        if passphrase.is_empty() {
            self.set_error("Enter the vault passphrase in the authentication form.".to_string());
            return;
        }
        let request = RevokeRequest {
            account,
            secret_type: self.auth_form.revoke_secret_type.clone(),
            vault_passphrase: passphrase,
        };
        self.action("Secret revoked.", move |operator| {
            operator.revoke(request).map(|_| String::new())
        });
    }

    fn render_notice(&mut self, ui: &mut Ui) {
        if let Some((message, error)) = &self.notice {
            let color = if *error {
                egui::Color32::from_rgb(220, 120, 120)
            } else {
                egui::Color32::from_rgb(120, 200, 170)
            };
            ui.label(RichText::new(message).color(color));
        }
    }

    fn render_accounts(&mut self, ui: &mut Ui) {
        ui.heading("Accounts");
        ui.label("Database-authoritative account lifecycle and local access.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                self.refresh();
            }
            if ui.button("Add account").clicked() {
                self.account_form = AccountForm::default();
            }
        });
        ui.add_space(8.0);
        self.render_add_account(ui);
        ui.add_space(8.0);
        let accounts = self.snapshot.accounts.clone();
        let mut action = None;
        Grid::new("accounts_grid")
            .striped(true)
            .num_columns(6)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                for header in [
                    "Name",
                    "Lifecycle",
                    "Status",
                    "Upstream",
                    "Cached-only",
                    "Actions",
                ] {
                    ui.label(RichText::new(header).strong());
                }
                ui.end_row();
                for account in &accounts {
                    ui.label(&account.name);
                    ui.label(&account.lifecycle);
                    ui.label(&account.status);
                    ui.label(format!("{}:{}", account.host, account.port));
                    ui.label(if account.cached_only_serving {
                        "yes"
                    } else {
                        "no"
                    });
                    ui.horizontal(|ui| {
                        if ui.small_button("Show").clicked() {
                            action = Some(("show", account.name.clone()));
                        }
                        let lifecycle = if account.lifecycle == "disabled" {
                            "enable"
                        } else {
                            "disable"
                        };
                        if ui
                            .small_button(if lifecycle == "enable" {
                                "Enable"
                            } else {
                                "Disable"
                            })
                            .clicked()
                        {
                            action = Some((lifecycle, account.name.clone()));
                        }
                        if account.lifecycle != "cached_only" && ui.small_button("Remove").clicked()
                        {
                            action = Some(("remove", account.name.clone()));
                        }
                        if ui
                            .small_button(if account.cached_only_serving {
                                "Disable cached-only"
                            } else {
                                "Enable cached-only"
                            })
                            .clicked()
                        {
                            action = Some(("cached-only", account.name.clone()));
                        }
                        let purge_label =
                            if self.confirm_purge.as_deref() == Some(account.name.as_str()) {
                                "Confirm purge"
                            } else {
                                "Purge"
                            };
                        if ui.small_button(purge_label).clicked() {
                            action = Some(("purge", account.name.clone()));
                        }
                    });
                    ui.end_row();
                }
            });
        if let Some((action, name)) = action {
            match action {
                "show" => self.detail_action(name),
                "purge" => {
                    if self.confirm_purge.as_deref() == Some(name.as_str()) {
                        self.confirm_purge = None;
                        let target = name.clone();
                        self.action("Account purged.", move |operator| {
                            operator.purge_account(&target)
                        });
                    } else {
                        self.confirm_purge = Some(name);
                        self.notice = Some((
                            "Click Confirm purge to delete the account and its cache.".to_string(),
                            false,
                        ));
                    }
                }
                "cached-only" => {
                    let enabled = self
                        .snapshot
                        .accounts
                        .iter()
                        .find(|account| account.name == name)
                        .map(|account| !account.cached_only_serving)
                        .unwrap_or(true);
                    self.action("Cached-only setting updated.", move |operator| {
                        operator
                            .set_cached_only(&name, enabled)
                            .map(|_| String::new())
                    });
                }
                _ => {
                    let action = action.to_string();
                    self.action("Account lifecycle updated.", move |operator| {
                        operator
                            .set_lifecycle(&name, &action)
                            .map(|_| String::new())
                    });
                }
            }
        }
        if let Some(detail) = &self.detail {
            ui.add_space(8.0);
            ui.collapsing("Account detail", |ui| {
                ui.monospace(detail);
            });
        }
    }

    fn render_add_account(&mut self, ui: &mut Ui) {
        let mut submit = false;
        ui.collapsing("Add account", |ui| {
            Grid::new("add_account_grid")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    text_field(ui, "Name", &mut self.account_form.name);
                    text_field(ui, "Host", &mut self.account_form.host);
                    text_field(ui, "Port", &mut self.account_form.port);
                    combo(
                        ui,
                        "Security",
                        "security",
                        &mut self.account_form.security,
                        &[
                            ("tls", "TLS"),
                            ("starttls", "STARTTLS"),
                            ("plaintext", "Plaintext"),
                        ],
                    );
                    text_field(ui, "Username", &mut self.account_form.username);
                    text_field(
                        ui,
                        "Credential reference",
                        &mut self.account_form.auth_reference,
                    );
                    text_field(
                        ui,
                        "TLS server name",
                        &mut self.account_form.tls_server_name,
                    );
                    text_field(
                        ui,
                        "Connection limit",
                        &mut self.account_form.connection_limit,
                    );
                    text_field(
                        ui,
                        "Backoff seconds",
                        &mut self.account_form.backoff_seconds,
                    );
                    text_field(
                        ui,
                        "Local users (comma separated)",
                        &mut self.account_form.local_users,
                    );
                    ui.label("Allow plaintext");
                    ui.checkbox(&mut self.account_form.allow_plaintext, "");
                    ui.end_row();
                    ui.label("Authenticate now");
                    ui.checkbox(&mut self.account_form.auth_now, "");
                    ui.end_row();
                    combo(
                        ui,
                        "Authentication method",
                        "account_auth_method",
                        &mut self.account_form.auth_method,
                        &[
                            ("password", "Password"),
                            ("oauth", "OAuth refresh token"),
                            ("client-certificate", "Client certificate"),
                            ("kerberos", "Kerberos"),
                            ("auto", "Auto"),
                        ],
                    );
                    password_field(ui, "Secret", &mut self.account_form.secret);
                    text_field(
                        ui,
                        "Certificate PEM path",
                        &mut self.account_form.certificate_file,
                    );
                    text_field(
                        ui,
                        "OAuth token endpoint",
                        &mut self.account_form.oauth_token_endpoint,
                    );
                    text_field(
                        ui,
                        "OAuth client ID",
                        &mut self.account_form.oauth_client_id,
                    );
                    text_field(ui, "OAuth scope", &mut self.account_form.oauth_scope);
                    password_field(
                        ui,
                        "Vault passphrase",
                        &mut self.account_form.vault_passphrase,
                    );
                });
            if ui.button("Add account").clicked() {
                submit = true;
            }
        });
        if submit {
            self.submit_account();
        }
    }

    fn render_auth(&mut self, ui: &mut Ui) {
        ui.heading("Authentication");
        ui.label("Credential-vault state, upstream authentication, and local vault users.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                self.refresh();
            }
        });
        ui.add_space(8.0);
        Grid::new("vault_status")
            .num_columns(4)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                ui.label("Configured");
                ui.label(if self.snapshot.vault.configured {
                    "yes"
                } else {
                    "no"
                });
                ui.label("Unlocked");
                ui.label(if self.snapshot.vault.unlocked {
                    "yes"
                } else {
                    "no"
                });
                ui.end_row();
                ui.label("Vault users");
                ui.label(self.snapshot.vault.users.to_string());
                ui.label("Credentials");
                ui.label(self.snapshot.vault.credentials.to_string());
                ui.end_row();
            });
        ui.add_space(8.0);
        self.render_vault_form(ui);
        ui.add_space(8.0);
        self.render_auth_form(ui);
        ui.add_space(8.0);
        self.render_auth_table(ui);
        ui.add_space(8.0);
        self.render_users(ui);
    }

    fn render_vault_form(&mut self, ui: &mut Ui) {
        let mut action = None;
        ui.collapsing("Vault", |ui| {
            Grid::new("vault_form")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    text_field(ui, "Vault user", &mut self.vault_username);
                    password_field(ui, "Vault passphrase", &mut self.vault_passphrase);
                });
            ui.horizontal(|ui| {
                if ui.button("Initialize").clicked() {
                    action = Some("init");
                }
                if ui.button("Unlock").clicked() {
                    action = Some("unlock");
                }
                if ui.button("Verify").clicked() {
                    action = Some("verify");
                }
                if ui.button("Lock").clicked() {
                    action = Some("lock");
                }
            });
        });
        if let Some(action) = action {
            if action == "lock" {
                self.action("Vault locked.", |operator| {
                    operator.lock().map(|_| String::new())
                });
            } else {
                self.submit_vault(action);
            }
        }
    }

    fn render_auth_form(&mut self, ui: &mut Ui) {
        let mut submit = false;
        ui.collapsing("Start authentication", |ui| {
            Grid::new("auth_form")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    let accounts = self
                        .snapshot
                        .accounts
                        .iter()
                        .map(|account| (account.name.clone(), account.name.clone()))
                        .collect::<Vec<_>>();
                    combo_owned(
                        ui,
                        "Account",
                        "auth_account",
                        &mut self.auth_form.account,
                        &accounts,
                    );
                    combo(
                        ui,
                        "Authentication method",
                        "auth_method",
                        &mut self.auth_form.method,
                        &[
                            ("password", "Password"),
                            ("oauth", "OAuth refresh token"),
                            ("client-certificate", "Client certificate"),
                            ("kerberos", "Kerberos"),
                            ("auto", "Auto"),
                        ],
                    );
                    password_field(ui, "Secret", &mut self.auth_form.secret);
                    text_field(
                        ui,
                        "Certificate PEM path",
                        &mut self.auth_form.certificate_file,
                    );
                    text_field(
                        ui,
                        "OAuth token endpoint",
                        &mut self.auth_form.oauth_token_endpoint,
                    );
                    text_field(ui, "OAuth client ID", &mut self.auth_form.oauth_client_id);
                    text_field(ui, "OAuth scope", &mut self.auth_form.oauth_scope);
                    password_field(ui, "Vault passphrase", &mut self.auth_form.vault_passphrase);
                });
            if ui.button("Store authentication").clicked() {
                submit = true;
            }
            ui.label("OAuth device-code enrollment remains a CLI operation.");
        });
        if submit {
            self.submit_auth();
        }
    }

    fn render_auth_table(&mut self, ui: &mut Ui) {
        let records = self.snapshot.auth.clone();
        let mut revoke = None;
        Grid::new("auth_records")
            .striped(true)
            .num_columns(6)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                for header in [
                    "Account",
                    "Lifecycle",
                    "Method",
                    "State",
                    "Secret",
                    "Revoke",
                ] {
                    ui.label(RichText::new(header).strong());
                }
                ui.end_row();
                for record in &records {
                    ui.label(&record.name);
                    ui.label(&record.lifecycle);
                    ui.label(&record.method);
                    ui.label(&record.state);
                    ui.label(if record.has_secret {
                        "stored"
                    } else {
                        "missing"
                    });
                    if ui.small_button("Revoke").clicked() {
                        revoke = Some(record.name.clone());
                    }
                    ui.end_row();
                }
            });
        combo(
            ui,
            "Revoke secret type",
            "revoke_secret_type",
            &mut self.auth_form.revoke_secret_type,
            &[
                ("password", "Password"),
                ("oauth_refresh_token", "OAuth refresh token"),
                ("client_certificate_private_key", "Client certificate key"),
            ],
        );
        if let Some(account) = revoke {
            self.revoke_secret(account);
        }
    }

    fn render_users(&mut self, ui: &mut Ui) {
        let users = self.snapshot.users.clone();
        ui.collapsing("Vault users", |ui| {
            Grid::new("users_grid")
                .striped(true)
                .num_columns(3)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    for header in ["User", "ID", "Account keys"] {
                        ui.label(RichText::new(header).strong());
                    }
                    ui.end_row();
                    for user in &users {
                        ui.label(&user.username);
                        ui.label(user.id.to_string());
                        ui.label(user.account_keys.to_string());
                        ui.end_row();
                    }
                });
        });
        let mut action = None;
        ui.collapsing("User management", |ui| {
            Grid::new("user_management")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    text_field(ui, "New user", &mut self.user_form.new_name);
                    password_field(
                        ui,
                        "New user passphrase",
                        &mut self.user_form.new_passphrase,
                    );
                    password_field(ui, "Vault passphrase", &mut self.user_form.vault_passphrase);
                    let user_names = self
                        .snapshot
                        .users
                        .iter()
                        .map(|user| (user.username.clone(), user.username.clone()))
                        .collect::<Vec<_>>();
                    combo_owned(
                        ui,
                        "User",
                        "user_select",
                        &mut self.user_form.user,
                        &user_names,
                    );
                    let account_names = self
                        .snapshot
                        .accounts
                        .iter()
                        .map(|account| (account.name.clone(), account.name.clone()))
                        .collect::<Vec<_>>();
                    combo_owned(
                        ui,
                        "Account",
                        "user_account",
                        &mut self.user_form.account,
                        &account_names,
                    );
                    password_field(
                        ui,
                        "Target user passphrase",
                        &mut self.user_form.user_passphrase,
                    );
                    password_field(
                        ui,
                        "Current user passphrase",
                        &mut self.user_form.old_passphrase,
                    );
                    password_field(
                        ui,
                        "Replacement passphrase",
                        &mut self.user_form.replacement_passphrase,
                    );
                });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Add user").clicked() {
                    action = Some("add");
                }
                if ui.button("Grant access").clicked() {
                    action = Some("grant");
                }
                if ui.button("Revoke access").clicked() {
                    action = Some("revoke");
                }
                if ui.button("Remove user").clicked() {
                    action = Some("remove");
                }
                if ui.button("Change passphrase").clicked() {
                    action = Some("passwd");
                }
            });
        });
        if let Some(action) = action {
            self.submit_user(action);
        }
    }
}

impl eframe::App for NativeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_worker();
        egui::Frame::default()
            .inner_margin(12.0)
            .fill(ui.visuals().panel_fill)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("imapcacheproxy operator");
                    ui.separator();
                    ui.selectable_value(&mut self.page, GuiPage::Accounts, "Accounts");
                    ui.selectable_value(&mut self.page, GuiPage::Auth, "Authentication");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Refresh").clicked() {
                            self.refresh();
                        }
                    });
                });
                ui.separator();
                if self.notice.is_some() {
                    self.render_notice(ui);
                    ui.separator();
                }
                ScrollArea::vertical().show(ui, |ui| match self.page {
                    GuiPage::Accounts => self.render_accounts(ui),
                    GuiPage::Auth => self.render_auth(ui),
                });
            });
        if self.busy {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
    }
}

fn optional(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn text_field(ui: &mut Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.add(TextEdit::singleline(value));
    ui.end_row();
}

fn password_field(ui: &mut Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.add(TextEdit::singleline(value).password(true));
    ui.end_row();
}

fn combo(ui: &mut Ui, label: &str, id: &str, value: &mut String, options: &[(&str, &str)]) {
    ui.label(label);
    ComboBox::from_id_salt(id)
        .selected_text(
            options
                .iter()
                .find(|(key, _)| key == value)
                .map(|(_, label)| *label)
                .unwrap_or(value.as_str()),
        )
        .show_ui(ui, |ui| {
            for (key, label) in options {
                ui.selectable_value(value, (*key).to_string(), *label);
            }
        });
    ui.end_row();
}

fn combo_owned(
    ui: &mut Ui,
    label: &str,
    id: &str,
    value: &mut String,
    options: &[(String, String)],
) {
    ui.label(label);
    ComboBox::from_id_salt(id)
        .selected_text(value.as_str())
        .show_ui(ui, |ui| {
            for (key, label) in options {
                ui.selectable_value(value, key.clone(), label.as_str());
            }
        });
    ui.end_row();
}
