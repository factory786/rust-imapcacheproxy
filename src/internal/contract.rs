//! Shared execution of the G98 contract for internal adapters.

use std::collections::HashMap;

use tokio::sync::Mutex;

use crate::error::Result;
use crate::mailbox::{AccountId, MailboxId};
use crate::service::MailboxService;

use super::protocol::{SyncOutcome, SyncRequest, SyncRequestEnvelope, SyncResponse};

const MAX_IDEMPOTENCY_ENTRIES: usize = 4096;

/// Bounded, process-local idempotency cache.
pub(crate) struct IdempotencyCache {
    entries: Mutex<HashMap<String, SyncOutcome>>,
}

impl IdempotencyCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) async fn contains(&self, request_id: &str) -> bool {
        self.entries.lock().await.contains_key(request_id)
    }

    pub(crate) async fn remember(&self, request_id: String, outcome: SyncOutcome) {
        let mut entries = self.entries.lock().await;
        if entries.len() >= MAX_IDEMPOTENCY_ENTRIES {
            entries.clear();
        }
        entries.insert(request_id, outcome);
    }
}

pub(crate) async fn execute_cached(
    cache: &IdempotencyCache,
    service: &MailboxService,
    envelope: SyncRequestEnvelope,
) -> SyncOutcome {
    if let Some(request_id) = envelope.request_id.as_deref() {
        if let Some(outcome) = cache.entries.lock().await.get(request_id).cloned() {
            return outcome;
        }
    }
    let request_id = envelope.request_id.clone();
    let outcome = execute(service, envelope.request).await;
    if let (Some(request_id), SyncOutcome::Ok { .. }) = (request_id, &outcome) {
        cache.remember(request_id, outcome.clone()).await;
    }
    outcome
}

pub(crate) async fn execute(service: &MailboxService, request: SyncRequest) -> SyncOutcome {
    match execute_request(service, request).await {
        Ok(response) => SyncOutcome::Ok {
            response: Box::new(response),
        },
        Err(error) => SyncOutcome::Error {
            kind: (&error).into(),
            message: error.to_string(),
        },
    }
}

pub(crate) async fn execute_request(
    service: &MailboxService,
    request: SyncRequest,
) -> Result<SyncResponse> {
    match request {
        SyncRequest::Version => Ok(SyncResponse::Version {
            version: super::protocol::SYNC_VERSION,
            capability: super::protocol::SYNC_CAPABILITY.to_string(),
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
        SyncRequest::EventsRead {
            consumer,
            mailbox,
            after_sequence,
            limit,
        } => {
            let (events, checkpoint) = service
                .read_sync_events(&consumer, MailboxId::new(mailbox), after_sequence, limit)
                .await?;
            Ok(SyncResponse::Events {
                events: events.into_iter().map(Into::into).collect(),
                checkpoint,
            })
        }
        SyncRequest::EventAck { consumer, event } => Ok(SyncResponse::EventAck {
            sequence: service.ack_sync_event(&consumer, event).await?,
        }),
        SyncRequest::EventCheckpointReset { consumer, mailbox } => {
            service
                .reset_sync_event_checkpoint(&consumer, MailboxId::new(mailbox))
                .await?;
            Ok(SyncResponse::Ok)
        }
        SyncRequest::EventAppend {
            account,
            mailbox,
            event_type,
            payload,
        } => Ok(SyncResponse::Event {
            event: service
                .append_sync_event(
                    AccountId::new(account),
                    MailboxId::new(mailbox),
                    &event_type,
                    &payload,
                )
                .await?
                .into(),
        }),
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
