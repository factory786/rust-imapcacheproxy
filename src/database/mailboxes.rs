use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::mailbox::{AccountId, Mailbox, MailboxAttributes, MailboxId, SyncState, SyncStatus};
use crate::upstream::RemoteMailbox;

use super::entities::{mailbox, message, pending_operation, sync_state};
use super::{db_error, now_epoch, Database};

#[derive(Debug, Serialize, Deserialize)]
struct StoredMailboxAttributes {
    attributes: MailboxAttributes,
    delimiter: Option<String>,
    #[serde(default)]
    local_only: bool,
}

impl Database {
    /// Insert or update a mailbox discovered on the upstream server.
    ///
    /// Synchronization status and last-sync timestamps are preserved so that
    /// mailbox discovery does not reset progress.
    pub async fn upsert_mailbox(
        &self,
        account_id: AccountId,
        remote: &RemoteMailbox,
    ) -> Result<Mailbox> {
        let account_id = i64::try_from(account_id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "account id {} does not fit in the database",
                account_id.get()
            ))
        })?;
        let attributes = serde_json::to_string(&StoredMailboxAttributes {
            attributes: remote.attributes,
            delimiter: remote.delimiter.clone(),
            local_only: false,
        })
        .map_err(|error| Error::Database(format!("serialize mailbox attributes: {error}")))?;

        let existing = mailbox::Entity::find()
            .filter(mailbox::Column::AccountId.eq(account_id))
            .filter(mailbox::Column::RemoteName.eq(&remote.remote_name))
            .one(self.connection())
            .await
            .map_err(db_error)?;

        if let Some(existing) = &existing {
            if let (Some(previous), Some(current)) = (existing.uidvalidity, remote.uidvalidity) {
                if previous != i64::from(current) {
                    message::Entity::delete_many()
                        .filter(message::Column::MailboxId.eq(existing.id))
                        .exec(self.connection())
                        .await
                        .map_err(db_error)?;
                    sync_state::Entity::delete_many()
                        .filter(sync_state::Column::MailboxId.eq(existing.id))
                        .exec(self.connection())
                        .await
                        .map_err(db_error)?;
                }
            }
        }

        let model = if let Some(existing) = existing {
            let previous_uidvalidity = existing.uidvalidity;
            let previous_uidnext = existing.uidnext;
            let previous_highest_modseq = existing.highest_modseq;
            let mut active: mailbox::ActiveModel = existing.into();
            active.attributes = Set(attributes);
            active.uidvalidity = Set(remote.uidvalidity.map(i64::from).or(previous_uidvalidity));
            active.uidnext = Set(remote.uidnext.map(i64::from).or(previous_uidnext));
            active.highest_modseq = Set(remote
                .highest_modseq
                .and_then(|value| i64::try_from(value).ok())
                .or(previous_highest_modseq));
            active.updated_at = Set(now_epoch());
            active.update(self.connection()).await.map_err(db_error)?
        } else {
            mailbox::ActiveModel {
                account_id: Set(account_id),
                remote_name: Set(remote.remote_name.clone()),
                attributes: Set(attributes),
                uidvalidity: Set(remote.uidvalidity.map(i64::from)),
                uidnext: Set(remote.uidnext.map(i64::from)),
                highest_modseq: Set(remote
                    .highest_modseq
                    .and_then(|value| i64::try_from(value).ok())),
                last_sync_at: Set(None),
                sync_status: Set("never_synced".to_string()),
                created_at: Set(now_epoch()),
                updated_at: Set(now_epoch()),
                ..Default::default()
            }
            .insert(self.connection())
            .await
            .map_err(db_error)?
        };

        Ok(mailbox_from_model(model))
    }

    /// Create a mailbox that exists only in the local cache.
    ///
    /// It is visible to local clients but skipped by upstream synchronization.
    pub async fn create_local_mailbox(
        &self,
        account_id: AccountId,
        remote_name: &str,
    ) -> Result<Mailbox> {
        validate_mailbox_name(remote_name)?;
        let account_id = i64::try_from(account_id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "account id {} does not fit in the database",
                account_id.get()
            ))
        })?;
        let existing = mailbox::Entity::find()
            .filter(mailbox::Column::AccountId.eq(account_id))
            .filter(mailbox::Column::RemoteName.eq(remote_name))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        if let Some(existing) = existing {
            return Ok(mailbox_from_model(existing));
        }

        let attributes = serde_json::to_string(&StoredMailboxAttributes {
            attributes: MailboxAttributes {
                has_no_children: true,
                ..MailboxAttributes::default()
            },
            delimiter: Some("/".to_string()),
            local_only: true,
        })
        .map_err(|error| Error::Database(format!("serialize mailbox attributes: {error}")))?;
        let now = now_epoch();
        let uidvalidity = u32::try_from(now)
            .map_err(|_| Error::Database("local UIDVALIDITY exceeds u32".to_string()))?;
        let model = mailbox::ActiveModel {
            account_id: Set(account_id),
            remote_name: Set(remote_name.to_string()),
            attributes: Set(attributes),
            uidvalidity: Set(Some(i64::from(uidvalidity))),
            uidnext: Set(Some(1)),
            highest_modseq: Set(None),
            last_sync_at: Set(Some(now)),
            sync_status: Set("local".to_string()),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        }
        .insert(self.connection())
        .await
        .map_err(db_error)?;
        Ok(mailbox_from_model(model))
    }

    /// Rename a persisted mailbox.
    pub async fn rename_mailbox(&self, id: MailboxId, new_name: &str) -> Result<Mailbox> {
        validate_mailbox_name(new_name)?;
        let id = i64::try_from(id.get())
            .map_err(|_| Error::InvalidData(format!("mailbox id {} does not fit", id.get())))?;
        let model = mailbox::Entity::find_by_id(id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("mailbox {id}")))?;
        let existing = mailbox_from_model(model.clone());
        if existing.remote_name == new_name {
            return Ok(existing);
        }
        let collision = mailbox::Entity::find()
            .filter(mailbox::Column::AccountId.eq(model.account_id))
            .filter(mailbox::Column::RemoteName.eq(new_name))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        if collision.is_some() {
            return Err(Error::Conflict(format!(
                "mailbox {new_name} already exists"
            )));
        }
        let mut active: mailbox::ActiveModel = model.into();
        active.remote_name = Set(new_name.to_string());
        active.updated_at = Set(now_epoch());
        let updated = active.update(self.connection()).await.map_err(db_error)?;
        Ok(mailbox_from_model(updated))
    }

    /// Delete a mailbox and its local message rows.
    ///
    /// Callers must remove stored content before invoking this method.
    pub async fn delete_mailbox(&self, id: MailboxId) -> Result<()> {
        let id = i64::try_from(id.get())
            .map_err(|_| Error::InvalidData(format!("mailbox id {} does not fit", id.get())))?;
        message::Entity::delete_many()
            .filter(message::Column::MailboxId.eq(id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        sync_state::Entity::delete_many()
            .filter(sync_state::Column::MailboxId.eq(id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        pending_operation::Entity::delete_many()
            .filter(pending_operation::Column::MailboxId.eq(id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        mailbox::Entity::delete_by_id(id)
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// List the mailboxes persisted for an account.
    pub async fn list_mailboxes(&self, account_id: AccountId) -> Result<Vec<Mailbox>> {
        let account_id = i64::try_from(account_id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "account id {} does not fit in the database",
                account_id.get()
            ))
        })?;
        let rows = mailbox::Entity::find()
            .filter(mailbox::Column::AccountId.eq(account_id))
            .filter(mailbox::Column::SyncStatus.ne("pending_delete"))
            .order_by_asc(mailbox::Column::RemoteName)
            .all(self.connection())
            .await
            .map_err(db_error)?;
        Ok(rows.into_iter().map(mailbox_from_model).collect())
    }

    /// Update a mailbox synchronization status marker.
    pub async fn set_mailbox_sync_status(&self, id: MailboxId, status: &str) -> Result<()> {
        let mut active = self.mailbox_active_model(id).await?;
        active.sync_status = Set(status.to_string());
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// Load one persisted mailbox.
    pub async fn find_mailbox(&self, id: MailboxId) -> Result<Mailbox> {
        let id = i64::try_from(id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "mailbox id {} does not fit in the database",
                id.get()
            ))
        })?;
        let model = mailbox::Entity::find_by_id(id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("mailbox {id}")))?;
        Ok(mailbox_from_model(model))
    }

    /// Allocate a local UID for an offline copy or move.
    ///
    /// This is a provisional local UID. The next upstream synchronization may
    /// replace the local row with the UID assigned by the server.
    pub async fn allocate_local_uid(&self, mailbox: &Mailbox) -> Result<u32> {
        let uidvalidity = mailbox.uidvalidity.ok_or_else(|| {
            Error::Unavailable(format!(
                "mailbox {} has not been synchronized",
                mailbox.remote_name
            ))
        })?;
        let max_uid = self
            .max_message_uid(mailbox, uidvalidity)
            .await?
            .unwrap_or(0);
        let next = mailbox.uidnext.unwrap_or(1).max(max_uid.saturating_add(1));
        let id = i64::try_from(mailbox.id.get()).map_err(|_| {
            Error::InvalidData(format!("mailbox id {} does not fit", mailbox.id.get()))
        })?;
        let model = mailbox::Entity::find_by_id(id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("mailbox {id}")))?;
        let mut active: mailbox::ActiveModel = model.into();
        active.uidnext = Set(Some(i64::from(next).saturating_add(1)));
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(next)
    }

    /// Record that synchronization started for a mailbox.
    pub async fn mark_mailbox_sync_started(&self, id: MailboxId) -> Result<()> {
        let mut active = self.mailbox_active_model(id).await?;
        active.sync_status = Set("in_progress".to_string());
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// Record successful synchronization and the latest UID state.
    pub async fn mark_mailbox_sync_completed(
        &self,
        id: MailboxId,
        uidnext: Option<u32>,
        highest_modseq: Option<u64>,
    ) -> Result<()> {
        let mut active = self.mailbox_active_model(id).await?;
        let now = now_epoch();
        active.sync_status = Set("idle".to_string());
        active.last_sync_at = Set(Some(now));
        active.uidnext = Set(uidnext.map(i64::from));
        active.highest_modseq = Set(highest_modseq.and_then(|value| i64::try_from(value).ok()));
        active.updated_at = Set(now);
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// Record a failed synchronization attempt.
    pub async fn mark_mailbox_sync_failed(&self, id: MailboxId, _error: &str) -> Result<()> {
        let mut active = self.mailbox_active_model(id).await?;
        active.sync_status = Set("failed".to_string());
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    async fn mailbox_active_model(&self, id: MailboxId) -> Result<mailbox::ActiveModel> {
        let id = i64::try_from(id.get())
            .map_err(|_| Error::InvalidData(format!("mailbox id {} does not fit", id.get())))?;
        let model = mailbox::Entity::find_by_id(id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("mailbox {id}")))?;
        Ok(model.into())
    }
}

fn validate_mailbox_name(remote_name: &str) -> Result<()> {
    if remote_name.trim().is_empty()
        || remote_name.starts_with('/')
        || remote_name
            .chars()
            .any(|character| matches!(character, '\0' | '\r' | '\n'))
    {
        return Err(Error::InvalidData(
            "mailbox name must not be empty, start with '/', or contain control characters"
                .to_string(),
        ));
    }
    Ok(())
}

fn mailbox_from_model(model: mailbox::Model) -> Mailbox {
    let stored = serde_json::from_str::<StoredMailboxAttributes>(&model.attributes).ok();
    let attributes = stored
        .as_ref()
        .map(|stored| stored.attributes)
        .unwrap_or_default();
    let local_only = stored
        .as_ref()
        .map(|stored| stored.local_only)
        .unwrap_or(false);
    Mailbox {
        id: MailboxId::new(model.id as u64),
        account: AccountId::new(model.account_id as u64),
        remote_name: model.remote_name,
        delimiter: stored.and_then(|stored| stored.delimiter),
        attributes,
        uidvalidity: model
            .uidvalidity
            .and_then(|value| u32::try_from(value).ok()),
        uidnext: model.uidnext.and_then(|value| u32::try_from(value).ok()),
        highest_modseq: model
            .highest_modseq
            .and_then(|value| u64::try_from(value).ok()),
        sync_state: SyncState {
            last_successful: model.last_sync_at,
            last_attempted: None,
            status: parse_sync_status(&model.sync_status),
            last_error: None,
        },
        local_only,
    }
}

fn parse_sync_status(value: &str) -> SyncStatus {
    match value {
        "idle" => SyncStatus::Idle,
        "in_progress" => SyncStatus::InProgress,
        "failed" => SyncStatus::Failed,
        _ => SyncStatus::NeverSynced,
    }
}
