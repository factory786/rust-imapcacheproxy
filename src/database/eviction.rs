use std::collections::HashMap;

use async_trait::async_trait;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::error::{Error, Result};
use crate::mailbox::{AccountId, MessageId};
use crate::storage::{
    EvictionCandidate, EvictionIndex, StorageReference, COMPLETE_CONTENT_STATE,
    CONTENT_EVICTED_STATE,
};

use super::entities::{mailbox, message};
use super::{db_error, now_epoch, Database};

#[async_trait]
impl EvictionIndex for Database {
    async fn eviction_candidates(&self) -> Result<Vec<EvictionCandidate>> {
        let mailboxes: HashMap<i64, (AccountId, String)> = mailbox::Entity::find()
            .all(self.connection())
            .await
            .map_err(db_error)?
            .into_iter()
            .map(|row| {
                (
                    row.id,
                    (AccountId::new(row.account_id as u64), row.remote_name),
                )
            })
            .collect();
        let rows = message::Entity::find()
            .filter(message::Column::StorageReference.is_not_null())
            .filter(message::Column::ContentState.eq(COMPLETE_CONTENT_STATE))
            .all(self.connection())
            .await
            .map_err(db_error)?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let id = u64::try_from(row.id).ok()?;
                let (account, mailbox) = mailboxes.get(&row.mailbox_id)?.clone();
                let reference = row
                    .storage_reference
                    .as_deref()
                    .and_then(|value| StorageReference::new(value).ok())?;
                Some(EvictionCandidate {
                    id: MessageId::new(id),
                    account,
                    mailbox,
                    storage_reference: reference,
                    size: u64::try_from(row.size).unwrap_or(0),
                    last_access_at: row.last_access_at,
                    created_at: row.created_at,
                })
            })
            .collect())
    }

    async fn mark_content_evicted(&self, id: MessageId) -> Result<()> {
        let database_id = i64::try_from(id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "message id {} does not fit in the database",
                id.get()
            ))
        })?;
        let stored = message::Entity::find_by_id(database_id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("message {id}")))?;
        let mut active: message::ActiveModel = stored.into();
        active.content_state = Set(CONTENT_EVICTED_STATE.to_string());
        active.storage_reference = Set(None);
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        self.clear_message_body(id).await?;
        Ok(())
    }
}
