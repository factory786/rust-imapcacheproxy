//! Native desktop GUI backed by the shared operator service.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use eframe::egui::{self, ComboBox, Grid, RichText, ScrollArea, TextEdit, Ui};
use secrecy::{ExposeSecret, SecretString};
use zeroize::Zeroize;

use crate::cli::{ConfigArgs, GuiArgs};

use super::operator::{
    AddAccountRequest, Operator, RevokeRequest, SavePasswordRequest, Snapshot, StartAuthRequest,
};
use super::GuiPage;

/// Start a one-shot native authentication prompt for one account.
pub fn run_prompt(account: &str, config: &ConfigArgs) -> Result<()> {
    let operator = Operator::new(&GuiArgs {
        config: config.clone(),
        listen: "127.0.0.1:0".parse()?,
        native: true,
    })?;
    let account = account.to_string();
    let title = format!("Sign in to {account}");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([440.0, 300.0])
            .with_min_inner_size([380.0, 240.0])
            .with_decorations(false)
            .with_resizable(false)
            .with_title(title.clone()),
        ..Default::default()
    };
    eframe::run_native(
        &title,
        options,
        Box::new(move |context| {
            context.egui_ctx.set_visuals(egui::Visuals::dark());
            let mut app = NativeApp::new(operator, GuiPage::Auth);
            app.auth_form.account = account;
            app.prompt_mode = true;
            app.center_on_first_frame = true;
            app.focus_password = true;
            app.focus_attempts_remaining = 120;
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| anyhow::anyhow!("native authentication prompt failed: {error}"))
}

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
            let mut app = NativeApp::new(operator, page);
            if matches!(app.page, GuiPage::Auth) {
                app.focus_password = true;
                app.focus_attempts_remaining = 120;
            }
            Ok(Box::new(app))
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
    AuthVerified {
        result: std::result::Result<String, String>,
        account: String,
        save: Option<SecretString>,
    },
}

/// A verified password waiting for the operator's save decision.
struct PendingSave {
    account: String,
    secret: SecretString,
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
        }
    }
}

struct AuthForm {
    account: String,
    method: String,
    secret: String,
    save_password: bool,
    certificate_file: String,
    oauth_token_endpoint: String,
    oauth_client_id: String,
    oauth_scope: String,
}

impl Default for AuthForm {
    fn default() -> Self {
        Self {
            account: String::new(),
            method: "password".to_string(),
            secret: String::new(),
            save_password: false,
            certificate_file: String::new(),
            oauth_token_endpoint: String::new(),
            oauth_client_id: String::new(),
            oauth_scope: String::new(),
        }
    }
}

