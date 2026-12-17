use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::error::{Error, Result};
use crate::mailbox::{
    ContentAvailability, Envelope, Flags, Mailbox, Message, MessageId, MessageIdentity, MimePart,
    MimeStructure,
};
use crate::storage::{
    COMPLETE_CONTENT_STATE, CONTENT_EVICTED_STATE, HEADERS_AVAILABLE_CONTENT_STATE,
    METADATA_ONLY_CONTENT_STATE,
};
use crate::upstream::RemoteMessageMetadata;

use super::entities::{message, pending_operation};
use super::{db_error, now_epoch, Database};

impl Database {
    /// Insert or update message metadata without discarding cached content.
    pub async fn upsert_message_metadata(
        &self,
        mailbox: &Mailbox,
        remote: &RemoteMessageMetadata,
    ) -> Result<Message> {
        let uidvalidity = mailbox.uidvalidity.ok_or_else(|| {
            Error::InvalidData(format!(
                "mailbox {} has no UIDVALIDITY",
                mailbox.remote_name
            ))
        })?;
        let mailbox_id = i64::try_from(mailbox.id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "mailbox id {} does not fit in the database",
                mailbox.id.get()
            ))
        })?;
        let flags = serde_json::to_string(&remote.flags)
            .map_err(|error| Error::Database(format!("serialize flags: {error}")))?;
        let envelope = remote
            .envelope
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| Error::Database(format!("serialize envelope: {error}")))?;
        let mime_structure = remote
            .mime
            .as_ref()
            .map(|mime| serde_json::to_string(mime.root()))
            .transpose()
            .map_err(|error| Error::Database(format!("serialize MIME structure: {error}")))?;
        let content_state = if remote.headers.is_some() {
            HEADERS_AVAILABLE_CONTENT_STATE
        } else {
            METADATA_ONLY_CONTENT_STATE
        };

        let existing = message::Entity::find()
            .filter(message::Column::MailboxId.eq(mailbox_id))
            .filter(message::Column::Uidvalidity.eq(i64::from(uidvalidity)))
            .filter(message::Column::Uid.eq(i64::from(remote.uid)))
            .one(self.connection())
            .await
            .map_err(db_error)?;

        let model = if let Some(existing) = existing {
            let previous_content_state = existing.content_state.clone();
            let mut active: message::ActiveModel = existing.into();
            active.message_id = Set(remote
                .envelope
                .as_ref()
                .and_then(|envelope| envelope.message_id.clone()));
            active.internal_date = Set(remote.internal_date);
            active.size = Set(i64::try_from(remote.size).map_err(|_| {
                Error::InvalidData(format!("message size {} does not fit", remote.size))
            })?);
            active.flags = Set(flags);
            active.envelope = Set(envelope);
            active.headers = Set(remote.headers.clone());
            active.mime_structure = Set(mime_structure);
            if previous_content_state == METADATA_ONLY_CONTENT_STATE && remote.headers.is_some() {
                active.content_state = Set(HEADERS_AVAILABLE_CONTENT_STATE.to_string());
            }
            active.last_sync_at = Set(Some(now_epoch()));
            active.updated_at = Set(now_epoch());
            active.update(self.connection()).await.map_err(db_error)?
        } else {
            message::ActiveModel {
                mailbox_id: Set(mailbox_id),
                uidvalidity: Set(i64::from(uidvalidity)),
                uid: Set(i64::from(remote.uid)),
                message_id: Set(remote
                    .envelope
                    .as_ref()
                    .and_then(|envelope| envelope.message_id.clone())),
                internal_date: Set(remote.internal_date),
                size: Set(i64::try_from(remote.size).map_err(|_| {
                    Error::InvalidData(format!("message size {} does not fit", remote.size))
                })?),
                flags: Set(flags),
                envelope: Set(envelope),
                headers: Set(remote.headers.clone()),
                mime_structure: Set(mime_structure),
                content_state: Set(content_state.to_string()),
                storage_reference: Set(None),
                last_sync_at: Set(Some(now_epoch())),
                last_access_at: Set(None),
                created_at: Set(now_epoch()),
                updated_at: Set(now_epoch()),
                ..Default::default()
            }
            .insert(self.connection())
            .await
            .map_err(db_error)?
        };

        self.index_message_metadata(&model).await?;
        message_from_model(model, mailbox)
    }

    /// Find one message by its stable identity inside a known mailbox.
    pub async fn find_message_in_mailbox(
        &self,
        mailbox: &Mailbox,
        uidvalidity: u32,
        uid: u32,
    ) -> Result<Option<Message>> {
        let mailbox_id = i64::try_from(mailbox.id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "mailbox id {} does not fit in the database",
                mailbox.id.get()
            ))
        })?;
        let model = message::Entity::find()
            .filter(message::Column::MailboxId.eq(mailbox_id))
            .filter(message::Column::Uidvalidity.eq(i64::from(uidvalidity)))
            .filter(message::Column::Uid.eq(i64::from(uid)))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        model
            .map(|model| message_from_model(model, mailbox))
            .transpose()
    }

    /// List local UIDs for a mailbox generation.
    pub async fn list_message_uids(&self, mailbox: &Mailbox, uidvalidity: u32) -> Result<Vec<u32>> {
        let mailbox_id = i64::try_from(mailbox.id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "mailbox id {} does not fit in the database",
                mailbox.id.get()
            ))
        })?;
        let rows = message::Entity::find()
            .filter(message::Column::MailboxId.eq(mailbox_id))
            .filter(message::Column::Uidvalidity.eq(i64::from(uidvalidity)))
            .all(self.connection())
            .await
            .map_err(db_error)?;
        let mut uids = rows
            .into_iter()
            .map(|row| {
                u32::try_from(row.uid)
                    .map_err(|_| Error::Database(format!("invalid UID in message {}", row.id)))
            })
            .collect::<Result<Vec<_>>>()?;
        uids.sort_unstable();
        Ok(uids)
    }

    /// List all messages for a mailbox generation, ordered by UID.
    pub async fn list_messages(&self, mailbox: &Mailbox, uidvalidity: u32) -> Result<Vec<Message>> {
        let mailbox_id = i64::try_from(mailbox.id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "mailbox id {} does not fit in the database",
                mailbox.id.get()
            ))
        })?;
        let rows = message::Entity::find()
            .filter(message::Column::MailboxId.eq(mailbox_id))
            .filter(message::Column::Uidvalidity.eq(i64::from(uidvalidity)))
            .all(self.connection())
            .await
            .map_err(db_error)?;
        let mut messages = rows
            .into_iter()
            .map(|row| message_from_model(row, mailbox))
            .collect::<Result<Vec<_>>>()?;
        messages.sort_by_key(|message| message.identity.uid());
        Ok(messages)
    }

    /// Return the highest local UID for a mailbox generation.
    pub async fn max_message_uid(
        &self,
        mailbox: &Mailbox,
        uidvalidity: u32,
    ) -> Result<Option<u32>> {
        Ok(self
            .list_message_uids(mailbox, uidvalidity)
            .await?
            .into_iter()
            .max())
    }

    /// Replace flags for a known message.
    pub async fn update_message_flags(
        &self,
        mailbox: &Mailbox,
        uidvalidity: u32,
        uid: u32,
        flags: &Flags,
    ) -> Result<bool> {
        let mailbox_id = i64::try_from(mailbox.id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "mailbox id {} does not fit in the database",
                mailbox.id.get()
            ))
        })?;
        let existing = message::Entity::find()
            .filter(message::Column::MailboxId.eq(mailbox_id))
            .filter(message::Column::Uidvalidity.eq(i64::from(uidvalidity)))
            .filter(message::Column::Uid.eq(i64::from(uid)))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        let Some(existing) = existing else {
            return Ok(false);
        };
        let flags = serde_json::to_string(flags)
            .map_err(|error| Error::Database(format!("serialize flags: {error}")))?;
        let now = now_epoch();
        let mut active: message::ActiveModel = existing.into();
        active.flags = Set(flags);
        active.last_sync_at = Set(Some(now));
        active.updated_at = Set(now);
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(true)
    }

    /// Mark a locally appended message as waiting for its remote UID.
    pub async fn mark_message_pending_append(&self, id: MessageId, pending: bool) -> Result<()> {
        let model =
            message::Entity::find_by_id(i64::try_from(id.get()).map_err(|_| {
                Error::InvalidData(format!("message id {} does not fit", id.get()))
            })?)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("message {id}")))?;
        let mut active: message::ActiveModel = model.into();
        active.pending_append = Set(pending);
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// Replace the provisional local UID of an appended message with its remote UID.
    pub async fn reassign_message_uid(&self, id: MessageId, uid: u32) -> Result<()> {
        let model =
            message::Entity::find_by_id(i64::try_from(id.get()).map_err(|_| {
                Error::InvalidData(format!("message id {} does not fit", id.get()))
            })?)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("message {id}")))?;
        let collision = message::Entity::find()
            .filter(message::Column::MailboxId.eq(model.mailbox_id))
            .filter(message::Column::Uidvalidity.eq(model.uidvalidity))
            .filter(message::Column::Uid.eq(i64::from(uid)))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        if collision.is_some_and(|collision| collision.id != model.id) {
            return Err(Error::Conflict(format!(
                "upstream UID {uid} is already assigned to another local message"
            )));
        }
        let mut active: message::ActiveModel = model.into();
        active.uid = Set(i64::from(uid));
        active.pending_append = Set(false);
        active.last_sync_at = Set(Some(now_epoch()));
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        Ok(())
    }

    /// Match an upstream message to a pending local APPEND and adopt its UID.
    pub async fn reconcile_pending_append(
        &self,
        mailbox: &Mailbox,
        remote: &RemoteMessageMetadata,
    ) -> Result<Option<Message>> {
        let Some(message_id) = remote
            .envelope
            .as_ref()
            .and_then(|envelope| envelope.message_id.clone())
        else {
            return Ok(None);
        };
        let mailbox_id = i64::try_from(mailbox.id.get()).map_err(|_| {
            Error::InvalidData(format!("mailbox id {} does not fit", mailbox.id.get()))
        })?;
        let existing = message::Entity::find()
            .filter(message::Column::MailboxId.eq(mailbox_id))
            .filter(message::Column::PendingAppend.eq(true))
            .filter(message::Column::MessageId.eq(message_id))
            .filter(
                message::Column::Size.eq(i64::try_from(remote.size).map_err(|_| {
                    Error::InvalidData(format!("message size {} does not fit", remote.size))
                })?),
            )
            .one(self.connection())
            .await
            .map_err(db_error)?;
        let Some(existing) = existing else {
            return Ok(None);
        };
        let mut active: message::ActiveModel = existing.into();
        active.uid = Set(i64::from(remote.uid));
        active.pending_append = Set(false);
        active.last_sync_at = Set(Some(now_epoch()));
        active.updated_at = Set(now_epoch());
        let updated = active.update(self.connection()).await.map_err(db_error)?;
        Ok(Some(message_from_model(updated, mailbox)?))
    }

    /// Delete a message removed upstream.
    pub async fn delete_message_by_uid(
        &self,
        mailbox: &Mailbox,
        uidvalidity: u32,
        uid: u32,
    ) -> Result<Option<Message>> {
        let mailbox_id = i64::try_from(mailbox.id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "mailbox id {} does not fit in the database",
                mailbox.id.get()
            ))
        })?;
        let existing = message::Entity::find()
            .filter(message::Column::MailboxId.eq(mailbox_id))
            .filter(message::Column::Uidvalidity.eq(i64::from(uidvalidity)))
            .filter(message::Column::Uid.eq(i64::from(uid)))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        let Some(existing) = existing else {
            return Ok(None);
        };
        let message = message_from_model(existing.clone(), mailbox)?;
        pending_operation::Entity::delete_many()
            .filter(pending_operation::Column::MessageId.eq(existing.id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        message::Entity::delete_by_id(existing.id)
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        self.delete_message_index(existing.id).await?;
        Ok(Some(message))
    }

    /// Load one message by its local identifier.
    pub async fn find_message_by_id(&self, id: MessageId) -> Result<Message> {
        let database_id = i64::try_from(id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "message id {} does not fit in the database",
                id.get()
            ))
        })?;
        let model = message::Entity::find_by_id(database_id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("message {id}")))?;
        let mailbox = self
            .find_mailbox(crate::mailbox::MailboxId::new(model.mailbox_id as u64))
            .await?;
        message_from_model(model, &mailbox)
    }
}

