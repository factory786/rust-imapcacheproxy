use std::collections::BTreeSet;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, BufWriter,
    ReadHalf, WriteHalf,
};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::interval;

use crate::error::{Error, Result};
use crate::mailbox::{
    AccountId, FlagUpdate, FlagUpdateMode, Flags, Message, MessageSection, SearchFilter,
    SearchQuery,
};
use crate::storage::StoredContent;

use super::auth::LocalAuthenticator;
use super::backend::{LocalBackend, MailboxSnapshot, ScopedMailbox};
use super::command::{parse, parse_fetch_items, split_first, ParsedCommand, SequenceSet};
use super::response::{
    format_bodystructure, format_envelope, format_flags, format_internal_date, parse_imap_date,
    quote,
};
use crate::auth_attention::AuthAttention;

const CAPABILITIES: &str = "IMAP4rev1 AUTH=PLAIN IDLE MOVE UIDPLUS SPECIAL-USE NAMESPACE";
const SELECT_FLAGS: &str = "(\\Seen \\Answered \\Flagged \\Deleted \\Draft)";
const PERMANENT_FLAGS: &str = "(\\Seen \\Answered \\Flagged \\Deleted \\Draft \\*)";
/// How long SELECT/EXAMINE waits for a never-synchronized mailbox before it
/// returns an explicit unavailable status instead of a misleading empty view.
#[cfg(not(test))]
const DEMAND_SELECT_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(test)]
const DEMAND_SELECT_TIMEOUT: Duration = Duration::from_millis(50);

/// A local client connection before IMAP framing.
pub enum ClientStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::server::TlsStream<TcpStream>>),
}

impl AsyncRead for ClientStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            ClientStream::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            ClientStream::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ClientStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            ClientStream::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            ClientStream::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            ClientStream::Plain(stream) => Pin::new(stream).poll_flush(cx),
            ClientStream::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            ClientStream::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            ClientStream::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

pub type ClientReader = BufReader<ReadHalf<ClientStream>>;
pub type ClientWriter = BufWriter<WriteHalf<ClientStream>>;

enum Action {
    Continue,
    Close,
}

struct AuthenticatedUser {
    accounts: Vec<AccountId>,
}

struct ContentItem {
    label: String,
    section: MessageSection,
    partial: Option<(usize, usize)>,
    header_fields: Option<HeaderFields>,
}

struct Session {
    backend: Arc<LocalBackend>,
    auth: Arc<dyn LocalAuthenticator>,
    attention: Option<Arc<AuthAttention>>,
    /// Client-demand sink: `SELECT`/`EXAMINE`/`STATUS` register demand here
    /// so synchronization prioritizes the requested mailbox. Hint only —
    /// registering never blocks the client command.
    sync_demand: Option<Arc<crate::upstream::scheduler::SyncScheduler>>,
    fetch_limiter: Arc<Semaphore>,
    max_fetch_bytes: u64,
    user: Option<AuthenticatedUser>,
    selected: Option<MailboxSnapshot>,
    read_only: bool,
    selected_cached_only: bool,
}

