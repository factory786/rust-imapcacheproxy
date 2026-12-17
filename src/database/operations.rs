use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::error::{Error, Result};
use crate::mailbox::{AccountId, MailboxId, MessageId};

use super::entities::pending_operation;
use super::{db_error, now_epoch, Database};

/// A body download waiting to be processed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBodyDownload {
    pub id: i64,
    pub account: AccountId,
    pub mailbox: MailboxId,
    pub message: MessageId,
}

/// A persisted local mailbox modification waiting to be replayed upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxOperation {
    pub id: i64,
    pub account: AccountId,
    pub mailbox: MailboxId,
    pub message: Option<MessageId>,
    pub operation_type: String,
    pub data: serde_json::Value,
    pub status: String,
    pub retry_count: i32,
    pub last_error: Option<String>,
}

impl Database {
    /// Queue a body download once per message.
    ///
    /// Returns `true` when a new operation was inserted.
    pub async fn enqueue_body_download(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        message: MessageId,
    ) -> Result<bool> {
        let account_id = i64::try_from(account.get()).map_err(|_| {
            Error::InvalidData(format!("account id {} does not fit", account.get()))
        })?;
        let mailbox_id = i64::try_from(mailbox.get()).map_err(|_| {
            Error::InvalidData(format!("mailbox id {} does not fit", mailbox.get()))
        })?;
        let message_id = i64::try_from(message.get()).map_err(|_| {
            Error::InvalidData(format!("message id {} does not fit", message.get()))
        })?;

        let existing = pending_operation::Entity::find()
            .filter(pending_operation::Column::AccountId.eq(account_id))
            .filter(pending_operation::Column::MailboxId.eq(mailbox_id))
            .filter(pending_operation::Column::MessageId.eq(message_id))
            .filter(pending_operation::Column::OperationType.eq("download_body"))
            .filter(pending_operation::Column::Status.eq("pending"))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        if existing.is_some() {
            return Ok(false);
        }

        pending_operation::ActiveModel {
            account_id: Set(account_id),
            mailbox_id: Set(mailbox_id),
            message_id: Set(Some(message_id)),
            operation_type: Set("download_body".to_string()),
            operation_data: Set("{}".to_string()),
            status: Set("pending".to_string()),
            retry_count: Set(0),
            created_at: Set(now_epoch()),
            updated_at: Set(now_epoch()),
            ..Default::default()
        }
        .insert(self.connection())
        .await
        .map_err(db_error)?;
        Ok(true)
    }

    /// Mark a body download complete.
    pub async fn complete_body_download(&self, id: i64) -> Result<()> {
        let row = pending_operation::Entity::find_by_id(id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("body download {id}")))?;
        let mut active: pending_operation::ActiveModel = row.into();
        active.status = Set("completed".to_string());
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// Mark a body download failed and record the error.
    pub async fn fail_body_download(&self, id: i64, error: &str) -> Result<()> {
        let row = pending_operation::Entity::find_by_id(id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("body download {id}")))?;
        let mut active: pending_operation::ActiveModel = row.into();
        active.status = Set("failed".to_string());
        active.operation_data = Set(error.to_string());
        active.retry_count = Set(active.retry_count.unwrap() + 1);
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// List queued body downloads for an account.
    pub async fn pending_body_downloads(
        &self,
        account: AccountId,
    ) -> Result<Vec<PendingBodyDownload>> {
        let account_id = i64::try_from(account.get()).map_err(|_| {
            Error::InvalidData(format!("account id {} does not fit", account.get()))
        })?;
        let rows = pending_operation::Entity::find()
            .filter(pending_operation::Column::AccountId.eq(account_id))
            .filter(pending_operation::Column::OperationType.eq("download_body"))
            .filter(pending_operation::Column::Status.eq("pending"))
            .order_by_asc(pending_operation::Column::Id)
            .all(self.connection())
            .await
            .map_err(db_error)?;
        rows.into_iter()
            .map(|row| {
                Ok(PendingBodyDownload {
                    id: row.id,
                    account: AccountId::new(u64::try_from(row.account_id).map_err(|_| {
                        Error::Database(format!("invalid account id {}", row.account_id))
                    })?),
                    mailbox: MailboxId::new(u64::try_from(row.mailbox_id).map_err(|_| {
                        Error::Database(format!("invalid mailbox id {}", row.mailbox_id))
                    })?),
                    message: MessageId::new(
                        u64::try_from(row.message_id.ok_or_else(|| {
                            Error::Database(format!("body download {} has no message id", row.id))
                        })?)
                        .map_err(|_| {
                            Error::Database(format!("invalid message id in {}", row.id))
                        })?,
                    ),
                })
            })
            .collect()
    }

    /// Persist a local mailbox modification for upstream replay.
    pub async fn enqueue_mailbox_operation(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        message: Option<MessageId>,
        operation_type: &str,
        data: &serde_json::Value,
    ) -> Result<i64> {
        let account_id = i64::try_from(account.get()).map_err(|_| {
            Error::InvalidData(format!("account id {} does not fit", account.get()))
        })?;
        let mailbox_id = i64::try_from(mailbox.get()).map_err(|_| {
            Error::InvalidData(format!("mailbox id {} does not fit", mailbox.get()))
        })?;
        let message_id = message
            .map(|message| {
                i64::try_from(message.get()).map_err(|_| {
                    Error::InvalidData(format!("message id {} does not fit", message.get()))
                })
            })
            .transpose()?;
        let data = serde_json::to_string(data)
            .map_err(|error| Error::Database(format!("serialize operation: {error}")))?;
        let now = now_epoch();
        let row = pending_operation::ActiveModel {
            account_id: Set(account_id),
            mailbox_id: Set(mailbox_id),
            message_id: Set(message_id),
            operation_type: Set(operation_type.to_string()),
            operation_data: Set(data),
            status: Set("pending".to_string()),
            retry_count: Set(0),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        }
        .insert(self.connection())
        .await
        .map_err(db_error)?;
        Ok(row.id)
    }

