use async_trait::async_trait;
use sea_orm::{ActiveModelTrait, EntityTrait, Set};

use crate::error::{Error, Result};
use crate::mailbox::MessageId;
use crate::storage::{ContentStateWriter, StorageReference};

use super::entities::message;
use super::{db_error, now_epoch, Database};

#[async_trait]
impl ContentStateWriter for Database {
    async fn mark_content_available(
        &self,
        id: MessageId,
        reference: &StorageReference,
        content: &[u8],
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
        active.content_state = Set("complete".to_string());
        active.storage_reference = Set(Some(reference.as_str().to_string()));
        active.updated_at = Set(now_epoch());
        active.update(self.connection()).await.map_err(db_error)?;
        self.index_message_body(id, content).await?;
        Ok(())
    }
}
