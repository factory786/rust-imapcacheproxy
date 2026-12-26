use async_trait::async_trait;
use sea_orm::{ActiveModelTrait, EntityTrait, Set};

use crate::error::{Error, Result};
use crate::mailbox::MessageId;
use crate::storage::{
    ContentIndex, MessageContentRecord, StorageReference, COMPLETE_CONTENT_STATE,
};

use super::entities::message;
use super::{db_error, now_epoch, Database};

#[async_trait]
impl ContentIndex for Database {
    async fn message_content_records(&self) -> Result<Vec<MessageContentRecord>> {
        let rows = message::Entity::find()
            .all(self.connection())
            .await
            .map_err(db_error)?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let id = u64::try_from(row.id).ok()?;
                Some(MessageContentRecord {
                    id: MessageId::new(id),
                    content_state: row.content_state,
                    storage_reference: row
                        .storage_reference
                        .and_then(|value| StorageReference::new(value).ok()),
                })
            })
            .collect())
    }

    async fn update_message_content(
        &self,
        id: MessageId,
        content_state: &str,
        storage_reference: Option<&StorageReference>,
    ) -> Result<()> {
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
        active.content_state = Set(content_state.to_string());
        active.storage_reference = Set(storage_reference.map(|value| value.as_str().to_string()));
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        if content_state != COMPLETE_CONTENT_STATE {
            self.clear_message_body(id).await?;
        }
        Ok(())
    }
}
