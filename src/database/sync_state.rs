use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::error::{Error, Result};
use crate::mailbox::MailboxId;

use super::entities::sync_state;
use super::{db_error, now_epoch, Database};

/// Persistent incremental synchronization cursor for one mailbox.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MailboxSyncCursor {
    pub last_uid_checked: Option<u32>,
    pub highest_modseq: Option<u64>,
}

/// Full persisted checkpoint for one mailbox.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailboxSyncCheckpoint {
    pub cursor: MailboxSyncCursor,
    pub last_successful_sync: Option<i64>,
    pub last_attempted_sync: Option<i64>,
    pub sync_status: Option<String>,
    pub last_error: Option<String>,
}

impl Database {
    /// Load the incremental cursor for a mailbox.
    pub async fn load_mailbox_cursor(&self, mailbox: MailboxId) -> Result<MailboxSyncCursor> {
        let mailbox_id = i64::try_from(mailbox.get()).map_err(|_| {
            Error::InvalidData(format!("mailbox id {} does not fit", mailbox.get()))
        })?;
        let model = sync_state::Entity::find()
            .filter(sync_state::Column::MailboxId.eq(mailbox_id))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        Ok(model
            .map(|model| MailboxSyncCursor {
                last_uid_checked: model
                    .last_uid_checked
                    .and_then(|value| u32::try_from(value).ok()),
                highest_modseq: model
                    .highest_modseq
                    .and_then(|value| u64::try_from(value).ok()),
            })
            .unwrap_or_default())
    }

    /// Load the full persisted checkpoint for a mailbox.
    pub async fn load_mailbox_checkpoint(
        &self,
        mailbox: MailboxId,
    ) -> Result<MailboxSyncCheckpoint> {
        let mailbox_id = i64::try_from(mailbox.get()).map_err(|_| {
            Error::InvalidData(format!("mailbox id {} does not fit", mailbox.get()))
        })?;
        let model = sync_state::Entity::find()
            .filter(sync_state::Column::MailboxId.eq(mailbox_id))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        Ok(model
            .map(|model| MailboxSyncCheckpoint {
                cursor: MailboxSyncCursor {
                    last_uid_checked: model
                        .last_uid_checked
                        .and_then(|value| u32::try_from(value).ok()),
                    highest_modseq: model
                        .highest_modseq
                        .and_then(|value| u64::try_from(value).ok()),
                },
                last_successful_sync: model.last_successful_sync,
                last_attempted_sync: model.last_attempted_sync,
                sync_status: Some(model.sync_status),
                last_error: model.last_error,
            })
            .unwrap_or_default())
    }

    /// Persist an incremental cursor and synchronization status.
    pub async fn save_mailbox_cursor(
        &self,
        mailbox: MailboxId,
        cursor: MailboxSyncCursor,
        status: &str,
        last_error: Option<&str>,
    ) -> Result<()> {
        let mailbox_id = i64::try_from(mailbox.get()).map_err(|_| {
            Error::InvalidData(format!("mailbox id {} does not fit", mailbox.get()))
        })?;
        let now = now_epoch();
        let existing = sync_state::Entity::find()
            .filter(sync_state::Column::MailboxId.eq(mailbox_id))
            .one(self.connection())
            .await
            .map_err(db_error)?;

        if let Some(existing) = existing {
            let last_successful = if status == "idle" {
                Some(now)
            } else {
                existing.last_successful_sync
            };
            let mut active: sync_state::ActiveModel = existing.into();
            active.last_uid_checked = Set(cursor.last_uid_checked.map(i64::from));
            active.highest_modseq = Set(cursor
                .highest_modseq
                .and_then(|value| i64::try_from(value).ok()));
            active.last_successful_sync = Set(last_successful);
            active.last_attempted_sync = Set(Some(now));
            active.sync_status = Set(status.to_string());
            active.last_error = Set(last_error.map(str::to_string));
            active.updated_at = Set(now);
            active.update(self.connection()).await.map_err(db_error)?;
        } else {
            sync_state::ActiveModel {
                mailbox_id: Set(mailbox_id),
                last_uid_checked: Set(cursor.last_uid_checked.map(i64::from)),
                highest_modseq: Set(cursor
                    .highest_modseq
                    .and_then(|value| i64::try_from(value).ok())),
                last_successful_sync: Set((status == "idle").then_some(now)),
                last_attempted_sync: Set(Some(now)),
                sync_status: Set(status.to_string()),
                last_error: Set(last_error.map(str::to_string)),
                created_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            }
            .insert(self.connection())
            .await
            .map_err(db_error)?;
        }
        Ok(())
    }

    /// Remove the incremental cursor for a mailbox.
    pub async fn reset_mailbox_cursor(&self, mailbox: MailboxId) -> Result<()> {
        let mailbox_id = i64::try_from(mailbox.get()).map_err(|_| {
            Error::InvalidData(format!("mailbox id {} does not fit", mailbox.get()))
        })?;
        sync_state::Entity::delete_many()
            .filter(sync_state::Column::MailboxId.eq(mailbox_id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(())
    }
}