impl AuthForm {
    fn clear_secrets(&mut self) {
        self.secret.zeroize();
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
    prompt_mode: bool,
    center_on_first_frame: bool,
    focus_password: bool,
    focus_attempts_remaining: u8,
    close_prompt: bool,
    pending_save: Option<PendingSave>,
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
            prompt_mode: false,
            center_on_first_frame: false,
            focus_password: false,
            focus_attempts_remaining: 0,
            close_prompt: false,
            pending_save: None,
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
                            self.auth_form.clear_secrets();
                            if self.prompt_mode {
                                self.close_prompt = true;
                                break;
                            }
                            self.notice =
                                Some((if detail.is_empty() { message } else { detail }, false));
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
                WorkerMessage::AuthVerified {
                    result,
                    account,
                    save,
                } => {
                    self.busy = false;
                    match result {
                        Ok(message) => {
                            self.auth_form.clear_secrets();
                            self.notice = Some((message, false));
                            match save {
                                Some(secret) => {
                                    self.pending_save = Some(PendingSave { account, secret })
                                }
                                None => {
                                    if self.prompt_mode {
                                        self.close_prompt = true;
                                        break;
                                    }
                                    self.refresh();
                                }
                            }
                        }
                        Err(error) => self.set_error(error),
                    }
                }
            }
        }
    }

    fn set_error(&mut self, error: String) {
        self.notice = Some((error, true));
    }

    fn ensure_selections(&mut self) {
        if self.prompt_mode {
            if let Some(record) = self
                .snapshot
                .auth
                .iter()
                .find(|record| record.name == self.auth_form.account)
            {
                self.auth_form.method = record.method.clone();
            }
            return;
        }
        let account_names = self
            .snapshot
            .accounts
            .iter()
            .map(|account| account.name.clone())
            .collect::<Vec<_>>();
        if !account_names.contains(&self.auth_form.account) {
            self.auth_form.account = account_names.first().cloned().unwrap_or_default();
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
        };
        self.action(
            "Account added. Authenticate it on the Authentication page.",
            move |operator| operator.add_account(request).map(|_| String::new()),
        );
        self.account_form = AccountForm::default();
    }

    fn submit_auth(&mut self) {
        if self.auth_form.account.trim().is_empty() {
            self.set_error("Select an account first.".to_string());
            return;
        }
        let kerberos = self.auth_form.method == "kerberos";
        if !kerberos && self.auth_form.secret.is_empty() {
            self.set_error("Enter the upstream secret.".to_string());
            return;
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
            save_password: self.auth_form.save_password,
            certificate_file: optional(&self.auth_form.certificate_file),
            oauth_token_endpoint: optional(&self.auth_form.oauth_token_endpoint),
            oauth_client_id: optional(&self.auth_form.oauth_client_id),
            oauth_scope: optional(&self.auth_form.oauth_scope),
        };
        if self.busy {
            return;
        }
        self.busy = true;
        let operator = self.operator.clone();
        let sender = self.sender.clone();
        let account = request.account.clone();
        let secret = request.secret.as_deref().map(SecretString::from);
        thread::spawn(move || {
            let result = operator.start_auth(request);
            let message = match &result {
                Ok(value) => Ok(auth_result_message(value)),
                Err(error) => Err(error.to_string()),
            };
            let offer = result
                .ok()
                .and_then(|value| value.get("save_password_offer")?.as_bool())
                .unwrap_or(false);
            let _ = sender.send(WorkerMessage::AuthVerified {
                result: message,
                account,
                save: if offer { secret } else { None },
            });
        });
    }

    fn save_password(&mut self, pending: PendingSave) {
        let request = SavePasswordRequest {
            account: pending.account,
            secret: pending.secret.expose_secret().to_string(),
        };
        self.action("Keyring result.", move |operator| {
            operator
                .save_password(request)
                .map(|value| save_result_message(&value))
        });
    }

    fn render_pending_save(&mut self, ui: &mut Ui) {
        let Some(pending) = self.pending_save.take() else {
            return;
        };
        ui.separator();
        ui.label(format!(
            "Save the verified password for {} in the system keyring?",
            pending.account
        ));
        let mut decision = None;
        ui.horizontal(|ui| {
            if ui.button("Save password").clicked() {
                decision = Some(true);
            }
            if ui.button("Not now").clicked() {
                decision = Some(false);
            }
        });
        match decision {
            Some(true) => self.save_password(pending),
            Some(false) => {
                if self.prompt_mode {
                    self.close_prompt = true;
                }
            }
            None => self.pending_save = Some(pending),
        }
    }

    fn revoke_auth(&mut self, account: String) {
        self.action("Runtime credential revoked.", move |operator| {
            operator
                .revoke(RevokeRequest { account })
                .map(|_| String::new())
        });
    }

    fn set_lifecycle(&mut self, name: String, action: &'static str) {
        self.action(format!("Account {action} completed."), move |operator| {
            operator.set_lifecycle(&name, action).map(|_| String::new())
        });
    }

    fn set_cached_only(&mut self, name: String, enabled: bool) {
        self.action("Cached-only setting updated.", move |operator| {
            operator
                .set_cached_only(&name, enabled)
                .map(|_| String::new())
        });
    }

    fn purge(&mut self, name: String) {
        self.confirm_purge = None;
        self.action("Account purged.", move |operator| {
            operator.purge_account(&name)
        });
    }

    fn render_notice(&mut self, ui: &mut Ui) {
        if let Some((message, error)) = self.notice.take() {
            let color = if error {
                ui.visuals().error_fg_color
            } else {
                ui.visuals().hyperlink_color
            };
            ui.colored_label(color, message);
        }
    }

    fn render_accounts(&mut self, ui: &mut Ui) {
        ui.collapsing("Add account", |ui| {
            Grid::new("account_form")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    text_field(ui, "Name", &mut self.account_form.name);
                    text_field(ui, "Host", &mut self.account_form.host);
                    text_field(ui, "Port", &mut self.account_form.port);
                    combo(
                        ui,
                        "Security",
                        "account_security",
                        &mut self.account_form.security,
                        &[
                            ("tls", "Implicit TLS"),
                            ("starttls", "STARTTLS"),
                            ("plaintext", "Plaintext"),
                        ],
                    );
                    text_field(ui, "Username", &mut self.account_form.username);
                    text_field(ui, "Auth reference", &mut self.account_form.auth_reference);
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
                    ui.label("Allow plaintext");
                    ui.checkbox(&mut self.account_form.allow_plaintext, "");
                    ui.end_row();
                });
            if ui.button("Add account").clicked() {
                self.submit_account();
            }
        });

        ui.separator();
        let accounts = self.snapshot.accounts.clone();
        let mut detail = None;
        let mut lifecycle = None;
        let mut cached_only = None;
        let mut purge = None;
        Grid::new("account_records")
            .striped(true)
            .num_columns(7)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                for header in [
                    "Name",
                    "Host",
                    "Lifecycle",
                    "Status",
                    "Cached",
                    "Detail",
                    "Actions",
                ] {
                    ui.label(RichText::new(header).strong());
                }
                ui.end_row();
                for account in &accounts {
                    ui.label(&account.name);
                    ui.label(format!("{}:{}", account.host, account.port));
                    ui.label(&account.lifecycle);
                    ui.label(&account.status);
                    ui.label(if account.cached_only_serving {
                        "yes"
                    } else {
                        "no"
                    });
                    if ui.small_button("Show").clicked() {
                        detail = Some(account.name.clone());
                    }
                    ui.horizontal(|ui| {
                        if ui.small_button("Enable").clicked() {
                            lifecycle = Some((account.name.clone(), "enable"));
                        }
                        if ui.small_button("Disable").clicked() {
                            lifecycle = Some((account.name.clone(), "disable"));
                        }
                        if ui.small_button("Cached only").clicked() {
                            cached_only =
                                Some((account.name.clone(), !account.cached_only_serving));
                        }
                        if ui.small_button("Purge").clicked() {
                            purge = Some(account.name.clone());
                        }
                    });
                    ui.end_row();
                }
            });
        if let Some(name) = detail {
            self.detail_action(name);
        }
        if let Some((name, action)) = lifecycle {
            self.set_lifecycle(name, action);
        }
        if let Some((name, enabled)) = cached_only {
            self.set_cached_only(name, enabled);
        }
        if let Some(name) = purge {
            self.confirm_purge = Some(name);
        }
        if let Some(name) = self.confirm_purge.clone() {
            ui.horizontal(|ui| {
                ui.label(format!("Purge {name} and its cached data?"));
                if ui.button("Confirm").clicked() {
                    self.purge(name.clone());
                }
                if ui.button("Cancel").clicked() {
                    self.confirm_purge = None;
                }
            });
        }
        if let Some(detail) = &self.detail {
            ui.collapsing("Account detail", |ui| {
                ui.monospace(detail);
            });
        }
    }

    fn render_prompt_auth(&mut self, ui: &mut Ui) {
        let focus_password = self.focus_password;
        let mut password_focused = false;
        let mut submit = false;
        let account = self.auth_form.account.clone();
        let method = self.auth_form.method.clone();

        ui.heading(format!("Sign in to {account}"));
        ui.label("This prompt authenticates only this account.");
        ui.label(format!("Method: {}", auth_method_label(&method)));
        ui.add_space(6.0);

        match method.as_str() {
            "kerberos" => {
                ui.label("Use the Kerberos ticket from the system credential cache.");
            }
            "client_certificate" => {
                text_field(
                    ui,
                    "Client certificate PEM path",
                    &mut self.auth_form.certificate_file,
                );
            }
            "oauth" => {
                let response =
                    password_field(ui, "OAuth refresh token", &mut self.auth_form.secret);
                if focus_password {
                    password_focused = focus_secret_field(ui, &response);
                }
                text_field(
                    ui,
                    "OAuth token endpoint",
                    &mut self.auth_form.oauth_token_endpoint,
                );
                text_field(ui, "OAuth client ID", &mut self.auth_form.oauth_client_id);
                text_field(ui, "OAuth scope", &mut self.auth_form.oauth_scope);
            }
            _ => {
                let response = password_field(ui, "Password", &mut self.auth_form.secret);
                if focus_password {
                    password_focused = focus_secret_field(ui, &response);
                }
            }
        }
        ui.label(
            "By default the password is used once to verify this login and is not kept for later connections. If secret_memory_ttl_seconds is configured, it is sealed in process memory until it expires. After a successful login you can choose to save it in the system keyring.",
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Sign in").clicked() {
                submit = true;
            }
            if ui.button("Cancel").clicked() {
                self.close_prompt = true;
            }
        });

        if focus_password {
            if password_focused || self.focus_attempts_remaining == 0 {
                self.focus_password = false;
            } else {
                self.focus_attempts_remaining = self.focus_attempts_remaining.saturating_sub(1);
            }
        }
        self.render_pending_save(ui);
        if submit {
            self.submit_auth();
        }
    }

    fn render_auth(&mut self, ui: &mut Ui) {
        if self.prompt_mode {
            self.render_prompt_auth(ui);
            return;
        }
        let accounts = self
            .snapshot
            .accounts
            .iter()
            .map(|account| (account.name.clone(), account.name.clone()))
            .collect::<Vec<_>>();
        let focus_password = self.focus_password;
        let mut password_focused = false;
        let mut submit = false;
        ui.collapsing("Authenticate account", |ui| {
            Grid::new("auth_form")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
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
                            ("client_certificate", "Client certificate"),
                            ("kerberos", "Kerberos"),
                            ("auto", "Auto"),
                        ],
                    );
                    let password =
                        password_field(ui, "Upstream secret", &mut self.auth_form.secret);
                    if focus_password {
                        if password.has_focus() {
                            password_focused = true;
                        } else {
                            password.request_focus();
                            ui.ctx().request_repaint();
                        }
                    }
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
                });
            ui.label(
                "Passwords verify this login and adopt the session. By default they are not kept in server memory or the runtime credential store; if secret_memory_ttl_seconds is configured, they are sealed in process memory until they expire. After a successful login you are asked whether to save the password in the system keyring.",
            );
            ui.checkbox(
                &mut self.auth_form.save_password,
                "Save the password without asking after verification",
            );
            if ui.button("Authenticate for this server run").clicked() {
                submit = true;
            }
        });
        if focus_password {
            if password_focused || self.focus_attempts_remaining == 0 {
                self.focus_password = false;
            } else {
                self.focus_attempts_remaining = self.focus_attempts_remaining.saturating_sub(1);
            }
        }
        self.render_pending_save(ui);
        if submit {
            self.submit_auth();
        }

        ui.separator();
        if self.prompt_mode {
            return;
        }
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
                    "Credential",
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
                        "available"
                    } else {
                        "missing"
                    });
                    if ui.small_button("Revoke").clicked() {
                        revoke = Some(record.name.clone());
                    }
                    ui.end_row();
                }
            });
        if let Some(account) = revoke {
            self.revoke_auth(account);
        }
    }
}