pub(super) fn message_from_model(model: message::Model, mailbox: &Mailbox) -> Result<Message> {
    let identity = MessageIdentity::new(
        mailbox.account,
        mailbox.id,
        u32::try_from(model.uidvalidity)
            .map_err(|_| Error::Database(format!("invalid UIDVALIDITY in message {}", model.id)))?,
        u32::try_from(model.uid)
            .map_err(|_| Error::Database(format!("invalid UID in message {}", model.id)))?,
    )?;
    let flags = serde_json::from_str::<Flags>(&model.flags).unwrap_or_default();
    let envelope = model
        .envelope
        .as_deref()
        .and_then(|value| serde_json::from_str::<Envelope>(value).ok());
    let mime = model
        .mime_structure
        .as_deref()
        .and_then(|value| serde_json::from_str::<MimePart>(value).ok())
        .and_then(|part| MimeStructure::new(part).ok());

    Ok(Message {
        id: MessageId::new(model.id as u64),
        identity,
        message_id: model.message_id,
        internal_date: model.internal_date,
        size: u64::try_from(model.size).map_err(|_| {
            Error::Database(format!("invalid message size for message {}", model.id))
        })?,
        flags,
        envelope,
        headers: model.headers,
        mime,
        content: parse_content_state(&model.content_state),
        storage_reference: model.storage_reference,
    })
}

fn parse_content_state(value: &str) -> ContentAvailability {
    match value {
        COMPLETE_CONTENT_STATE => ContentAvailability::CompleteMessageAvailable,
        HEADERS_AVAILABLE_CONTENT_STATE => ContentAvailability::HeadersAvailable,
        CONTENT_EVICTED_STATE => ContentAvailability::ContentEvicted,
        "download_pending" => ContentAvailability::DownloadPending,
        "download_in_progress" => ContentAvailability::DownloadInProgress,
        "download_failed" => ContentAvailability::DownloadFailed,
        _ => ContentAvailability::MetadataAvailable,
    }
}
