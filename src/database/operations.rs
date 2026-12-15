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
}
