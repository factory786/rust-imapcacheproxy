//! Dedicated Unix-domain RPC adapter over the M1-service contract.

use std::fs;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use crate::config::SyncToken;
use crate::error::{Error, Result};
use crate::mailbox::MessageId;
use crate::service::MailboxService;

use super::contract::{execute_cached, IdempotencyCache};
use super::protocol::{
    SyncErrorKind, SyncOutcome, SyncRequestEnvelope, SyncResponse, SYNC_CAPABILITY, SYNC_VERSION,
};

const FRAME_JSON: u8 = 0;
const FRAME_BINARY: u8 = 1;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct RpcServerConfig {
    pub socket_path: PathBuf,
    pub token: SyncToken,
    pub max_frame_bytes: u64,
}

pub struct RpcServerHandle {
    pub socket_path: PathBuf,
    task: Option<JoinHandle<()>>,
    shutdown: watch::Sender<bool>,
}

impl RpcServerHandle {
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
            .map_err(|error| Error::Network(format!("rpc server task failed: {error}")))
    }

    pub async fn wait(mut self) -> Result<()> {
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        task.await
            .map_err(|error| Error::Network(format!("rpc server task failed: {error}")))
    }
}

impl Drop for RpcServerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = &self.task {
            task.abort();
        }
        let _ = fs::remove_file(&self.socket_path);
    }
}

struct ServerState {
    service: Arc<MailboxService>,
    token: SyncToken,
    max_frame_bytes: u64,
    idempotency: IdempotencyCache,
}

