use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    TransactionTrait,
};

use crate::error::{Error, Result};
use crate::mailbox::{AccountId, MailboxId};

use super::entities::{sync_event, sync_event_checkpoint};
use super::{db_error, now_epoch, Database};

/// A durable remote-state event in a mailbox-local ordered log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncEvent {
    pub id: i64,
    pub account: AccountId,
    pub mailbox: MailboxId,
    pub sequence: u64,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub created_at: i64,
}

impl Database {
    /// Append an event to a mailbox-local ordered log.
    ///
    /// The sequence is assigned inside the transaction, so concurrent appends
    /// to the same mailbox cannot produce duplicate or out-of-order entries.
    pub async fn append_sync_event(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> Result<SyncEvent> {
        if event_type.trim().is_empty() {
            return Err(Error::InvalidData(
                "sync event type must not be empty".to_string(),
            ));
        }
        let account_id = to_i64(account.get(), "account")?;
        let mailbox_id = to_i64(mailbox.get(), "mailbox")?;
        let payload = serde_json::to_string(payload)
            .map_err(|error| Error::InvalidData(format!("encode sync event: {error}")))?;

        let _append_guard = self.event_append_lock.lock().await;
        let transaction = self.connection().begin().await.map_err(db_error)?;
        let last = sync_event::Entity::find()
            .filter(sync_event::Column::MailboxId.eq(mailbox_id))
            .order_by_desc(sync_event::Column::Sequence)
            .one(&transaction)
            .await
            .map_err(db_error)?;
        let sequence = last.map(|event| event.sequence).unwrap_or(0) + 1;
        let created_at = now_epoch();
        let model = sync_event::ActiveModel {
            account_id: Set(account_id),
            mailbox_id: Set(mailbox_id),
            sequence: Set(sequence),
            event_type: Set(event_type.to_string()),
            payload: Set(payload),
            created_at: Set(created_at),
            ..Default::default()
        }
        .insert(&transaction)
        .await
        .map_err(db_error)?;
        transaction.commit().await.map_err(db_error)?;

        Ok(SyncEvent {
            id: model.id,
            account,
            mailbox,
            sequence: model.sequence as u64,
            event_type: model.event_type,
            payload: serde_json::from_str(&model.payload)
                .map_err(|error| Error::Database(format!("decode sync event: {error}")))?,
            created_at: model.created_at,
        })
    }

    /// Read events after the consumer checkpoint, or after an explicit
    /// sequence when replaying.
    pub async fn read_sync_events(
        &self,
        consumer: &str,
        mailbox: MailboxId,
        after_sequence: Option<u64>,
        limit: u32,
    ) -> Result<(Vec<SyncEvent>, u64)> {
        if consumer.trim().is_empty() {
            return Err(Error::InvalidData(
                "sync event consumer must not be empty".to_string(),
            ));
        }
        let mailbox_id = to_i64(mailbox.get(), "mailbox")?;
        let checkpoint = self.sync_event_checkpoint(consumer, mailbox_id).await?;
        let after = after_sequence.unwrap_or(checkpoint);
        let after = to_i64(after, "sequence")?;
        let limit = limit.clamp(1, 1000);
        let events = sync_event::Entity::find()
            .filter(sync_event::Column::MailboxId.eq(mailbox_id))
            .filter(sync_event::Column::Sequence.gt(after))
            .order_by_asc(sync_event::Column::Sequence)
            .limit(u64::from(limit))
            .all(self.connection())
            .await
            .map_err(db_error)?
            .into_iter()
            .map(event_from_model)
            .collect::<Result<Vec<_>>>()?;
        Ok((events, checkpoint))
    }

    /// Acknowledge one event in order.
    ///
    /// Acknowledging an already-acknowledged event is a successful no-op.
    /// Acknowledging a later event before an earlier one is a conflict.
    pub async fn ack_sync_event(&self, consumer: &str, event_id: i64) -> Result<u64> {
        if consumer.trim().is_empty() {
            return Err(Error::InvalidData(
                "sync event consumer must not be empty".to_string(),
            ));
        }
        let event = sync_event::Entity::find_by_id(event_id)
            .one(self.connection())
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("sync event {event_id}")))?;
        let checkpoint = self
            .sync_event_checkpoint(consumer, event.mailbox_id)
            .await?;
        if event.sequence as u64 <= checkpoint {
            return Ok(checkpoint);
        }
        if event.sequence as u64 != checkpoint + 1 {
            return Err(Error::Conflict(format!(
                "sync event {} is out of order after checkpoint {checkpoint}",
                event.sequence
            )));
        }
        self.set_sync_event_checkpoint(consumer, event.mailbox_id, event.sequence)
            .await?;
        Ok(event.sequence as u64)
    }

    /// Delete a consumer checkpoint so the mailbox log can be replayed.
    pub async fn reset_sync_event_checkpoint(
        &self,
        consumer: &str,
        mailbox: MailboxId,
    ) -> Result<()> {
        if consumer.trim().is_empty() {
            return Err(Error::InvalidData(
                "sync event consumer must not be empty".to_string(),
            ));
        }
        let mailbox_id = to_i64(mailbox.get(), "mailbox")?;
        sync_event_checkpoint::Entity::delete_by_id((consumer.to_string(), mailbox_id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    async fn sync_event_checkpoint(&self, consumer: &str, mailbox_id: i64) -> Result<u64> {
        let checkpoint =
            sync_event_checkpoint::Entity::find_by_id((consumer.to_string(), mailbox_id))
                .one(self.connection())
                .await
                .map_err(db_error)?;
        Ok(checkpoint
            .map(|checkpoint| checkpoint.last_sequence as u64)
            .unwrap_or(0))
    }

    async fn set_sync_event_checkpoint(
        &self,
        consumer: &str,
        mailbox_id: i64,
        sequence: i64,
    ) -> Result<()> {
        if let Some(existing) =
            sync_event_checkpoint::Entity::find_by_id((consumer.to_string(), mailbox_id))
                .one(self.connection())
                .await
                .map_err(db_error)?
        {
            sync_event_checkpoint::ActiveModel {
                consumer: Set(existing.consumer),
                mailbox_id: Set(existing.mailbox_id),
                last_sequence: Set(sequence),
                updated_at: Set(now_epoch()),
            }
            .update(self.connection())
            .await
            .map_err(db_error)?;
        } else {
            sync_event_checkpoint::ActiveModel {
                consumer: Set(consumer.to_string()),
                mailbox_id: Set(mailbox_id),
                last_sequence: Set(sequence),
                updated_at: Set(now_epoch()),
            }
            .insert(self.connection())
            .await
            .map_err(db_error)?;
        }
        Ok(())
    }
}

fn event_from_model(model: sync_event::Model) -> Result<SyncEvent> {
    Ok(SyncEvent {
        id: model.id,
        account: AccountId::new(model.account_id as u64),
        mailbox: MailboxId::new(model.mailbox_id as u64),
        sequence: model.sequence as u64,
        event_type: model.event_type,
        payload: serde_json::from_str(&model.payload)
            .map_err(|error| Error::Database(format!("decode sync event: {error}")))?,
        created_at: model.created_at,
    })
}

fn to_i64(value: u64, label: &str) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| Error::InvalidData(format!("{label} id {value} does not fit in i64")))
}