fn focus_secret_field(ui: &egui::Ui, response: &egui::Response) -> bool {
    if response.has_focus() {
        return true;
    }
    response.request_focus();
    ui.ctx().request_repaint();
    false
}

fn auth_method_label(method: &str) -> &'static str {
    match method {
        "password" => "Password",
        "oauth" => "OAuth refresh token",
        "client_certificate" => "Client certificate",
        "kerberos" => "Kerberos",
        "auto" => "Auto",
        _ => "Password",
    }
}

impl eframe::App for NativeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_worker();
        if self.close_prompt {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.prompt_mode && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
            self.submit_auth();
        }
        if self.focus_password {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
            ui.ctx().request_repaint();
        }
        if self.center_on_first_frame {
            if let Some(command) = egui::ViewportCommand::center_on_screen(ui.ctx()) {
                ui.ctx().send_viewport_cmd(command);
                self.center_on_first_frame = false;
            } else {
                ui.ctx().request_repaint();
            }
        }
        if self.prompt_mode && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        egui::Frame::default()
            .inner_margin(12.0)
            .fill(ui.visuals().panel_fill)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if self.prompt_mode {
                        ui.heading("Authentication required");
                    } else {
                        ui.heading("imapcacheproxy operator");
                        ui.separator();
                        ui.selectable_value(&mut self.page, GuiPage::Accounts, "Accounts");
                        ui.selectable_value(&mut self.page, GuiPage::Auth, "Authentication");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.prompt_mode {
                            if ui.button("Close").clicked() {
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        } else if ui.button("Refresh").clicked() {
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

fn auth_result_message(value: &serde_json::Value) -> String {
    let mut message = match value
        .get("password_saved")
        .and_then(|saved| saved.as_bool())
    {
        Some(true) => "Authentication verified; password saved in the system keyring.".to_string(),
        Some(false) => "Authentication verified, but the password was not saved.".to_string(),
        None => "Authentication verified for this server run.".to_string(),
    };
    append_warnings(&mut message, value);
    message
}

fn save_result_message(value: &serde_json::Value) -> String {
    let mut message = match value
        .get("password_saved")
        .and_then(|saved| saved.as_bool())
    {
        Some(true) => "Password saved in the system keyring.".to_string(),
        _ => "The password was not saved in the system keyring.".to_string(),
    };
    append_warnings(&mut message, value);
    message
}

fn append_warnings(message: &mut String, value: &serde_json::Value) {
    let warnings = value
        .get("warnings")
        .and_then(|warnings| warnings.as_array())
        .map(|warnings| {
            warnings
                .iter()
                .filter_map(|warning| warning.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    if !warnings.is_empty() {
        message.push(' ');
        message.push_str(&warnings);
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

fn password_field(ui: &mut Ui, label: &str, value: &mut String) -> egui::Response {
    ui.label(label);
    let response = ui.add(TextEdit::singleline(value).password(true));
    ui.end_row();
    response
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

#[cfg(test)]
mod tests {
    use super::auth_result_message;

    #[test]
    fn auth_result_reports_saved_password_state() {
        let saved = serde_json::json!({ "password_saved": true });
        assert_eq!(
            auth_result_message(&saved),
            "Authentication verified; password saved in the system keyring."
        );

        let unsaved =
            serde_json::json!({ "password_saved": false, "warnings": ["keyring locked"] });
        assert_eq!(
            auth_result_message(&unsaved),
            "Authentication verified, but the password was not saved. keyring locked"
        );

        let no_consent = serde_json::json!({ "password_saved": null });
        assert_eq!(
            auth_result_message(&no_consent),
            "Authentication verified for this server run."
        );
    }

    #[test]
    fn save_result_reports_keyring_outcome() {
        let saved = serde_json::json!({ "password_saved": true, "warnings": [] });
        assert_eq!(
            super::save_result_message(&saved),
            "Password saved in the system keyring."
        );

        let failed = serde_json::json!({
            "password_saved": false,
            "warnings": ["the password could not be saved in the system keyring: locked"]
        });
        assert_eq!(
            super::save_result_message(&failed),
            "The password was not saved in the system keyring. the password could not be saved in the system keyring: locked"
        );
    }
}