    /// Names that a queued rename is moving away from.
    pub async fn pending_rename_sources(
        &self,
        account: AccountId,
    ) -> Result<std::collections::BTreeSet<String>> {
        let operations = self.pending_mailbox_operations(account).await?;
        Ok(operations
            .into_iter()
            .filter(|operation| operation.operation_type == "rename_mailbox")
            .filter_map(|operation| {
                operation
                    .data
                    .get("old_name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .collect())
    }

    /// List pending or retryable mailbox modifications for an account.
    pub async fn pending_mailbox_operations(
        &self,
        account: AccountId,
    ) -> Result<Vec<MailboxOperation>> {
        let account_id = i64::try_from(account.get()).map_err(|_| {
            Error::InvalidData(format!("account id {} does not fit", account.get()))
        })?;
        let rows = pending_operation::Entity::find()
            .filter(pending_operation::Column::AccountId.eq(account_id))
            .filter(pending_operation::Column::OperationType.ne("download_body"))
            .filter(pending_operation::Column::Status.is_in(["pending", "retry", "in_progress"]))
            .order_by_asc(pending_operation::Column::Id)
            .all(self.connection())
            .await
            .map_err(db_error)?;
        rows.into_iter().map(mailbox_operation_from_model).collect()
    }

    /// Return UIDs with queued flag changes that must not be overwritten by sync.
    pub async fn pending_flag_uids(
        &self,
        mailbox: MailboxId,
    ) -> Result<std::collections::BTreeSet<u32>> {
        let mailbox_id = i64::try_from(mailbox.get()).map_err(|_| {
            Error::InvalidData(format!("mailbox id {} does not fit", mailbox.get()))
        })?;
        let rows = pending_operation::Entity::find()
            .filter(pending_operation::Column::MailboxId.eq(mailbox_id))
            .filter(pending_operation::Column::OperationType.eq("set_flags"))
            .filter(pending_operation::Column::Status.is_in(["pending", "retry", "in_progress"]))
            .all(self.connection())
            .await
            .map_err(db_error)?;
        Ok(rows
            .into_iter()
            .filter_map(|row| serde_json::from_str::<serde_json::Value>(&row.operation_data).ok())
            .filter_map(|data| {
                data.get("uid")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|uid| u32::try_from(uid).ok())
            })
            .collect())
    }

    /// Change the state of a queued mailbox modification.
    pub async fn set_mailbox_operation_status(
        &self,
        id: i64,
        status: &str,
        error: Option<&str>,
        increment_retry: bool,
    ) -> Result<()> {
        let row = pending_operation::Entity::find_by_id(id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("mailbox operation {id}")))?;
        let mut active: pending_operation::ActiveModel = row.into();
        active.status = Set(status.to_string());
        active.last_error = Set(error.map(str::to_string));
        if increment_retry {
            active.retry_count = Set(active.retry_count.unwrap().saturating_add(1));
        }
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// Mark a queued mailbox modification as completed.
    pub async fn complete_mailbox_operation(&self, id: i64) -> Result<()> {
        self.set_mailbox_operation_status(id, "completed", None, false)
            .await
    }

    /// Mark a queued mailbox modification for retry.
    pub async fn retry_mailbox_operation(&self, id: i64, error: &str) -> Result<()> {
        self.set_mailbox_operation_status(id, "retry", Some(error), true)
            .await
    }

    /// Mark a queued mailbox modification as conflicting with upstream state.
    pub async fn conflict_mailbox_operation(&self, id: i64, error: &str) -> Result<()> {
        self.set_mailbox_operation_status(id, "conflict", Some(error), false)
            .await
    }

    /// Mark a queued mailbox modification as permanently failed.
    pub async fn fail_mailbox_operation(&self, id: i64, error: &str) -> Result<()> {
        self.set_mailbox_operation_status(id, "failed", Some(error), true)
            .await
    }
}

fn mailbox_operation_from_model(row: pending_operation::Model) -> Result<MailboxOperation> {
    Ok(MailboxOperation {
        id: row.id,
        account: AccountId::new(
            u64::try_from(row.account_id)
                .map_err(|_| Error::Database(format!("invalid account id {}", row.account_id)))?,
        ),
        mailbox: MailboxId::new(
            u64::try_from(row.mailbox_id)
                .map_err(|_| Error::Database(format!("invalid mailbox id {}", row.mailbox_id)))?,
        ),
        message: row
            .message_id
            .map(|id| {
                u64::try_from(id)
                    .map(MessageId::new)
                    .map_err(|_| Error::Database(format!("invalid message id {id}")))
            })
            .transpose()?,
        operation_type: row.operation_type,
        data: serde_json::from_str(&row.operation_data).unwrap_or(serde_json::Value::Null),
        status: row.status,
        retry_count: row.retry_count,
        last_error: row.last_error,
    })
}