/// Serve one client connection.
pub async fn handle_connection(
    stream: ClientStream,
    backend: Arc<LocalBackend>,
    auth: Arc<dyn LocalAuthenticator>,
    fetch_limiter: Arc<Semaphore>,
    max_fetch_bytes: u64,
    attention: Option<Arc<AuthAttention>>,
    sync_demand: Option<Arc<crate::upstream::scheduler::SyncScheduler>>,
) -> Result<()> {
    let (read_half, write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    let mut writer = BufWriter::new(write_half);
    write_line(
        &mut writer,
        &format!("* OK [CAPABILITY {CAPABILITIES}] imapcacheproxy ready"),
    )
    .await?;
    writer.flush().await?;

    let mut session = Session {
        backend,
        auth,
        attention,
        sync_demand,
        fetch_limiter,
        max_fetch_bytes,
        user: None,
        selected: None,
        read_only: false,
        selected_cached_only: false,
    };

    loop {
        let mut line = String::new();
        let count = reader.read_line(&mut line).await?;
        if count == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        match session.dispatch(&line, &mut reader, &mut writer).await {
            Ok(Action::Continue) => {}
            Ok(Action::Close) => break,
            Err(error) => {
                write_line(&mut writer, &format!("* BYE {error}")).await?;
                break;
            }
        }
    }
    writer.flush().await?;
    Ok(())
}

impl Session {
    /// Tell synchronization the client just asked for this mailbox. The
    /// request itself never fails the command; SELECT may wait for a mailbox
    /// that has never completed a synchronization so the first view is not a
    /// misleading empty result.
    fn request_sync_demand(&self, scoped: &ScopedMailbox) {
        if scoped.mailbox.local_only {
            return;
        }
        if let Some(scheduler) = &self.sync_demand {
            scheduler.request_mailbox(scoped.mailbox.account, scoped.mailbox.id);
        }
    }

    async fn await_sync_demand(&self, scoped: &ScopedMailbox) {
        let Some(scheduler) = &self.sync_demand else {
            return;
        };
        let deadline = tokio::time::Instant::now() + DEMAND_SELECT_TIMEOUT;
        while scheduler.has_pending_mailbox_demand(scoped.mailbox.account, scoped.mailbox.id)
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn dispatch(
        &mut self,
        line: &str,
        reader: &mut ClientReader,
        writer: &mut ClientWriter,
    ) -> Result<Action> {
        let literal = match parse_literal(line) {
            Ok(literal) => literal,
            Err(error) => {
                write_line(writer, &format!("* BAD {error}")).await?;
                return Ok(Action::Continue);
            }
        };
        let command_line = literal
            .as_ref()
            .map(|literal| literal.prefix.as_str())
            .unwrap_or(line);
        let command = match parse(command_line) {
            Ok(command) => command,
            Err(error) => {
                write_line(writer, &format!("* BAD {error}")).await?;
                return Ok(Action::Continue);
            }
        };
        let tag = command.tag.clone();
        let action = if let Some(literal) = literal {
            if command.name == "APPEND" {
                if self.user.is_none() {
                    write_line(
                        writer,
                        &format!("{tag} BAD [AUTHENTICATIONFAILED] authenticate first"),
                    )
                    .await?;
                    if literal.non_synchronizing {
                        discard_literal(reader, literal.length).await?;
                    }
                    writer.flush().await?;
                    return Ok(Action::Continue);
                }
                let Some(content) =
                    read_literal(reader, writer, &literal, self.max_fetch_bytes, &tag).await?
                else {
                    writer.flush().await?;
                    return Ok(Action::Continue);
                };
                self.append(&command, &content, writer).await?;
                Action::Continue
            } else {
                let Some(command) =
                    read_literal_command(literal, reader, writer, self.max_fetch_bytes, &tag)
                        .await?
                else {
                    writer.flush().await?;
                    return Ok(Action::Continue);
                };
                self.dispatch_parsed(command, reader, writer).await?
            }
        } else {
            self.dispatch_parsed(command, reader, writer).await?
        };
        writer.flush().await?;
        Ok(action)
    }

    async fn dispatch_parsed(
        &mut self,
        command: ParsedCommand,
        reader: &mut ClientReader,
        writer: &mut ClientWriter,
    ) -> Result<Action> {
        let tag = command.tag.clone();
        match command.name.as_str() {
            "CAPABILITY" => {
                write_line(writer, &format!("* CAPABILITY {CAPABILITIES}")).await?;
                write_line(writer, &format!("{tag} OK CAPABILITY completed")).await?;
            }
            "NOOP" => {
                write_line(writer, &format!("{tag} OK NOOP completed")).await?;
            }
            "LOGOUT" => {
                write_line(writer, "* BYE logging out").await?;
                write_line(writer, &format!("{tag} OK LOGOUT completed")).await?;
                return Ok(Action::Close);
            }
            "LOGIN" => self.login(&command, writer).await?,
            "AUTHENTICATE" => {
                self.authenticate_sasl(&command, reader, writer).await?;
            }
            "IDLE" => return self.idle(&tag, reader, writer).await,
            _ => {
                if self.user.is_none() {
                    write_line(
                        writer,
                        &format!("{tag} BAD [AUTHENTICATIONFAILED] authenticate first"),
                    )
                    .await?;
                    return Ok(Action::Continue);
                }
                if self.selected_cached_only
                    && !matches!(
                        command.name.as_str(),
                        "LIST"
                            | "LSUB"
                            | "NAMESPACE"
                            | "STATUS"
                            | "SELECT"
                            | "EXAMINE"
                            | "SEARCH"
                            | "FETCH"
                            | "UID"
                            | "CLOSE"
                            | "UNSELECT"
                            | "NOOP"
                            | "LOGOUT"
                            | "CAPABILITY"
                    )
                {
                    write_line(
                        writer,
                        &format!(
                            "{tag} NO [CANNOT] {} is not allowed on a cached-only account",
                            command.name
                        ),
                    )
                    .await?;
                    return Ok(Action::Continue);
                }
                let result = match command.name.as_str() {
                    "LIST" | "LSUB" => self.list(&command, writer).await,
                    "NAMESPACE" => self.namespace(&command, writer).await,
                    "SELECT" => self.select(&command, writer, false).await,
                    "EXAMINE" => self.select(&command, writer, true).await,
                    "STATUS" => self.status(&command, writer).await,
                    "CREATE" => self.create_mailbox(&command, writer).await,
                    "DELETE" => self.delete_mailbox(&command, writer).await,
                    "RENAME" => self.rename_mailbox(&command, writer).await,
                    "SEARCH" => self.search(&command, writer, false).await,
                    "FETCH" => self.fetch(&command, writer, false).await,
                    "STORE" => self.store_flags(&command, writer, false).await,
                    "COPY" => self.copy_move(&command, writer, false, false).await,
                    "MOVE" => self.copy_move(&command, writer, false, true).await,
                    "EXPUNGE" => self.expunge(&command, writer, false).await,
                    "UID" => self.uid(&command, writer).await,
                    "CLOSE" | "UNSELECT" => {
                        self.selected = None;
                        self.read_only = false;
                        self.selected_cached_only = false;
                        write_line(writer, &format!("{tag} OK CLOSE completed")).await
                    }
                    "CHECK" => write_line(writer, &format!("{tag} OK CHECK completed")).await,
                    "SUBSCRIBE" | "UNSUBSCRIBE" => {
                        write_line(writer, &format!("{tag} OK {} completed", command.name)).await
                    }
                    "APPEND" => {
                        write_line(
                            writer,
                            &format!(
                                "{tag} NO [CANNOT] APPEND requires a literal message; change upstream mailboxes upstream"
                            ),
                        )
                        .await
                    }
                    other => {
                        write_line(
                            writer,
                            &format!("{tag} BAD [UNSUPPORTED] command {other} is not supported"),
                        )
                        .await
                    }
                };
                if let Err(error) = result {
                    self.respond_error(&tag, error, writer).await?;
                }
            }
        }
        Ok(Action::Continue)
    }

    async fn login(&mut self, command: &ParsedCommand, writer: &mut ClientWriter) -> Result<()> {
        if command.args.len() != 2 {
            write_line(
                writer,
                &format!("{} BAD LOGIN requires username and password", command.tag),
            )
            .await?;
            return Ok(());
        }
        self.finish_authentication(
            &command.tag,
            &command.args[0],
            &command.args[1],
            "LOGIN",
            writer,
        )
        .await
    }

    async fn authenticate_sasl(
        &mut self,
        command: &ParsedCommand,
        reader: &mut ClientReader,
        writer: &mut ClientWriter,
    ) -> Result<()> {
        if self.user.is_some() {
            write_line(
                writer,
                &format!("{} BAD already authenticated", command.tag),
            )
            .await?;
            return Ok(());
        }
        if !command
            .args
            .first()
            .is_some_and(|mechanism| mechanism.eq_ignore_ascii_case("PLAIN"))
            || command.args.len() > 2
        {
            write_line(
                writer,
                &format!(
                    "{} BAD [UNSUPPORTED] only AUTHENTICATE PLAIN is supported",
                    command.tag
                ),
            )
            .await?;
            return Ok(());
        }
        let response = if let Some(initial) = command.args.get(1) {
            initial.clone()
        } else {
            write_line(writer, "+ ").await?;
            writer.flush().await?;
            let mut response = String::new();
            if reader.read_line(&mut response).await? == 0 {
                return Ok(());
            }
            response.trim_end_matches(['\r', '\n']).to_string()
        };
        let credentials = parse_plain_credentials(&response);
        let Some((username, password)) = credentials else {
            write_line(
                writer,
                &format!("{} BAD invalid SASL PLAIN response", command.tag),
            )
            .await?;
            return Ok(());
        };
        self.finish_authentication(&command.tag, &username, &password, "AUTHENTICATE", writer)
            .await
    }

    async fn finish_authentication(
        &mut self,
        tag: &str,
        username: &str,
        password: &str,
        command_name: &str,
        writer: &mut ClientWriter,
    ) -> Result<()> {
        let accounts = self.auth.authenticate(username, password);
        let accounts = match accounts {
            Some(accounts) => self.backend.accessible_accounts(&accounts).await?,
            None => Vec::new(),
        };
        match (!accounts.is_empty()).then_some(accounts) {
            Some(accounts) => {
                if let Some(attention) = &self.attention {
                    for account in &accounts {
                        if let Ok(name) = self.backend.account_name(*account).await {
                            attention.authentication_required_if_missing(&name).await;
                        }
                    }
                }
                self.user = Some(AuthenticatedUser { accounts });
                write_line(writer, &format!("{tag} OK {command_name} completed")).await?;
            }
            _ => {
                write_line(
                    writer,
                    &format!("{tag} NO [AUTHENTICATIONFAILED] invalid credentials"),
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn respond_error(
        &self,
        tag: &str,
        error: Error,
        writer: &mut ClientWriter,
    ) -> Result<()> {
        let response = match error {
            Error::NotFound(message) => format!("{tag} NO [NONEXISTENT] {message}"),
            Error::Unavailable(message) => format!("{tag} NO [UNAVAILABLE] {message}"),
            Error::Conflict(message) => format!("{tag} NO [CONFLICT] {message}"),
            Error::Unsupported(message) => format!("{tag} BAD [UNSUPPORTED] {message}"),
            Error::InvalidData(message) | Error::Protocol(message) => {
                format!("{tag} BAD {message}")
            }
            other => format!("{tag} NO [SERVERBUG] {other}"),
        };
        write_line(writer, &response).await
    }

    fn accounts(&self) -> &[AccountId] {
        self.user
            .as_ref()
            .map(|user| user.accounts.as_slice())
            .unwrap_or(&[])
    }

    async fn namespace(&self, command: &ParsedCommand, writer: &mut ClientWriter) -> Result<()> {
        let namespaces = self.backend.account_namespaces(self.accounts()).await?;
        let personal = if namespaces.is_empty() {
            "NIL".to_string()
        } else {
            format!(
                "({})",
                namespaces
                    .iter()
                    .map(|(prefix, delimiter)| {
                        format!("({} {})", quote(prefix), quote(delimiter))
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        };
        write_line(writer, &format!("* NAMESPACE {personal} NIL NIL")).await?;
        write_line(writer, &format!("{} OK NAMESPACE completed", command.tag)).await?;
        Ok(())
    }

    async fn list(&self, command: &ParsedCommand, writer: &mut ClientWriter) -> Result<()> {
        if command.args.len() < 2 {
            write_line(
                writer,
                &format!("{} BAD LIST requires reference and pattern", command.tag),
            )
            .await?;
            return Ok(());
        }
        let mailboxes = self.backend.list_mailboxes(self.accounts()).await?;
        let reference = &command.args[0];
        let reference = if !reference.is_empty()
            && !reference.ends_with('/')
            && !command.args[1].starts_with('/')
            && mailboxes
                .iter()
                .any(|mailbox| mailbox.local_name.starts_with(&format!("{reference}/")))
        {
            format!("{reference}/")
        } else {
            reference.clone()
        };
        let pattern = if reference.is_empty() {
            command.args[1].clone()
        } else {
            format!("{reference}{}", command.args[1])
        };
        let response_name = if command.name == "LSUB" {
            "LSUB"
        } else {
            "LIST"
        };
        let real_names = mailboxes
            .iter()
            .map(|mailbox| mailbox.local_name.as_str())
            .collect::<BTreeSet<_>>();
        let mut hierarchy_nodes = BTreeSet::new();
        for name in &real_names {
            let components = name.split('/').collect::<Vec<_>>();
            for end in 1..components.len() {
                hierarchy_nodes.insert(components[..end].join("/"));
            }
        }
        for name in hierarchy_nodes {
            if real_names.contains(name.as_str()) {
                continue;
            }
            if list_matches(&pattern, &name) {
                write_line(
                    writer,
                    &format!(
                        "* {response_name} (\\Noselect \\HasChildren) {} {}",
                        quote("/"),
                        quote(&name)
                    ),
                )
                .await?;
            }
        }
        for mailbox in &mailboxes {
            if list_matches(&pattern, &mailbox.local_name) {
                let prefix = format!("{}/", mailbox.local_name);
                let has_children = real_names
                    .range(prefix.as_str()..)
                    .next()
                    .is_some_and(|name| name.starts_with(&prefix));
                let attributes = format_mailbox_attributes(mailbox, has_children);
                write_line(
                    writer,
                    &format!(
                        "* {response_name} {} {} {}",
                        attributes,
                        quote("/"),
                        quote(&mailbox.local_name)
                    ),
                )
                .await?;
            }
        }
        write_line(writer, &format!("{} OK LIST completed", command.tag)).await?;
        Ok(())
    }

    async fn select(
        &mut self,
        command: &ParsedCommand,
        writer: &mut ClientWriter,
        read_only: bool,
    ) -> Result<()> {
        let Some(name) = command.args.first() else {
            write_line(
                writer,
                &format!("{} BAD SELECT requires a mailbox", command.tag),
            )
            .await?;
            return Ok(());
        };
        let mut scoped = self.backend.resolve_mailbox(self.accounts(), name).await?;
        self.request_sync_demand(&scoped);
        let cached_only = self.backend.is_cached_only(scoped.mailbox.account).await?;
        let needs_sync = !cached_only
            && !scoped.mailbox.local_only
            && scoped.mailbox.sync_state.last_successful.is_none()
            && self
                .backend
                .snapshot(scoped.clone())
                .await
                .map(|snapshot| snapshot.messages.is_empty())
                .unwrap_or(true);
        if needs_sync {
            self.await_sync_demand(&scoped).await;
            scoped = self.backend.resolve_mailbox(self.accounts(), name).await?;
        }
        let snapshot = self.backend.snapshot(scoped.clone()).await?;
        if !cached_only
            && !scoped.mailbox.local_only
            && snapshot.messages.is_empty()
            && scoped.mailbox.sync_state.last_successful.is_none()
            && self.sync_demand.is_some()
        {
            let reason = scoped
                .mailbox
                .sync_state
                .last_error
                .as_deref()
                .unwrap_or("the upstream mailbox has not completed a synchronization");
            return Err(Error::Unavailable(format!(
                "mailbox {} is not available yet: {reason}",
                scoped.local_name
            )));
        }
        write_line(writer, &format!("* FLAGS {SELECT_FLAGS}")).await?;
        write_line(writer, &format!("* {} EXISTS", snapshot.messages.len())).await?;
        write_line(writer, &format!("* {} RECENT", snapshot.recent)).await?;
        write_line(
            writer,
            &format!("* OK [UIDVALIDITY {}] UIDs valid", snapshot.uidvalidity),
        )
        .await?;
        write_line(
            writer,
            &format!("* OK [UIDNEXT {}] predicted next UID", snapshot.uidnext),
        )
        .await?;
        write_line(
            writer,
            &format!("* OK [PERMANENTFLAGS {PERMANENT_FLAGS}] flags permitted"),
        )
        .await?;
        self.selected_cached_only = cached_only;
        self.selected = Some(snapshot);
        self.read_only = read_only;
        let mode = if read_only { "READ-ONLY" } else { "READ-WRITE" };
        write_line(
            writer,
            &format!("{} OK [{mode}] {} completed", command.tag, command.name),
        )
        .await?;
        Ok(())
    }

    async fn append(
        &mut self,
        command: &ParsedCommand,
        content: &[u8],
        writer: &mut ClientWriter,
    ) -> Result<()> {
        let Some(name) = command.args.first() else {
            write_line(
                writer,
                &format!("{} BAD APPEND requires a mailbox", command.tag),
            )
            .await?;
            return Ok(());
        };
        let (flags, internal_date) = match parse_append_args(&command.args[1..]) {
            Ok(values) => values,
            Err(error) => {
                write_line(writer, &format!("{} BAD {error}", command.tag)).await?;
                return Ok(());
            }
        };
        let message = match self
            .backend
            .append_local_message(self.accounts(), name, flags, internal_date, content)
            .await
        {
            Ok(message) => message,
            Err(Error::Unsupported(_)) => {
                write_line(
                    writer,
                    &format!(
                        "{} NO [CANNOT] APPEND to an upstream mailbox is not supported",
                        command.tag
                    ),
                )
                .await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if self
            .selected
            .as_ref()
            .is_some_and(|snapshot| snapshot.scoped.mailbox.id == message.identity.mailbox())
        {
            let scoped = self
                .selected
                .as_ref()
                .map(|snapshot| snapshot.scoped.clone())
                .expect("selected snapshot was checked above");
            let snapshot = self.backend.snapshot(scoped).await?;
            write_line(writer, &format!("* {} EXISTS", snapshot.messages.len())).await?;
            self.selected = Some(snapshot);
        }
        write_line(
            writer,
            &format!(
                "{} OK [APPENDUID {} {}] APPEND completed",
                command.tag,
                message.identity.uidvalidity(),
                message.identity.uid()
            ),
        )
        .await?;
        Ok(())
    }

    async fn create_mailbox(
        &self,
        command: &ParsedCommand,
        writer: &mut ClientWriter,
    ) -> Result<()> {
        let Some(name) = command.args.first() else {
            write_line(
                writer,
                &format!("{} BAD CREATE requires a mailbox", command.tag),
            )
            .await?;
            return Ok(());
        };
        match self.backend.create_mailbox(self.accounts(), name).await {
            Ok(_) => {
                write_line(writer, &format!("{} OK CREATE completed", command.tag)).await?;
            }
            Err(error) => self.respond_error(&command.tag, error, writer).await?,
        }
        Ok(())
    }

    async fn delete_mailbox(
        &mut self,
        command: &ParsedCommand,
        writer: &mut ClientWriter,
    ) -> Result<()> {
        let Some(name) = command.args.first() else {
            write_line(
                writer,
                &format!("{} BAD DELETE requires a mailbox", command.tag),
            )
            .await?;
            return Ok(());
        };
        match self
            .backend
            .delete_local_mailbox(self.accounts(), name)
            .await
        {
            Ok(deleted) => {
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.scoped.mailbox.id == deleted.mailbox.id)
                {
                    self.selected = None;
                    self.read_only = false;
                    self.selected_cached_only = false;
                }
                write_line(writer, &format!("{} OK DELETE completed", command.tag)).await?;
            }
            Err(Error::Unsupported(_)) => {
                write_line(
                    writer,
                    &format!(
                        "{} NO [CANNOT] DELETE of an upstream mailbox is not supported",
                        command.tag
                    ),
                )
                .await?;
            }
            Err(error) => self.respond_error(&command.tag, error, writer).await?,
        }
        Ok(())
    }

    async fn rename_mailbox(
        &mut self,
        command: &ParsedCommand,
        writer: &mut ClientWriter,
    ) -> Result<()> {
        if command.args.len() < 2 {
            write_line(
                writer,
                &format!(
                    "{} BAD RENAME requires old and new mailbox names",
                    command.tag
                ),
            )
            .await?;
            return Ok(());
        }
        let old_id = self
            .selected
            .as_ref()
            .map(|snapshot| snapshot.scoped.mailbox.id);
        match self
            .backend
            .rename_local_mailbox(self.accounts(), &command.args[0], &command.args[1])
            .await
        {
            Ok(renamed) => {
                if old_id == Some(renamed.mailbox.id) {
                    let snapshot = self.backend.snapshot(renamed).await?;
                    self.selected = Some(snapshot);
                }
                write_line(writer, &format!("{} OK RENAME completed", command.tag)).await?;
            }
            Err(Error::Unsupported(_)) => {
                write_line(
                    writer,
                    &format!(
                        "{} NO [CANNOT] RENAME of an upstream mailbox is not supported",
                        command.tag
                    ),
                )
                .await?;
            }
            Err(error) => self.respond_error(&command.tag, error, writer).await?,
        }
        Ok(())
    }

    async fn status(&self, command: &ParsedCommand, writer: &mut ClientWriter) -> Result<()> {
        let Some(name) = command.args.first() else {
            write_line(
                writer,
                &format!("{} BAD STATUS requires a mailbox", command.tag),
            )
            .await?;
            return Ok(());
        };
        let scoped = self.backend.resolve_mailbox(self.accounts(), name).await?;
        self.request_sync_demand(&scoped);
        let snapshot = self.backend.snapshot(scoped).await?;
        let mut values = Vec::new();
        for item in command.args.iter().skip(1) {
            if item == "(" || item == ")" {
                continue;
            }
            match item.to_ascii_uppercase().as_str() {
                "MESSAGES" => values.push(format!("MESSAGES {}", snapshot.messages.len())),
                "RECENT" => values.push(format!("RECENT {}", snapshot.recent)),
                "UNSEEN" => values.push(format!("UNSEEN {}", snapshot.unseen)),
                "UIDNEXT" => values.push(format!("UIDNEXT {}", snapshot.uidnext)),
                "UIDVALIDITY" => values.push(format!("UIDVALIDITY {}", snapshot.uidvalidity)),
                other => {
                    write_line(
                        writer,
                        &format!("{} BAD [UNSUPPORTED] STATUS item {other}", command.tag),
                    )
                    .await?;
                    return Ok(());
                }
            }
        }
        write_line(
            writer,
            &format!(
                "* STATUS {} ({})",
                quote(&snapshot.scoped.local_name),
                values.join(" ")
            ),
        )
        .await?;
        write_line(writer, &format!("{} OK STATUS completed", command.tag)).await?;
        Ok(())
    }

    async fn search(
        &self,
        command: &ParsedCommand,
        writer: &mut ClientWriter,
        uid_mode: bool,
    ) -> Result<()> {
        let Some(snapshot) = self.selected.as_ref() else {
            write_line(writer, &format!("{} BAD no mailbox selected", command.tag)).await?;
            return Ok(());
        };
        let query = match parse_search(&command.args) {
            Ok(query) => query,
            Err(error) => {
                write_line(writer, &format!("{} BAD {error}", command.tag)).await?;
                return Ok(());
            }
        };
        let result = self
            .backend
            .search_messages(&snapshot.scoped, snapshot.uidvalidity, &query)
            .await?;
        let mut results = Vec::new();
        for uid in result.uids {
            if let Some(index) = snapshot
                .messages
                .iter()
                .position(|message| message.identity.uid() == uid)
            {
                results.push(if uid_mode { uid } else { index as u32 + 1 });
            }
        }
        let values = results
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        write_line(writer, &format!("* SEARCH {values}")).await?;
        if !result.complete {
            write_line(writer, "* OK [INCOMPLETE] local search may be incomplete").await?;
        }
        write_line(writer, &format!("{} OK SEARCH completed", command.tag)).await?;
        Ok(())
    }

    async fn fetch(
        &self,
        command: &ParsedCommand,
        writer: &mut ClientWriter,
        uid_mode: bool,
    ) -> Result<()> {
        let _permit =
            self.fetch_limiter.acquire().await.map_err(|_| {
                Error::Unavailable("local FETCH concurrency limit reached".to_string())
            })?;
        let Some(snapshot) = self.selected.as_ref() else {
            write_line(writer, &format!("{} BAD no mailbox selected", command.tag)).await?;
            return Ok(());
        };
        let Some((set_text, item_text)) = split_first(&command.raw_args) else {
            write_line(
                writer,
                &format!("{} BAD FETCH requires a sequence set", command.tag),
            )
            .await?;
            return Ok(());
        };
        let max = if uid_mode {
            snapshot
                .messages
                .iter()
                .map(|message| message.identity.uid())
                .max()
                .unwrap_or(0)
        } else {
            snapshot.messages.len() as u32
        };
        let set = match SequenceSet::parse(set_text, max) {
            Ok(set) => set,
            Err(error) => {
                write_line(writer, &format!("{} BAD {error}", command.tag)).await?;
                return Ok(());
            }
        };
        let items = parse_fetch_items(item_text);
        if items.is_empty() {
            write_line(writer, &format!("{} BAD FETCH requires items", command.tag)).await?;
            return Ok(());
        }

        let needs_content = items.iter().any(|item| {
            self.content_item(item)
                .is_some_and(|content| !matches!(content.section, MessageSection::Headers))
        });
        let mut selected_messages = Vec::new();
        for (index, message) in snapshot.messages.iter().enumerate() {
            let sequence = index as u32 + 1;
            let uid = message.identity.uid();
            let selected = if uid_mode {
                set.contains(uid)
            } else {
                set.contains(sequence)
            };
            if selected {
                selected_messages.push((sequence, message.clone()));
            }
        }
        if needs_content {
            for (_, message) in &mut selected_messages {
                if message.content.is_complete() {
                    continue;
                }
                match self.backend.ensure_message_content(message).await {
                    Ok(updated) => *message = updated,
                    Err(Error::Unavailable(error)) => {
                        write_line(writer, &format!("{} NO [UNAVAILABLE] {error}", command.tag))
                            .await?;
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                }
            }
        }

        for (sequence, message) in &selected_messages {
            writer
                .write_all(format!("* {sequence} FETCH (").as_bytes())
                .await?;
            let mut first = true;
            for item in &items {
                if !first {
                    writer.write_all(b" ").await?;
                }
                first = false;
                if let Some(content) = self.content_item(item) {
                    match self.stream_content(writer, message, &content).await {
                        Ok(()) => {}
                        Err(Error::Unavailable(error)) => {
                            writer.write_all(b")\r\n").await?;
                            write_line(writer, &format!("{} NO [LIMIT] {error}", command.tag))
                                .await?;
                            return Ok(());
                        }
                        Err(error) => return Err(error),
                    }
                } else {
                    let mut response = Vec::new();
                    if !self.fetch_item(message, item, &mut response)? {
                        write_line(
                            writer,
                            &format!("{} BAD [UNSUPPORTED] FETCH item {item}", command.tag),
                        )
                        .await?;
                        return Ok(());
                    }
                    writer.write_all(&response).await?;
                }
            }
            writer.write_all(b")\r\n").await?;
        }
        write_line(writer, &format!("{} OK FETCH completed", command.tag)).await?;
        Ok(())
    }

    fn fetch_item(&self, message: &Message, item: &str, response: &mut Vec<u8>) -> Result<bool> {
        let upper = item.to_ascii_uppercase();
        if upper == "UID" {
            push_text(response, &format!("UID {}", message.identity.uid()));
        } else if upper == "FLAGS" {
            push_text(response, &format!("FLAGS {}", format_flags(&message.flags)));
        } else if upper == "INTERNALDATE" {
            push_text(
                response,
                &format!(
                    "INTERNALDATE \"{}\"",
                    format_internal_date(message.internal_date)
                ),
            );
        } else if upper == "RFC822.SIZE" {
            push_text(response, &format!("RFC822.SIZE {}", message.size));
        } else if upper == "ENVELOPE" {
            push_text(
                response,
                &format!("ENVELOPE {}", format_envelope(message.envelope.as_ref())),
            );
        } else if upper == "BODYSTRUCTURE" || upper == "BODY" {
            push_text(
                response,
                &format!("BODYSTRUCTURE {}", format_bodystructure(message)),
            );
        } else if upper == "RFC822" {
            self.push_content(
                response,
                "RFC822",
                message,
                &MessageSection::Full,
                None,
                None,
            )?;
        } else if upper == "RFC822.HEADER" {
            self.push_content(
                response,
                "RFC822.HEADER",
                message,
                &MessageSection::Headers,
                None,
                None,
            )?;
        } else if upper == "RFC822.TEXT" {
            self.push_content(
                response,
                "RFC822.TEXT",
                message,
                &MessageSection::Body,
                None,
                None,
            )?;
        } else if upper.starts_with("BODY[") || upper.starts_with("BODY.PEEK[") {
            let Some((label, section, partial, header_fields)) = parse_body_item(item) else {
                return Ok(false);
            };
            self.push_content(
                response,
                &label,
                message,
                &section,
                partial,
                header_fields.as_ref(),
            )?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn content_item(&self, item: &str) -> Option<ContentItem> {
        let upper = item.to_ascii_uppercase();
        let (label, section, partial, header_fields) = if upper == "RFC822" {
            ("RFC822".to_string(), MessageSection::Full, None, None)
        } else if upper == "RFC822.HEADER" {
            (
                "RFC822.HEADER".to_string(),
                MessageSection::Headers,
                None,
                None,
            )
        } else if upper == "RFC822.TEXT" {
            ("RFC822.TEXT".to_string(), MessageSection::Body, None, None)
        } else if upper.starts_with("BODY[") || upper.starts_with("BODY.PEEK[") {
            parse_body_item(item)?
        } else {
            return None;
        };
        Some(ContentItem {
            label,
            section,
            partial,
            header_fields,
        })
    }

    async fn stream_content(
        &self,
        writer: &mut ClientWriter,
        message: &Message,
        item: &ContentItem,
    ) -> Result<()> {
        let headers_need_filter =
            matches!(item.section, MessageSection::Headers) && item.header_fields.is_some();
        if !headers_need_filter {
            if let Some(stream) = self.backend.open_section(message, &item.section)? {
                let total = stream.length;
                let (start, requested) = item
                    .partial
                    .map(|(start, length)| (start as u64, length as u64))
                    .unwrap_or((0, total));
                let start = start.min(total);
                let length = requested.min(total - start);
                let label = if item.partial.is_some() {
                    format!("{}<{start}>", item.label)
                } else {
                    item.label.clone()
                };
                writer
                    .write_all(format!("{label} {{{length}}}\r\n").as_bytes())
                    .await?;
                let mut reader = stream.reader;
                skip_reader(reader.as_mut(), start)?;
                copy_reader(reader.as_mut(), writer, length).await?;
                return Ok(());
            }
        }

        match self.backend.read_section(message, &item.section)? {
            StoredContent::Available(mut bytes) => {
                if bytes.len() as u64 > self.max_fetch_bytes {
                    return Err(Error::Unavailable(format!(
                        "FETCH item exceeds the {} byte buffering limit",
                        self.max_fetch_bytes
                    )));
                }
                if let (MessageSection::Headers, Some((fields, invert))) =
                    (&item.section, item.header_fields.as_ref())
                {
                    bytes = filter_headers(&bytes, fields, *invert);
                }
                let label = if let Some((start, length)) = item.partial {
                    bytes = bytes
                        .into_iter()
                        .skip(start)
                        .take(length)
                        .collect::<Vec<_>>();
                    format!("{}<{start}>", item.label)
                } else {
                    item.label.clone()
                };
                write_literal(writer, &label, &bytes).await?;
            }
            StoredContent::NotCached | StoredContent::Unsupported(_) => {
                writer
                    .write_all(format!("{} NIL", item.label).as_bytes())
                    .await?;
            }
        }
        Ok(())
    }

    fn push_content(
        &self,
        response: &mut Vec<u8>,
        label: &str,
        message: &Message,
        section: &MessageSection,
        partial: Option<(usize, usize)>,
        header_fields: Option<&HeaderFields>,
    ) -> Result<()> {
        match self.backend.read_section(message, section)? {
            StoredContent::Available(mut bytes) => {
                if let (MessageSection::Headers, Some((fields, invert))) = (section, header_fields)
                {
                    bytes = filter_headers(&bytes, fields, *invert);
                }
                let label = if let Some((start, length)) = partial {
                    bytes = bytes
                        .into_iter()
                        .skip(start)
                        .take(length)
                        .collect::<Vec<_>>();
                    format!("{label}<{start}>")
                } else {
                    label.to_string()
                };
                push_text(response, &format!("{label} {{{}}}\r\n", bytes.len()));
                response.extend_from_slice(&bytes);
            }
            StoredContent::NotCached | StoredContent::Unsupported(_) => {
                push_text(response, &format!("{label} NIL"));
            }
        }
        Ok(())
    }

    async fn store_flags(
        &mut self,
        command: &ParsedCommand,
        writer: &mut ClientWriter,
        uid_mode: bool,
    ) -> Result<()> {
        let Some(snapshot) = self.selected.clone() else {
            write_line(writer, &format!("{} BAD no mailbox selected", command.tag)).await?;
            return Ok(());
        };
        if self.read_only {
            write_line(
                writer,
                &format!("{} NO [READ-ONLY] mailbox is read-only", command.tag),
            )
            .await?;
            return Ok(());
        }
        let Some(set_text) = command.args.first() else {
            write_line(
                writer,
                &format!("{} BAD STORE requires a sequence set", command.tag),
            )
            .await?;
            return Ok(());
        };
        let uids = match resolve_uids(&snapshot, set_text, uid_mode) {
            Ok(uids) => uids,
            Err(error) => {
                write_line(writer, &format!("{} BAD {error}", command.tag)).await?;
                return Ok(());
            }
        };
        let (mode, flags, silent) = match parse_store(&command.args[1..]) {
            Ok(value) => value,
            Err(error) => {
                write_line(writer, &format!("{} BAD {error}", command.tag)).await?;
                return Ok(());
            }
        };
        let update = match FlagUpdate::new(uids, mode, flags) {
            Ok(update) => update,
            Err(error) => {
                write_line(writer, &format!("{} BAD {error}", command.tag)).await?;
                return Ok(());
            }
        };
        let updated = self
            .backend
            .update_flags(&snapshot.scoped, snapshot.uidvalidity, &update)
            .await?;
        if !silent {
            for message in &updated {
                if let Some(index) = snapshot
                    .messages
                    .iter()
                    .position(|candidate| candidate.identity.uid() == message.identity.uid())
                {
                    write_line(
                        writer,
                        &format!(
                            "* {} FETCH (UID {} FLAGS {})",
                            index + 1,
                            message.identity.uid(),
                            format_flags(&message.flags)
                        ),
                    )
                    .await?;
                }
            }
        }
        self.selected = Some(self.backend.snapshot(snapshot.scoped).await?);
        write_line(writer, &format!("{} OK STORE completed", command.tag)).await?;
        Ok(())
    }

    async fn expunge(
        &mut self,
        command: &ParsedCommand,
        writer: &mut ClientWriter,
        uid_mode: bool,
    ) -> Result<()> {
        let Some(snapshot) = self.selected.clone() else {
            write_line(writer, &format!("{} BAD no mailbox selected", command.tag)).await?;
            return Ok(());
        };
        if self.read_only {
            write_line(
                writer,
                &format!("{} NO [READ-ONLY] mailbox is read-only", command.tag),
            )
            .await?;
            return Ok(());
        }
        let uids = if uid_mode {
            let Some(set_text) = command.args.first() else {
                write_line(
                    writer,
                    &format!("{} BAD UID EXPUNGE requires a UID set", command.tag),
                )
                .await?;
                return Ok(());
            };
            match resolve_uids(&snapshot, set_text, true) {
                Ok(uids) => Some(uids),
                Err(error) => {
                    write_line(writer, &format!("{} BAD {error}", command.tag)).await?;
                    return Ok(());
                }
            }
        } else {
            None
        };
        let removed = self
            .backend
            .expunge(&snapshot.scoped, snapshot.uidvalidity, uids)
            .await?;
        for uid in &removed {
            if let Some(index) = snapshot
                .messages
                .iter()
                .position(|message| message.identity.uid() == *uid)
            {
                write_line(writer, &format!("* {} EXPUNGE", index + 1)).await?;
            }
        }
        self.selected = Some(self.backend.snapshot(snapshot.scoped).await?);
        write_line(writer, &format!("{} OK EXPUNGE completed", command.tag)).await?;
        Ok(())
    }

    async fn copy_move(
        &mut self,
        command: &ParsedCommand,
        writer: &mut ClientWriter,
        uid_mode: bool,
        move_messages: bool,
    ) -> Result<()> {
        let Some(snapshot) = self.selected.clone() else {
            write_line(writer, &format!("{} BAD no mailbox selected", command.tag)).await?;
            return Ok(());
        };
        if self.read_only {
            write_line(
                writer,
                &format!("{} NO [READ-ONLY] mailbox is read-only", command.tag),
            )
            .await?;
            return Ok(());
        }
        if command.args.len() < 2 {
            write_line(
                writer,
                &format!(
                    "{} BAD {} requires a sequence set and destination mailbox",
                    command.tag, command.name
                ),
            )
            .await?;
            return Ok(());
        }
        let uids = match resolve_uids(&snapshot, &command.args[0], uid_mode) {
            Ok(uids) => uids,
            Err(error) => {
                write_line(writer, &format!("{} BAD {error}", command.tag)).await?;
                return Ok(());
            }
        };
        let destination = match self
            .backend
            .resolve_mailbox(self.accounts(), &command.args[1])
            .await
        {
            Ok(destination) => destination,
            Err(error) => {
                self.respond_error(&command.tag, error, writer).await?;
                return Ok(());
            }
        };
        let source_removed = match self
            .backend
            .transfer(
                &snapshot.scoped,
                snapshot.uidvalidity,
                &destination,
                &uids,
                move_messages,
            )
            .await
        {
            Ok(source_removed) => source_removed,
            Err(error @ Error::Unsupported(_)) => {
                write_line(writer, &format!("{} NO [CANNOT] {error}", command.tag)).await?;
                return Ok(());
            }
            Err(error) => {
                self.respond_error(&command.tag, error, writer).await?;
                return Ok(());
            }
        };
        if source_removed {
            for uid in &uids {
                if let Some(index) = snapshot
                    .messages
                    .iter()
                    .position(|message| message.identity.uid() == *uid)
                {
                    write_line(writer, &format!("* {} EXPUNGE", index + 1)).await?;
                }
            }
            self.selected = Some(self.backend.snapshot(snapshot.scoped).await?);
        }
        write_line(
            writer,
            &format!(
                "{} OK {} completed",
                command.tag,
                if move_messages { "MOVE" } else { "COPY" }
            ),
        )
        .await?;
        Ok(())
    }

    async fn uid(&mut self, command: &ParsedCommand, writer: &mut ClientWriter) -> Result<()> {
        let Some(subcommand) = command.args.first() else {
            write_line(
                writer,
                &format!("{} BAD UID requires a subcommand", command.tag),
            )
            .await?;
            return Ok(());
        };
        let nested_name = subcommand.to_ascii_uppercase();
        if self.selected_cached_only && !matches!(nested_name.as_str(), "FETCH" | "SEARCH") {
            write_line(
                writer,
                &format!(
                    "{} NO [CANNOT] UID {} is not allowed on a cached-only account",
                    command.tag, nested_name
                ),
            )
            .await?;
            return Ok(());
        }
        let mut nested = command.clone();
        nested.name = nested_name;
        nested.raw_args = command
            .raw_args
            .split_once(char::is_whitespace)
            .map(|(_, rest)| rest.trim_start().to_string())
            .unwrap_or_default();
        nested.args = command.args.iter().skip(1).cloned().collect();
        match nested.name.as_str() {
            "FETCH" => self.fetch(&nested, writer, true).await,
            "SEARCH" => self.search(&nested, writer, true).await,
            "STORE" => self.store_flags(&nested, writer, true).await,
            "COPY" => self.copy_move(&nested, writer, true, false).await,
            "MOVE" => self.copy_move(&nested, writer, true, true).await,
            "EXPUNGE" => self.expunge(&nested, writer, true).await,
            other => {
                write_line(
                    writer,
                    &format!("{} BAD [UNSUPPORTED] UID {other}", command.tag),
                )
                .await?;
                Ok(())
            }
        }
    }

    async fn idle(
        &mut self,
        tag: &str,
        reader: &mut ClientReader,
        writer: &mut ClientWriter,
    ) -> Result<Action> {
        let Some(selected) = self.selected.as_ref() else {
            write_line(writer, &format!("{tag} BAD no mailbox selected")).await?;
            return Ok(Action::Continue);
        };
        let scoped = selected.scoped.clone();
        let mut exists = selected.messages.len();
        write_line(writer, "+ idling").await?;
        writer.flush().await?;
        let mut ticker = interval(Duration::from_secs(1));
        loop {
            let mut line = String::new();
            tokio::select! {
                result = reader.read_line(&mut line) => {
                    let count = result?;
                    if count == 0 {
                        return Ok(Action::Close);
                    }
                    if line.trim().eq_ignore_ascii_case("DONE") {
                        break;
                    }
                    write_line(writer, &format!("{tag} BAD expected DONE")).await?;
                    break;
                }
                _ = ticker.tick() => {
                    if let Ok(snapshot) = self.backend.snapshot(scoped.clone()).await {
                        if snapshot.messages.len() != exists {
                            exists = snapshot.messages.len();
                            write_line(writer, &format!("* {exists} EXISTS")).await?;
                            write_line(writer, &format!("* {} RECENT", snapshot.recent)).await?;
                            writer.flush().await?;
                        }
                    }
                }
            }
        }
        write_line(writer, &format!("{tag} OK IDLE terminated")).await?;
        writer.flush().await?;
        Ok(Action::Continue)
    }
}

fn skip_reader(reader: &mut dyn Read, mut bytes: u64) -> Result<()> {
    let mut buffer = [0u8; 8192];
    while bytes > 0 {
        let want = buffer.len().min(bytes as usize);
        let read = reader
            .read(&mut buffer[..want])
            .map_err(|error| Error::Storage(format!("read message content: {error}")))?;
        if read == 0 {
            return Err(Error::Storage(
                "message content ended before its declared length".to_string(),
            ));
        }
        bytes -= read as u64;
    }
    Ok(())
}

async fn copy_reader(
    reader: &mut (dyn Read + Send),
    writer: &mut ClientWriter,
    mut remaining: u64,
) -> Result<()> {
    let mut buffer = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = buffer.len().min(remaining as usize);
        let read = reader
            .read(&mut buffer[..want])
            .map_err(|error| Error::Storage(format!("read message content: {error}")))?;
        if read == 0 {
            return Err(Error::Storage(
                "message content ended before its declared length".to_string(),
            ));
        }
        writer.write_all(&buffer[..read]).await?;
        remaining -= read as u64;
    }
    Ok(())
}

async fn write_literal(writer: &mut ClientWriter, label: &str, bytes: &[u8]) -> Result<()> {
    writer
        .write_all(format!("{label} {{{}}}\r\n", bytes.len()).as_bytes())
        .await?;
    writer.write_all(bytes).await?;
    Ok(())
}

fn push_text(response: &mut Vec<u8>, text: &str) {
    response.extend_from_slice(text.as_bytes());
}

fn parse_plain_credentials(response: &str) -> Option<(String, String)> {
    use base64::Engine;

    let decoded = base64::engine::general_purpose::STANDARD
        .decode(response.trim())
        .ok()?;
    let mut fields = decoded.splitn(3, |byte| *byte == 0);
    let authzid = fields.next()?;
    let username = fields.next()?;
    let password = fields.next()?;
    if username.is_empty() || (!authzid.is_empty() && authzid != username) {
        return None;
    }
    Some((
        String::from_utf8(username.to_vec()).ok()?,
        String::from_utf8(password.to_vec()).ok()?,
    ))
}

async fn write_line(writer: &mut ClientWriter, line: &str) -> Result<()> {
    writer.write_all(line.as_bytes()).await?;
    writer.write_all(b"\r\n").await?;
    Ok(())
}

struct Literal {
    length: u64,
    non_synchronizing: bool,
    prefix: String,
}

fn parse_literal(line: &str) -> std::result::Result<Option<Literal>, String> {
    parse_literal_with_prefix(line, false)
}

fn parse_literal_continuation(line: &str) -> std::result::Result<Option<Literal>, String> {
    parse_literal_with_prefix(line, true)
}

fn parse_literal_with_prefix(
    line: &str,
    allow_empty_prefix: bool,
) -> std::result::Result<Option<Literal>, String> {
    let line = line.trim_end_matches(['\r', '\n']);
    let Some(start) = line.rfind('{') else {
        return Ok(None);
    };
    let Some(value) = line[start..]
        .strip_prefix('{')
        .and_then(|value| value.strip_suffix('}'))
    else {
        return Err("malformed literal length".to_string());
    };
    let (digits, non_synchronizing) = match value.strip_suffix('+') {
        Some(digits) => (digits, true),
        None => (value, false),
    };
    if digits.is_empty() || !digits.chars().all(|character| character.is_ascii_digit()) {
        return Err("malformed literal length".to_string());
    }
    let length = digits
        .parse::<u64>()
        .map_err(|_| "literal length is too large".to_string())?;
    let prefix = line[..start].to_string();
    if !allow_empty_prefix && prefix.trim().is_empty() {
        return Err("literal has no command".to_string());
    }
    Ok(Some(Literal {
        length,
        non_synchronizing,
        prefix,
    }))
}

async fn read_literal(
    reader: &mut ClientReader,
    writer: &mut ClientWriter,
    literal: &Literal,
    limit: u64,
    tag: &str,
) -> Result<Option<Vec<u8>>> {
    let Some(content) = read_literal_payload(reader, writer, literal, limit, tag).await? else {
        return Ok(None);
    };
    consume_literal_terminator(reader).await?;
    Ok(Some(content))
}

async fn read_literal_payload(
    reader: &mut ClientReader,
    writer: &mut ClientWriter,
    literal: &Literal,
    limit: u64,
    tag: &str,
) -> Result<Option<Vec<u8>>> {
    if literal.length > limit {
        if literal.non_synchronizing {
            discard_literal(reader, literal.length).await?;
        }
        write_line(
            writer,
            &format!("{tag} NO [LIMIT] literal exceeds the {limit} byte limit"),
        )
        .await?;
        return Ok(None);
    }
    if !literal.non_synchronizing {
        write_line(writer, "+ Ready for literal data").await?;
        writer.flush().await?;
    }
    let length = usize::try_from(literal.length)
        .map_err(|_| Error::InvalidData("literal length is too large".to_string()))?;
    let mut content = vec![0u8; length];
    reader.read_exact(&mut content).await?;
    Ok(Some(content))
}

async fn read_literal_command(
    mut literal: Literal,
    reader: &mut ClientReader,
    writer: &mut ClientWriter,
    limit: u64,
    tag: &str,
) -> Result<Option<ParsedCommand>> {
    let mut command = literal.prefix.clone();
    let mut total = 0u64;
    loop {
        let Some(content) = read_literal_payload(reader, writer, &literal, limit, tag).await?
        else {
            return Ok(None);
        };
        total = total.saturating_add(content.len() as u64);
        if total > limit {
            write_line(
                writer,
                &format!("{tag} NO [LIMIT] command literals exceed the {limit} byte limit"),
            )
            .await?;
            return Ok(None);
        }
        let remainder = read_literal_remainder(reader).await?;
        let text = match String::from_utf8(content) {
            Ok(text) => text,
            Err(_) => {
                if let Ok(Some(next)) = parse_literal_continuation(&remainder) {
                    if next.non_synchronizing {
                        discard_literal(reader, next.length).await?;
                    }
                }
                write_line(
                    writer,
                    &format!("{tag} BAD [INVALID] literal is not valid UTF-8"),
                )
                .await?;
                return Ok(None);
            }
        };
        command.push_str(&quote_literal(&text));
        match parse_literal_continuation(&remainder) {
            Ok(Some(next)) => {
                command.push_str(&next.prefix);
                literal = next;
            }
            Ok(None) => {
                command.push_str(&remainder);
                break;
            }
            Err(error) => {
                write_line(writer, &format!("{tag} BAD {error}")).await?;
                return Ok(None);
            }
        }
    }
    match parse(&command) {
        Ok(command) => Ok(Some(command)),
        Err(error) => {
            write_line(writer, &format!("{tag} BAD {error}")).await?;
            Ok(None)
        }
    }
}

async fn read_literal_remainder(reader: &mut ClientReader) -> Result<String> {
    let mut trailing = String::new();
    let count = reader.read_line(&mut trailing).await?;
    if count == 0 || !trailing.ends_with('\n') {
        return Err(Error::Protocol(
            "literal was not followed by a line ending".to_string(),
        ));
    }
    Ok(trailing.trim_end_matches(['\r', '\n']).to_string())
}

fn quote_literal(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        if character == '"' || character == '\\' {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted.push('"');
    quoted
}

async fn discard_literal(reader: &mut ClientReader, length: u64) -> Result<()> {
    let mut remaining = length;
    let mut buffer = [0u8; 8192];
    while remaining > 0 {
        let chunk = usize::try_from(remaining.min(buffer.len() as u64))
            .map_err(|_| Error::InvalidData("literal length is too large".to_string()))?;
        reader.read_exact(&mut buffer[..chunk]).await?;
        remaining -= chunk as u64;
    }
    consume_literal_terminator(reader).await
}

async fn consume_literal_terminator(reader: &mut ClientReader) -> Result<()> {
    let mut trailing = String::new();
    reader.read_line(&mut trailing).await?;
    if !trailing.is_empty() && trailing != "\r\n" && trailing != "\n" {
        return Err(Error::Protocol(
            "literal was not followed by a line ending".to_string(),
        ));
    }
    Ok(())
}

fn parse_append_args(args: &[String]) -> std::result::Result<(Flags, Option<i64>), String> {
    let mut flags = Flags::default();
    let mut index = 0;
    if args.first().is_some_and(|value| value == "(") {
        let end = args
            .iter()
            .position(|value| value == ")")
            .ok_or_else(|| "unterminated APPEND flag list".to_string())?;
        flags = parse_flags(&args[1..end])?;
        index = end + 1;
    }
    let internal_date = match args.get(index) {
        Some(value) => {
            let date = value
                .split_whitespace()
                .next()
                .ok_or_else(|| "invalid APPEND date".to_string())?;
            Some(parse_imap_date(date).ok_or_else(|| "invalid APPEND date".to_string())?)
        }
        None => None,
    };
    if index + usize::from(internal_date.is_some()) < args.len() {
        return Err("unexpected arguments after APPEND date".to_string());
    }
    Ok((flags, internal_date))
}

fn format_mailbox_attributes(mailbox: &ScopedMailbox, has_children: bool) -> String {
    let mut attributes = Vec::new();
    if let Some(special_use) = mailbox
        .mailbox
        .attributes
        .special_use
        .map(crate::mailbox::SpecialUse::as_attribute)
        .or_else(|| special_use_attribute(&mailbox.local_name))
    {
        attributes.push(special_use);
    }
    if mailbox.mailbox.attributes.no_select {
        attributes.push("\\Noselect");
    }
    if mailbox.mailbox.attributes.marked {
        attributes.push("\\Marked");
    }
    if mailbox.mailbox.attributes.has_children || has_children {
        attributes.push("\\HasChildren");
    }
    if mailbox.mailbox.attributes.has_no_children {
        attributes.push("\\HasNoChildren");
    }
    format!("({})", attributes.join(" "))
}

fn special_use_attribute(local_name: &str) -> Option<&'static str> {
    let components = local_name.split('/').collect::<Vec<_>>();
    let skip = usize::from(components.len() > 1);
    for component in components[skip..].iter().rev() {
        let name = component.trim().to_lowercase();
        let normalized = name
            .split_whitespace()
            .filter(|token| {
                !matches!(
                    *token,
                    "item"
                        | "items"
                        | "element"
                        | "elements"
                        | "elemente"
                        | "éléments"
                        | "elementos"
                        | "elementi"
                        | "berichten"
                        | "messages"
                        | "mail"
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        for candidate in [name.as_str(), normalized.as_str()] {
            let special_use = match candidate {
                "sent"
                | "sent items"
                | "sent mail"
                | "sent messages"
                | "sent objects"
                | "sent elements"
                | "gesendet"
                | "gesendete"
                | "envoyés"
                | "envoyes"
                | "éléments envoyés"
                | "eléments envoyés"
                | "éléments envoyes"
                | "eléments envoyes"
                | "elements envoyes"
                | "enviados"
                | "elementos enviados"
                | "correo enviado"
                | "posta inviata"
                | "elementi inviati"
                | "inviati"
                | "verzonden"
                | "verzonden items"
                | "verzonden berichten"
                | "verstuurd"
                | "itens enviados"
                | "отправленные"
                | "отправленные элементы"
                | "送信済み"
                | "送信済みアイテム"
                | "已发送"
                | "已发送邮件"
                | "已傳送"
                | "寄件備份"
                | "보낸편지함"
                | "보낸 편지함"
                | "보낸 항목" => "\\Sent",
                "drafts" | "draft" | "entwürfe" | "entwurf" | "brouillons" | "borradores"
                | "bozze" | "concepten" | "черновики" | "下書き" | "임시보관함" | "草稿"
                | "已草稿" => "\\Drafts",
                "trash" | "deleted" | "deleted items" | "papierkorb" | "corbeille" | "papelera"
                | "cestino" | "prullenbak" | "корзина" | "ゴミ箱" | "휴지통" | "已删除" => {
                    "\\Trash"
                }
                "junk" | "spam" | "junk e-mail" | "junk email" | "bulk" | "bulk mail"
                | "unerwünscht" | "indésirables" | "correo no deseado" | "posta indesiderata"
                | "ongewenst" | "спам" | "迷惑メール" | "스팸" => "\\Junk",
                _ => continue,
            };
            return Some(special_use);
        }
    }
    None
}

fn resolve_uids(
    snapshot: &MailboxSnapshot,
    set_text: &str,
    uid_mode: bool,
) -> std::result::Result<Vec<u32>, String> {
    if uid_mode {
        let available = snapshot
            .messages
            .iter()
            .map(|message| message.identity.uid())
            .collect::<std::collections::BTreeSet<_>>();
        let max = available.iter().next_back().copied().unwrap_or(0);
        return SequenceSet::parse(set_text, max).map(|set| {
            available
                .into_iter()
                .filter(|uid| set.contains(*uid))
                .collect()
        });
    }
    let set = SequenceSet::parse(set_text, snapshot.messages.len() as u32)?;
    Ok((1..=snapshot.messages.len() as u32)
        .filter(|sequence| set.contains(*sequence))
        .filter_map(|sequence| {
            snapshot
                .messages
                .get(sequence as usize - 1)
                .map(|message| message.identity.uid())
        })
        .collect())
}

fn parse_store(args: &[String]) -> std::result::Result<(FlagUpdateMode, Flags, bool), String> {
    let Some(item) = args.first() else {
        return Err("STORE requires a data item".to_string());
    };
    let mut upper = item.to_ascii_uppercase();
    let silent = upper.ends_with(".SILENT");
    if silent {
        upper.truncate(upper.len() - ".SILENT".len());
    }
    let mode = match upper.as_str() {
        "FLAGS" => FlagUpdateMode::Replace,
        "+FLAGS" => FlagUpdateMode::Add,
        "-FLAGS" => FlagUpdateMode::Remove,
        other => return Err(format!("unsupported STORE item {other}")),
    };
    Ok((mode, parse_flags(&args[1..])?, silent))
}

fn parse_flags(args: &[String]) -> std::result::Result<Flags, String> {
    let mut flags = Flags::default();
    for value in args {
        if value == "(" || value == ")" {
            continue;
        }
        match value.to_ascii_uppercase().as_str() {
            "\\SEEN" => flags.seen = true,
            "\\ANSWERED" => flags.answered = true,
            "\\FLAGGED" => flags.flagged = true,
            "\\DELETED" => flags.deleted = true,
            "\\DRAFT" => flags.draft = true,
            "\\RECENT" => flags.recent = true,
            _ => {
                flags.keywords.insert(value.clone());
            }
        }
    }
    Ok(flags)
}

fn list_matches(pattern: &str, name: &str) -> bool {
    fn matches(pattern: &[char], name: &[char]) -> bool {
        match pattern.split_first() {
            None => name.is_empty(),
            Some(('*', rest)) => (0..=name.len()).any(|index| matches(rest, &name[index..])),
            Some(('%', rest)) => (0..=name.len())
                .any(|index| !name[..index].contains(&'/') && matches(rest, &name[index..])),
            Some((character, rest)) => name
                .split_first()
                .is_some_and(|(next, remaining)| next == character && matches(rest, remaining)),
        }
    }
    matches(
        &pattern.chars().collect::<Vec<_>>(),
        &name.chars().collect::<Vec<_>>(),
    )
}

fn parse_search(args: &[String]) -> std::result::Result<SearchQuery, String> {
    let mut filters = Vec::new();
    let mut uid_range = None;
    let mut index = 0;
    while index < args.len() {
        let key = args[index].to_ascii_uppercase();
        index += 1;
        match key.as_str() {
            "(" | ")" => {}
            "CHARSET" => {
                let charset = args
                    .get(index)
                    .ok_or_else(|| "CHARSET requires a value".to_string())?;
                if !charset.eq_ignore_ascii_case("UTF-8")
                    && !charset.eq_ignore_ascii_case("US-ASCII")
                {
                    return Err(format!("unsupported charset {charset}"));
                }
                index += 1;
            }
            "ALL" => filters.push(SearchFilter::All),
            "UNSEEN" => filters.push(SearchFilter::Unseen),
            "SEEN" => filters.push(SearchFilter::Seen),
            "FLAGGED" => filters.push(SearchFilter::Flagged),
            "DELETED" => filters.push(SearchFilter::Deleted),
            "DRAFT" => filters.push(SearchFilter::Draft),
            "ANSWERED" => filters.push(SearchFilter::Answered),
            "RECENT" => filters.push(SearchFilter::Recent),
            "FROM" | "TO" | "CC" | "SUBJECT" | "BODY" => {
                let value = args
                    .get(index)
                    .ok_or_else(|| format!("{key} requires a value"))?
                    .clone();
                index += 1;
                filters.push(match key.as_str() {
                    "FROM" => SearchFilter::From(value),
                    "TO" => SearchFilter::To(value),
                    "CC" => SearchFilter::Cc(value),
                    "SUBJECT" => SearchFilter::Subject(value),
                    _ => SearchFilter::Body(value),
                });
            }
            "HEADER" => {
                let name = args
                    .get(index)
                    .ok_or_else(|| "HEADER requires a name".to_string())?
                    .clone();
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "HEADER requires a value".to_string())?
                    .clone();
                index += 2;
                filters.push(SearchFilter::Header { name, value });
            }
            "SINCE" | "BEFORE" | "ON" => {
                let value = args
                    .get(index)
                    .ok_or_else(|| format!("{key} requires a date"))?;
                index += 1;
                let date = parse_imap_date(value).ok_or_else(|| format!("invalid date {value}"))?;
                filters.push(match key.as_str() {
                    "SINCE" => SearchFilter::Since(date),
                    "BEFORE" => SearchFilter::Before(date),
                    _ => SearchFilter::On(date),
                });
            }
            "LARGER" | "SMALLER" => {
                let value = args
                    .get(index)
                    .ok_or_else(|| format!("{key} requires a size"))?;
                index += 1;
                let size = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid size {value}"))?;
                filters.push(if key == "LARGER" {
                    SearchFilter::Larger(size)
                } else {
                    SearchFilter::Smaller(size)
                });
            }
            "KEYWORD" | "UNKEYWORD" => {
                let value = args
                    .get(index)
                    .ok_or_else(|| format!("{key} requires a keyword"))?
                    .clone();
                index += 1;
                filters.push(if key == "KEYWORD" {
                    SearchFilter::Keyword(value)
                } else {
                    SearchFilter::Unkeyword(value)
                });
            }
            "UID" => {
                let value = args
                    .get(index)
                    .ok_or_else(|| "UID requires a set".to_string())?;
                index += 1;
                let set = SequenceSet::parse(value, u32::MAX)?;
                if let Some((min, max)) = set.bounds() {
                    uid_range = Some(
                        crate::mailbox::UidRange::new(min, max)
                            .map_err(|error| error.to_string())?,
                    );
                }
            }
            other => return Err(format!("unsupported search key {other}")),
        }
    }
    if filters.is_empty() && uid_range.is_none() {
        return Err("SEARCH requires at least one key".to_string());
    }
    if filters.is_empty() {
        filters.push(SearchFilter::All);
    }
    SearchQuery::new(filters, uid_range).map_err(|error| error.to_string())
}

type HeaderFields = (Vec<String>, bool);
type ParsedBodyItem = (
    String,
    MessageSection,
    Option<(usize, usize)>,
    Option<HeaderFields>,
);

fn parse_header_fields(section: &str) -> Option<Vec<String>> {
    let start = section.find('(')?;
    let end = section.rfind(')')?;
    let fields = section[start + 1..end]
        .split_whitespace()
        .map(|field| field.trim().to_ascii_uppercase())
        .filter(|field| !field.is_empty())
        .collect::<Vec<_>>();
    (!fields.is_empty()).then_some(fields)
}

fn parse_body_item(item: &str) -> Option<ParsedBodyItem> {
    let upper = item.to_ascii_uppercase();
    let prefix = if upper.starts_with("BODY.PEEK[") {
        "BODY.PEEK["
    } else if upper.starts_with("BODY[") {
        "BODY["
    } else {
        return None;
    };
    let section_start = prefix.len();
    let section_end = item[section_start..].find(']')? + section_start;
    let section_text = &item[section_start..section_end];
    let suffix = &item[section_end + 1..];
    let partial = if suffix.is_empty() {
        None
    } else {
        let inner = suffix.strip_prefix('<')?.strip_suffix('>')?;
        let (start, length) = inner.split_once('.')?;
        Some((start.parse().ok()?, length.parse().ok()?))
    };
    let section_upper = section_text.to_ascii_uppercase();
    let (section, header_fields) = if section_upper.is_empty() {
        (MessageSection::Full, None)
    } else if section_upper == "HEADER" {
        (MessageSection::Headers, None)
    } else if section_upper == "TEXT" {
        (MessageSection::Body, None)
    } else if section_upper.starts_with("HEADER.FIELDS.NOT") {
        (
            MessageSection::Headers,
            Some((parse_header_fields(section_text)?, true)),
        )
    } else if section_upper.starts_with("HEADER.FIELDS") {
        (
            MessageSection::Headers,
            Some((parse_header_fields(section_text)?, false)),
        )
    } else if section_upper
        .chars()
        .all(|character| character.is_ascii_digit() || character == '.')
    {
        (MessageSection::MimePart(section_upper), None)
    } else {
        return None;
    };
    Some((
        format!("BODY[{section_text}]"),
        section,
        partial,
        header_fields,
    ))
}

fn filter_headers(headers: &[u8], fields: &[String], invert: bool) -> Vec<u8> {
    let mut output = Vec::new();
    let mut last_selected = false;
    for raw_line in headers.split(|byte| *byte == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            break;
        }
        if line
            .first()
            .is_some_and(|byte| *byte == b' ' || *byte == b'\t')
        {
            if last_selected {
                output.extend_from_slice(line);
                output.extend_from_slice(b"\r\n");
            }
            continue;
        }
        let name = line.split(|byte| *byte == b':').next().unwrap_or(line);
        let name = String::from_utf8_lossy(name).trim().to_ascii_uppercase();
        last_selected = fields.iter().any(|field| field == &name) != invert;
        if last_selected {
            output.extend_from_slice(line);
            output.extend_from_slice(b"\r\n");
        }
    }
    output.extend_from_slice(b"\r\n");
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailbox::{
        ContentAvailability, Mailbox, MailboxAttributes, MailboxId, MessageId, MessageIdentity,
        SyncState,
    };

    #[test]
    fn sasl_plain_requires_matching_authzid_and_three_fields() {
        let encode = |value: &[u8]| {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(value)
        };

        assert_eq!(
            parse_plain_credentials(&encode(b"\0alice\0secret")),
            Some(("alice".to_string(), "secret".to_string()))
        );
        assert_eq!(
            parse_plain_credentials(&encode(b"alice\0alice\0secret")),
            Some(("alice".to_string(), "secret".to_string()))
        );
        assert_eq!(
            parse_plain_credentials(&encode(b"bob\0alice\0secret")),
            None
        );
        assert_eq!(parse_plain_credentials(&encode(b"\0alice")), None);
        assert_eq!(parse_plain_credentials("not-base64!"), None);
    }

    #[test]
    fn list_patterns_support_star_and_percent() {
        assert!(list_matches("*", "work/INBOX"));
        assert!(list_matches("%", "work"));
        assert!(!list_matches("%", "work/INBOX"));
        assert!(list_matches("work/%", "work/INBOX"));
        assert!(!list_matches("work/%", "work/Archive/2026"));
        assert!(list_matches("work/*", "work/Archive/2026"));
    }

    fn snapshot_with_uids(uids: &[u32]) -> MailboxSnapshot {
        let mailbox = Mailbox {
            id: MailboxId::new(2),
            account: AccountId::new(1),
            remote_name: "INBOX".to_string(),
            delimiter: Some("/".to_string()),
            attributes: MailboxAttributes::default(),
            uidvalidity: Some(7),
            uidnext: uids.iter().copied().max().map(|uid| uid + 1),
            highest_modseq: None,
            sync_state: SyncState::default(),
            local_only: false,
        };
        let mut messages = uids
            .iter()
            .enumerate()
            .map(|(index, uid)| Message {
                id: MessageId::new(index as u64 + 1),
                identity: MessageIdentity::new(AccountId::new(1), MailboxId::new(2), 7, *uid)
                    .unwrap(),
                message_id: None,
                internal_date: None,
                size: 0,
                flags: Flags::default(),
                envelope: None,
                headers: None,
                mime: None,
                content: ContentAvailability::MetadataAvailable,
                storage_reference: None,
            })
            .collect::<Vec<_>>();
        messages.sort_by_key(|message| message.identity.uid());
        MailboxSnapshot {
            scoped: ScopedMailbox {
                mailbox,
                local_name: "work/INBOX".to_string(),
            },
            uidvalidity: 7,
            uidnext: 31,
            messages,
            recent: 0,
            unseen: 0,
        }
    }

    #[test]
    fn sequence_numbers_map_to_uid_order() {
        let snapshot = snapshot_with_uids(&[30, 10, 20]);
        assert_eq!(resolve_uids(&snapshot, "1,3", false).unwrap(), vec![10, 30]);
        assert_eq!(resolve_uids(&snapshot, "2:*", false).unwrap(), vec![20, 30]);
        assert_eq!(resolve_uids(&snapshot, "1", false).unwrap(), vec![10]);
    }

    #[test]
    fn uid_mode_uses_uid_values_not_positions() {
        let snapshot = snapshot_with_uids(&[30, 10, 20]);
        assert_eq!(resolve_uids(&snapshot, "15:25", true).unwrap(), vec![20]);
        assert_eq!(resolve_uids(&snapshot, "*", true).unwrap(), vec![30]);
        assert_eq!(
            resolve_uids(&snapshot, "10,30", true).unwrap(),
            vec![10, 30]
        );
    }

    #[test]
    fn sequence_sets_reject_zero_and_unknown_values() {
        let snapshot = snapshot_with_uids(&[10, 20]);
        assert!(resolve_uids(&snapshot, "0", false).is_err());
        assert!(resolve_uids(&snapshot, "99", false).unwrap().is_empty());
        assert!(resolve_uids(&snapshot, "99", true).unwrap().is_empty());
    }

    #[test]
    fn body_items_parse_sections_and_partials() {
        assert_eq!(
            parse_body_item("BODY.PEEK[HEADER]"),
            Some((
                "BODY[HEADER]".to_string(),
                MessageSection::Headers,
                None,
                None
            ))
        );
        assert_eq!(
            parse_body_item("BODY[]<0.10>"),
            Some((
                "BODY[]".to_string(),
                MessageSection::Full,
                Some((0, 10)),
                None
            ))
        );
        assert_eq!(
            parse_body_item("BODY.PEEK[HEADER.FIELDS (SUBJECT FROM)]"),
            Some((
                "BODY[HEADER.FIELDS (SUBJECT FROM)]".to_string(),
                MessageSection::Headers,
                None,
                Some((vec!["SUBJECT".to_string(), "FROM".to_string()], false))
            ))
        );
        assert_eq!(
            parse_body_item("BODY[HEADER.FIELDS.NOT (DATE)]"),
            Some((
                "BODY[HEADER.FIELDS.NOT (DATE)]".to_string(),
                MessageSection::Headers,
                None,
                Some((vec!["DATE".to_string()], true))
            ))
        );
    }

    #[test]
    fn special_use_names_are_case_insensitive_and_localized() {
        assert_eq!(special_use_attribute("work/Sent"), Some("\\Sent"));
        assert_eq!(special_use_attribute("work/sent items"), Some("\\Sent"));
        assert_eq!(special_use_attribute("work/Gesendet"), Some("\\Sent"));
        assert_eq!(
            special_use_attribute("work/Gesendete Elemente"),
            Some("\\Sent")
        );
        assert_eq!(
            special_use_attribute("work/Éléments envoyés"),
            Some("\\Sent")
        );
        assert_eq!(
            special_use_attribute("work/Elementos enviados"),
            Some("\\Sent")
        );
        assert_eq!(special_use_attribute("work/INBOX/Sent"), Some("\\Sent"));
        assert_eq!(special_use_attribute("work/Sent/Items"), Some("\\Sent"));
        assert_eq!(special_use_attribute("work/DRAFTS"), Some("\\Drafts"));
        assert_eq!(special_use_attribute("work/Brouillons"), Some("\\Drafts"));
        assert_eq!(special_use_attribute("work/Trash"), Some("\\Trash"));
        assert_eq!(special_use_attribute("work/Papierkorb"), Some("\\Trash"));
        assert_eq!(special_use_attribute("work/Junk E-mail"), Some("\\Junk"));
        assert_eq!(special_use_attribute("work/Spam"), Some("\\Junk"));
        assert_eq!(special_use_attribute("work/Archive"), None);
    }

    #[test]
    fn search_parser_rejects_unsupported_keys() {
        assert!(parse_search(&["ALL".to_string()]).is_ok());
        assert!(parse_search(&["X-UNKNOWN".to_string()]).is_err());
    }
}