#[derive(Debug, Serialize, Deserialize)]
struct RpcHello {
    version: u32,
    token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RpcHelloResponse {
    version: u32,
    capability: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
enum RpcCall {
    Request {
        envelope: SyncRequestEnvelope,
    },
    Batch {
        envelopes: Vec<SyncRequestEnvelope>,
    },
    ContentPut {
        message: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        length: u64,
    },
    ContentGet {
        message: u64,
    },
    Ping,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
enum RpcResponse {
    Outcome {
        outcome: SyncOutcome,
    },
    Outcomes {
        outcomes: Vec<SyncOutcome>,
    },
    Content {
        length: u64,
    },
    Pong,
    Error {
        kind: SyncErrorKind,
        message: String,
    },
}

pub async fn bind(
    config: RpcServerConfig,
    service: Arc<MailboxService>,
) -> Result<RpcServerHandle> {
    prepare_socket_path(&config.socket_path)?;
    if let Some(parent) = config.socket_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                Error::Storage(format!(
                    "create rpc socket directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
    }
    let listener = UnixListener::bind(&config.socket_path)
        .map_err(|error| Error::Network(format!("bind rpc socket: {error}")))?;
    fs::set_permissions(&config.socket_path, fs::Permissions::from_mode(0o600))
        .map_err(|error| Error::Storage(format!("set rpc socket permissions: {error}")))?;
    let state = Arc::new(ServerState {
        service,
        token: config.token,
        max_frame_bytes: config.max_frame_bytes,
        idempotency: IdempotencyCache::new(),
    });
    let (shutdown, mut receiver) = watch::channel(false);
    let socket_path = config.socket_path;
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
                    Ok((stream, _)) => {
                        let state = Arc::clone(&state);
                        clients.spawn(async move {
                            if let Err(error) = handle_connection(stream, state).await {
                                log::debug!("internal rpc client disconnected: {error}");
                            }
                        });
                    }
                    Err(error) => {
                        log::warn!("internal rpc accept failed: {error}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
            }
        }
        clients.abort_all();
        while clients.join_next().await.is_some() {}
        log::info!("internal rpc listener stopped");
    });
    Ok(RpcServerHandle {
        socket_path,
        task: Some(task),
        shutdown,
    })
}

fn prepare_socket_path(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_socket() {
                fs::remove_file(path).map_err(|error| {
                    Error::Storage(format!(
                        "remove stale rpc socket {}: {error}",
                        path.display()
                    ))
                })?;
            } else {
                return Err(Error::Config(format!(
                    "rpc socket path {} exists and is not a socket",
                    path.display()
                )));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(Error::Storage(format!(
                "inspect rpc socket path {}: {error}",
                path.display()
            )));
        }
    }
    Ok(())
}

async fn handle_connection(stream: UnixStream, state: Arc<ServerState>) -> Result<()> {
    let (read, write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut writer = BufWriter::new(write);
    let Some((FRAME_JSON, hello)) = read_frame(&mut reader, state.max_frame_bytes).await? else {
        return Ok(());
    };
    let hello: RpcHello = serde_json::from_slice(&hello)
        .map_err(|error| Error::InvalidData(format!("invalid rpc hello: {error}")))?;
    if hello.version != SYNC_VERSION {
        write_json(
            &mut writer,
            &RpcResponse::Error {
                kind: SyncErrorKind::Invalid,
                message: format!("unsupported rpc version {}", hello.version),
            },
        )
        .await?;
        return Ok(());
    }
    if !constant_time_eq(state.token.as_str().as_bytes(), hello.token.as_bytes()) {
        write_json(
            &mut writer,
            &RpcResponse::Error {
                kind: SyncErrorKind::Authentication,
                message: "invalid rpc token".to_string(),
            },
        )
        .await?;
        return Ok(());
    }
    write_json(
        &mut writer,
        &RpcHelloResponse {
            version: SYNC_VERSION,
            capability: SYNC_CAPABILITY.to_string(),
        },
    )
    .await?;

    loop {
        let Some((kind, payload)) = read_frame(&mut reader, state.max_frame_bytes).await? else {
            return Ok(());
        };
        if kind != FRAME_JSON {
            write_json(
                &mut writer,
                &RpcResponse::Error {
                    kind: SyncErrorKind::Invalid,
                    message: "expected a JSON control frame".to_string(),
                },
            )
            .await?;
            continue;
        }
        let call: RpcCall = match serde_json::from_slice(&payload) {
            Ok(call) => call,
            Err(error) => {
                write_json(
                    &mut writer,
                    &RpcResponse::Error {
                        kind: SyncErrorKind::Invalid,
                        message: format!("invalid rpc call: {error}"),
                    },
                )
                .await?;
                continue;
            }
        };
        match tokio::time::timeout(
            COMMAND_TIMEOUT,
            handle_call(&state, call, &mut reader, &mut writer),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                write_json(
                    &mut writer,
                    &RpcResponse::Error {
                        kind: (&error).into(),
                        message: error.to_string(),
                    },
                )
                .await?;
            }
            Err(_) => {
                write_json(
                    &mut writer,
                    &RpcResponse::Error {
                        kind: SyncErrorKind::Retryable,
                        message: "rpc request timed out".to_string(),
                    },
                )
                .await?;
            }
        }
    }
}

async fn handle_call<R, W>(
    state: &ServerState,
    call: RpcCall,
    reader: &mut R,
    writer: &mut W,
) -> Result<()>
where
    R: AsyncReadExt + Unpin,
    W: AsyncWriteExt + Unpin,
{
    match call {
        RpcCall::Request { envelope } => {
            let outcome = execute_cached(&state.idempotency, &state.service, envelope).await;
            write_json(writer, &RpcResponse::Outcome { outcome }).await
        }
        RpcCall::Batch { envelopes } => {
            let mut outcomes = Vec::with_capacity(envelopes.len());
            for envelope in envelopes {
                outcomes.push(execute_cached(&state.idempotency, &state.service, envelope).await);
            }
            write_json(writer, &RpcResponse::Outcomes { outcomes }).await
        }
        RpcCall::ContentPut {
            message,
            request_id,
            length,
        } => {
            let Some((kind, content)) = read_frame(reader, state.max_frame_bytes).await? else {
                return Err(Error::Network("missing content frame".to_string()));
            };
            if kind != FRAME_BINARY || content.len() as u64 != length {
                return Err(Error::InvalidData(
                    "content frame does not match declared length".to_string(),
                ));
            }
            if let Some(request_id) = request_id.as_deref() {
                if state.idempotency.contains(request_id).await {
                    return write_json(
                        writer,
                        &RpcResponse::Outcome {
                            outcome: SyncOutcome::Ok {
                                response: Box::new(SyncResponse::Ok),
                            },
                        },
                    )
                    .await;
                }
            }
            state
                .service
                .publish_content(MessageId::new(message), &content)
                .await?;
            let outcome = SyncOutcome::Ok {
                response: Box::new(SyncResponse::Ok),
            };
            if let Some(request_id) = request_id {
                state
                    .idempotency
                    .remember(request_id, outcome.clone())
                    .await;
            }
            write_json(writer, &RpcResponse::Outcome { outcome }).await
        }
        RpcCall::ContentGet { message } => {
            let message = state
                .service
                .find_message_by_id(MessageId::new(message))
                .await?;
            let Some(content) = state.service.load_content(&message)? else {
                return Err(Error::Unavailable("content not cached".to_string()));
            };
            write_json(
                writer,
                &RpcResponse::Content {
                    length: content.len() as u64,
                },
            )
            .await?;
            write_frame(writer, FRAME_BINARY, &content).await
        }
        RpcCall::Ping => write_json(writer, &RpcResponse::Pong).await,
    }
}

async fn read_frame<R>(reader: &mut R, max_frame_bytes: u64) -> Result<Option<(u8, Vec<u8>)>>
where
    R: AsyncReadExt + Unpin,
{
    let mut header = [0u8; 5];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(Error::Network(format!("read rpc frame header: {error}"))),
    }
    let kind = header[0];
    let length = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as u64;
    if length > max_frame_bytes {
        return Err(Error::InvalidData(format!(
            "rpc frame {length} exceeds limit {max_frame_bytes}"
        )));
    }
    let mut payload = vec![0u8; length as usize];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|error| Error::Network(format!("read rpc frame payload: {error}")))?;
    Ok(Some((kind, payload)))
}

async fn write_json<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    value: &impl Serialize,
) -> Result<()> {
    let payload =
        serde_json::to_vec(value).map_err(|error| Error::InvalidData(error.to_string()))?;
    write_frame(writer, FRAME_JSON, &payload).await
}

async fn write_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    kind: u8,
    payload: &[u8],
) -> Result<()> {
    let length = u32::try_from(payload.len())
        .map_err(|_| Error::InvalidData("rpc frame is too large".to_string()))?;
    writer.write_all(&[kind]).await.map_err(Error::from)?;
    writer
        .write_all(&length.to_be_bytes())
        .await
        .map_err(Error::from)?;
    writer.write_all(payload).await.map_err(Error::from)?;
    writer.flush().await.map_err(Error::from)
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
