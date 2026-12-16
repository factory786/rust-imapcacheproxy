//! Dedicated internal IMAP listener exposing the M1-service contract.
//!
//! The listener is a control plane. It is disabled by default, binds to a
//! loopback address, and requires a token that is independent of client IMAP
//! passwords. It never connects upstream.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex};
use tokio::task::{JoinHandle, JoinSet};

use crate::config::SyncToken;
use crate::error::{Error, Result};
use crate::mailbox::{AccountId, MailboxId, MessageId};
use crate::server::command::{parse, ParsedCommand};
use crate::service::MailboxService;

use super::protocol::{
    SyncErrorKind, SyncOutcome, SyncRequest, SyncRequestEnvelope, SyncResponse, SYNC_CAPABILITY,
    SYNC_VERSION,
};

const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_IDEMPOTENCY_ENTRIES: usize = 4096;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct SyncServerConfig {
    pub listen: SocketAddr,
    pub token: SyncToken,
    pub max_literal_bytes: u64,
}

/// A running internal synchronization listener.
pub struct SyncServerHandle {
    pub local_addr: SocketAddr,
    task: Option<JoinHandle<()>>,
    shutdown: watch::Sender<bool>,
}

impl SyncServerHandle {
    pub fn abort(&self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }

    pub async fn shutdown(mut self) -> Result<()> {
        let _ = self.shutdown.send(true);
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        task.await
            .map_err(|error| Error::Network(format!("sync server task failed: {error}")))
    }

    pub async fn wait(mut self) -> Result<()> {
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        task.await
            .map_err(|error| Error::Network(format!("sync server task failed: {error}")))
    }
}

impl Drop for SyncServerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

struct ServerState {
    service: Arc<MailboxService>,
    token: SyncToken,
    max_literal_bytes: u64,
    idempotency: Mutex<HashMap<String, SyncOutcome>>,
}

/// Bind the internal synchronization listener.
pub async fn bind(
    config: SyncServerConfig,
    service: Arc<MailboxService>,
) -> Result<SyncServerHandle> {
    let listener = TcpListener::bind(config.listen)
        .await
        .map_err(|error| Error::Network(format!("bind {}: {error}", config.listen)))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| Error::Network(format!("listener address: {error}")))?;
    let state = Arc::new(ServerState {
        service,
        token: config.token,
        max_literal_bytes: config.max_literal_bytes,
        idempotency: Mutex::new(HashMap::new()),
    });
    let (shutdown, mut receiver) = watch::channel(false);
    let task = tokio::spawn(async move {
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                changed = receiver.changed() => {
                    if changed.is_err() || *receiver.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        let state = Arc::clone(&state);
                        clients.spawn(async move {
                            if let Err(error) = handle_connection(stream, state).await {
                                log::debug!("internal sync client {peer} disconnected: {error}");
                            }
                        });
                    }
                    Err(error) => {
                        log::warn!("internal sync accept failed: {error}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
            }
        }
        clients.abort_all();
        while clients.join_next().await.is_some() {}
        log::info!("internal sync listener stopped");
    });
    Ok(SyncServerHandle {
        local_addr,
        task: Some(task),
        shutdown,
    })
}

struct Command {
    parsed: ParsedCommand,
    literal: Option<Vec<u8>>,
}

async fn handle_connection(stream: tokio::net::TcpStream, state: Arc<ServerState>) -> Result<()> {
    let (read, write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut writer = BufWriter::new(write);
    let mut authenticated = false;
    loop {
        let command = match tokio::time::timeout(
            COMMAND_TIMEOUT,
            read_command(&mut reader, &mut writer, state.max_literal_bytes),
        )
        .await
        {
            Ok(result) => result?,
            Err(_) => {
                write_tagged(&mut writer, "*", "BYE", "idle timeout").await?;
                return Ok(());
            }
        };
        let Some(command) = command else {
            return Ok(());
        };
        let parsed = command.parsed;
        let tag = parsed.tag.clone();
        let name = parsed.name.as_str();
        if name == "CAPABILITY" {
            write_line(
                &mut writer,
                &format!("* CAPABILITY IMAP4rev1 {SYNC_CAPABILITY}={SYNC_VERSION}"),
            )
            .await?;
            write_tagged(&mut writer, &tag, "OK", "CAPABILITY completed").await?;
            continue;
        }
        if name == "NOOP" {
            write_tagged(&mut writer, &tag, "OK", "NOOP completed").await?;
            continue;
        }
        if name == "LOGOUT" {
            write_line(&mut writer, "* BYE logging out").await?;
            write_tagged(&mut writer, &tag, "OK", "LOGOUT completed").await?;
            return Ok(());
        }
        if name == "AUTHENTICATE" {
            if authenticate(&parsed, &state.token) {
                authenticated = true;
                write_tagged(&mut writer, &tag, "OK", "AUTHENTICATE completed").await?;
            } else {
                write_tagged(&mut writer, &tag, "NO", "[AUTHENTICATION] invalid token").await?;
            }
            continue;
        }
        if !authenticated {
            write_tagged(
                &mut writer,
                &tag,
                "NO",
                "[AUTHENTICATION] authenticate with AUTHENTICATE XSYNC first",
            )
            .await?;
            continue;
        }
        if name != "XSYNC" {
            write_tagged(&mut writer, &tag, "NO", "[INVALID] unknown command").await?;
            continue;
        }
        let Some(subcommand) = parsed.args.first() else {
            write_tagged(
                &mut writer,
                &tag,
                "NO",
                "[INVALID] missing XSYNC subcommand",
            )
            .await?;
            continue;
        };
        match subcommand.to_ascii_uppercase().as_str() {
            "VERSION" => {
                write_line(&mut writer, &format!("* XSYNC VERSION {SYNC_VERSION}")).await?;
                write_tagged(&mut writer, &tag, "OK", "VERSION completed").await?;
            }
            "REQUEST" => {
                let Some(payload) = parsed.args.get(1) else {
                    write_tagged(&mut writer, &tag, "NO", "[INVALID] missing request").await?;
                    continue;
                };
                match serde_json::from_str::<SyncRequestEnvelope>(payload) {
                    Ok(envelope) => {
                        let outcome = execute_cached(&state, envelope).await;
                        write_outcome(&mut writer, &tag, outcome).await?;
                    }
                    Err(error) => {
                        write_tagged(
                            &mut writer,
                            &tag,
                            "NO",
                            &format!(
                                "[INVALID] invalid request: {}",
                                sanitize(&error.to_string())
                            ),
                        )
                        .await?;
                    }
                }
            }
            "BATCH" => {
                let Some(payload) = parsed.args.get(1) else {
                    write_tagged(&mut writer, &tag, "NO", "[INVALID] missing batch").await?;
                    continue;
                };
                let envelopes = match serde_json::from_str::<Vec<SyncRequestEnvelope>>(payload) {
                    Ok(envelopes) => envelopes,
                    Err(error) => {
                        write_tagged(
                            &mut writer,
                            &tag,
                            "NO",
                            &format!("[INVALID] invalid batch: {}", sanitize(&error.to_string())),
                        )
                        .await?;
                        continue;
                    }
                };
                let mut outcomes = Vec::with_capacity(envelopes.len());
                for envelope in envelopes {
                    outcomes.push(execute_cached(&state, envelope).await);
                }
                match serde_json::to_string(&outcomes) {
                    Ok(json) => {
                        write_line(&mut writer, &format!("* XSYNC RESPONSES {json}")).await?;
                        write_tagged(&mut writer, &tag, "OK", "BATCH completed").await?;
                    }
                    Err(error) => {
                        write_tagged(
                            &mut writer,
                            &tag,
                            "NO",
                            &format!("[INTERNAL] encode batch: {}", sanitize(&error.to_string())),
                        )
                        .await?;
                    }
                }
            }
            "CONTENT-PUT" => {
                let Some(message_id) = parsed
                    .args
                    .get(1)
                    .and_then(|value| value.parse::<u64>().ok())
                else {
                    write_tagged(&mut writer, &tag, "NO", "[INVALID] invalid message id").await?;
                    continue;
                };
                let request_id = parsed.args.get(2).cloned();
                let Some(content) = command.literal else {
                    write_tagged(
                        &mut writer,
                        &tag,
                        "NO",
                        "[INVALID] CONTENT-PUT requires a literal",
                    )
                    .await?;
                    continue;
                };
                if let Some(request_id) = request_id.as_deref() {
                    if state.idempotency.lock().await.contains_key(request_id) {
                        write_tagged(&mut writer, &tag, "OK", "CONTENT-PUT completed").await?;
                        continue;
                    }
                }
                match state
                    .service
                    .publish_content(MessageId::new(message_id), &content)
                    .await
                {
                    Ok(_) => {
                        if let Some(request_id) = request_id {
                            remember(
                                &state,
                                request_id,
                                SyncOutcome::Ok {
                                    response: Box::new(SyncResponse::Ok),
                                },
                            )
                            .await;
                        }
                        write_tagged(&mut writer, &tag, "OK", "CONTENT-PUT completed").await?;
                    }
                    Err(error) => {
                        write_tagged(
                            &mut writer,
                            &tag,
                            "NO",
                            &format!(
                                "[{}] {}",
                                SyncErrorKind::from(&error).as_str(),
                                sanitize(&error.to_string())
                            ),
                        )
                        .await?;
                    }
                }
            }
            "CONTENT-GET" => {
                let Some(message_id) = parsed
                    .args
                    .get(1)
                    .and_then(|value| value.parse::<u64>().ok())
                else {
                    write_tagged(&mut writer, &tag, "NO", "[INVALID] invalid message id").await?;
                    continue;
                };
                match state
                    .service
                    .find_message_by_id(MessageId::new(message_id))
                    .await
                {
                    Ok(message) => match state.service.load_content(&message) {
                        Ok(Some(content)) => {
                            write_line(
                                &mut writer,
                                &format!("* XSYNC CONTENT {{{}}}", content.len()),
                            )
                            .await?;
                            writer.write_all(&content).await?;
                            writer.write_all(b"\r\n").await?;
                            writer.flush().await?;
                            write_tagged(&mut writer, &tag, "OK", "CONTENT-GET completed").await?;
                        }
                        Ok(None) => {
                            write_tagged(
                                &mut writer,
                                &tag,
                                "NO",
                                "[UNAVAILABLE] content not cached",
                            )
                            .await?;
                        }
                        Err(error) => {
                            write_tagged(
                                &mut writer,
                                &tag,
                                "NO",
                                &format!(
                                    "[{}] {}",
                                    SyncErrorKind::from(&error).as_str(),
                                    sanitize(&error.to_string())
                                ),
                            )
                            .await?;
                        }
                    },
                    Err(error) => {
                        write_tagged(
                            &mut writer,
                            &tag,
                            "NO",
                            &format!(
                                "[{}] {}",
                                SyncErrorKind::from(&error).as_str(),
                                sanitize(&error.to_string())
                            ),
                        )
                        .await?;
                    }
                }
            }
            "CLOSE" => {
                write_tagged(&mut writer, &tag, "OK", "CLOSE completed").await?;
                return Ok(());
            }
            other => {
                write_tagged(
                    &mut writer,
                    &tag,
                    "NO",
                    &format!("[INVALID] unknown XSYNC subcommand {other}"),
                )
                .await?;
            }
        }
    }
}

fn authenticate(parsed: &ParsedCommand, token: &SyncToken) -> bool {
    if parsed.args.len() != 2 || !parsed.args[0].eq_ignore_ascii_case("XSYNC") {
        return false;
    }
    constant_time_eq(token.as_str().as_bytes(), parsed.args[1].as_bytes())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}

async fn execute_cached(state: &ServerState, envelope: SyncRequestEnvelope) -> SyncOutcome {
    if let Some(request_id) = envelope.request_id.as_deref() {
        if let Some(outcome) = state.idempotency.lock().await.get(request_id).cloned() {
            return outcome;
        }
    }
    let request_id = envelope.request_id.clone();
    let outcome = execute(state, envelope.request).await;
    if let (Some(request_id), SyncOutcome::Ok { .. }) = (request_id, &outcome) {
        remember(state, request_id, outcome.clone()).await;
    }
    outcome
}

async fn remember(state: &ServerState, request_id: String, outcome: SyncOutcome) {
    let mut cache = state.idempotency.lock().await;
    if cache.len() >= MAX_IDEMPOTENCY_ENTRIES {
        cache.clear();
    }
    cache.insert(request_id, outcome);
}

async fn execute(state: &ServerState, request: SyncRequest) -> SyncOutcome {
    match execute_request(state, request).await {
        Ok(response) => SyncOutcome::Ok {
            response: Box::new(response),
        },
        Err(error) => SyncOutcome::Error {
            kind: SyncErrorKind::from(&error),
            message: error.to_string(),
        },
    }
}

async fn execute_request(state: &ServerState, request: SyncRequest) -> Result<SyncResponse> {
    let service = &state.service;
    match request {
        SyncRequest::Version => Ok(SyncResponse::Version {
            version: SYNC_VERSION,
            capability: SYNC_CAPABILITY.to_string(),
        }),
        SyncRequest::Accounts => Ok(SyncResponse::Accounts {
            accounts: service
                .list_accounts()
                .await?
                .into_iter()
                .map(Into::into)
                .collect(),
        }),
        SyncRequest::Mailboxes { account } => Ok(SyncResponse::Mailboxes {
            mailboxes: service
                .list_account_mailboxes(AccountId::new(account))
                .await?
                .into_iter()
                .map(Into::into)
                .collect(),
        }),
        SyncRequest::MailboxUpsert { account, mailbox } => Ok(SyncResponse::Mailbox {
            mailbox: service
                .upsert_mailbox(AccountId::new(account), &(*mailbox).into_remote())
                .await?
                .into(),
        }),
        SyncRequest::SyncStart { mailbox } => {
            service
                .mark_mailbox_sync_started(MailboxId::new(mailbox))
                .await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::SyncComplete {
            mailbox,
            uidnext,
            highest_modseq,
        } => {
            service
                .mark_mailbox_sync_completed(MailboxId::new(mailbox), uidnext, highest_modseq)
                .await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::SyncFail { mailbox, error } => {
            service
                .mark_mailbox_sync_failed(MailboxId::new(mailbox), &error)
                .await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::Cursor { mailbox } => Ok(SyncResponse::Cursor {
            checkpoint: service
                .load_mailbox_checkpoint(MailboxId::new(mailbox))
                .await?
                .into(),
        }),
        SyncRequest::CursorSet {
            mailbox,
            cursor,
            status,
            error,
        } => {
            service
                .save_mailbox_cursor(
                    MailboxId::new(mailbox),
                    cursor.into(),
                    status.as_deref().unwrap_or("idle"),
                    error.as_deref(),
                )
                .await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::CursorReset { mailbox } => {
            service
                .reset_mailbox_cursor(MailboxId::new(mailbox))
                .await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::MessageUpsert { mailbox, message } => {
            let mailbox = service.find_mailbox(MailboxId::new(mailbox)).await?;
            Ok(SyncResponse::Message {
                message: service
                    .upsert_message_metadata(&mailbox, &(*message).into_remote()?)
                    .await?
                    .into(),
            })
        }
        SyncRequest::MessageDelete {
            mailbox,
            uidvalidity,
            uid,
        } => {
            let mailbox = service.find_mailbox(MailboxId::new(mailbox)).await?;
            Ok(SyncResponse::Deleted {
                message: service
                    .delete_message_by_uid(&mailbox, uidvalidity, uid)
                    .await?
                    .map(Into::into),
            })
        }
        SyncRequest::FlagsApply {
            mailbox,
            uidvalidity,
            uid,
            flags,
        } => {
            let mailbox = service.find_mailbox(MailboxId::new(mailbox)).await?;
            Ok(SyncResponse::FlagsApplied {
                changed: service
                    .apply_remote_flags(&mailbox, uidvalidity, uid, &flags)
                    .await?,
            })
        }
        SyncRequest::BodyPending { account } => Ok(SyncResponse::BodyPending {
            downloads: service
                .pending_body_downloads(AccountId::new(account))
                .await?
                .into_iter()
                .map(Into::into)
                .collect(),
        }),
        SyncRequest::BodyComplete { id } => {
            service.complete_body_download(id).await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::BodyFail { id, error } => {
            service.fail_body_download(id, &error).await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::OpsPending { account } => Ok(SyncResponse::Operations {
            operations: service
                .pending_mailbox_operations(AccountId::new(account))
                .await?
                .into_iter()
                .map(Into::into)
                .collect(),
        }),
        SyncRequest::OpsComplete { id } => {
            service.complete_mailbox_operation(id).await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::OpsRetry { id, error } => {
            service.retry_mailbox_operation(id, &error).await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::OpsConflict { id, error } => {
            service.conflict_mailbox_operation(id, &error).await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::OpsFail { id, error } => {
            service.fail_mailbox_operation(id, &error).await?;
            Ok(SyncResponse::Ok)
        }
    }
}

async fn write_outcome<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    tag: &str,
    outcome: SyncOutcome,
) -> Result<()> {
    match outcome {
        SyncOutcome::Ok { response } => {
            let json = serde_json::to_string(&response)
                .map_err(|error| Error::InvalidData(error.to_string()))?;
            write_line(writer, &format!("* XSYNC RESPONSE {json}")).await?;
            write_tagged(writer, tag, "OK", "REQUEST completed").await
        }
        SyncOutcome::Error { kind, message } => {
            write_tagged(
                writer,
                tag,
                "NO",
                &format!("[{}] {}", kind.as_str(), sanitize(&message)),
            )
            .await
        }
    }
}

async fn write_tagged<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    tag: &str,
    status: &str,
    message: &str,
) -> Result<()> {
    write_line(writer, &format!("{tag} {status} {message}")).await
}

async fn write_line<W: AsyncWriteExt + Unpin>(writer: &mut W, line: &str) -> Result<()> {
    writer
        .write_all(format!("{line}\r\n").as_bytes())
        .await
        .map_err(Error::from)?;
    writer.flush().await.map_err(Error::from)
}

fn sanitize(value: &str) -> String {
    value.replace(['\r', '\n'], " ")
}

async fn read_command<R, W>(
    reader: &mut R,
    writer: &mut W,
    max_literal_bytes: u64,
) -> Result<Option<Command>>
where
    R: AsyncBufReadExt + Unpin,
    W: AsyncWriteExt + Unpin,
{
    let mut line = String::new();
    let read = reader
        .read_line(&mut line)
        .await
        .map_err(|error| Error::Network(format!("read command: {error}")))?;
    if read == 0 {
        return Ok(None);
    }
    if line.len() > MAX_LINE_BYTES {
        return Err(Error::InvalidData("command line is too long".to_string()));
    }
    let line = line.trim_end_matches(['\r', '\n']);
    let (command_line, literal_len) = match literal_suffix(line) {
        Some((prefix, length)) => (prefix, Some(length)),
        None => (line, None),
    };
    let literal = if let Some(length) = literal_len {
        if length as u64 > max_literal_bytes {
            return Err(Error::InvalidData(format!(
                "literal {length} exceeds limit {max_literal_bytes}"
            )));
        }
        write_line(writer, "+ Ready for literal data").await?;
        let mut buffer = vec![0u8; length];
        reader
            .read_exact(&mut buffer)
            .await
            .map_err(|error| Error::Network(format!("read literal: {error}")))?;
        let mut trailing = String::new();
        reader
            .read_line(&mut trailing)
            .await
            .map_err(|error| Error::Network(format!("read literal terminator: {error}")))?;
        if !trailing.trim_end_matches(['\r', '\n']).is_empty() {
            return Err(Error::InvalidData(
                "data after literal is not supported".to_string(),
            ));
        }
        Some(buffer)
    } else {
        None
    };
    let parsed = parse(command_line).map_err(Error::InvalidData)?;
    Ok(Some(Command { parsed, literal }))
}

fn literal_suffix(line: &str) -> Option<(&str, usize)> {
    if !line.ends_with('}') {
        return None;
    }
    let open = line.rfind('{')?;
    let length = line.get(open + 1..line.len() - 1)?.parse::<usize>().ok()?;
    Some((&line[..open], length))
}
