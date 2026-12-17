use sea_orm::sea_query::Expr;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::error::{Error, Result};
use crate::mailbox::{AccountId, MessageId};

use super::entities::outbox;
use super::{db_error, now_epoch, Database};

/// A message waiting for SMTP submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxMessage {
    pub id: i64,
    pub account: AccountId,
    pub message: MessageId,
    pub envelope_from: String,
    pub recipients: Vec<String>,
    pub status: String,
    pub attempts: i32,
    pub next_attempt_at: i64,
    pub last_error: Option<String>,
}

impl Database {
    /// Add a message to the account's Outbox once.
    pub async fn enqueue_outbox(
        &self,
        account: AccountId,
        message: MessageId,
        envelope_from: &str,
        recipients: &[String],
    ) -> Result<bool> {
        let account_id = i64::try_from(account.get())
            .map_err(|_| Error::InvalidData("account id does not fit".to_string()))?;
        let message_id = i64::try_from(message.get())
            .map_err(|_| Error::InvalidData("message id does not fit".to_string()))?;
        if recipients.is_empty() {
            return Err(Error::InvalidData(
                "outbox message requires at least one recipient".to_string(),
            ));
        }
        let existing = outbox::Entity::find()
            .filter(outbox::Column::MessageId.eq(message_id))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        if existing.is_some() {
            return Ok(false);
        }
        let recipients = serde_json::to_string(recipients)
            .map_err(|error| Error::Database(format!("serialize recipients: {error}")))?;
        let now = now_epoch();
        outbox::ActiveModel {
            account_id: Set(account_id),
            message_id: Set(message_id),
            envelope_from: Set(envelope_from.to_string()),
            recipients: Set(recipients),
            status: Set("queued".to_string()),
            attempts: Set(0),
            next_attempt_at: Set(now),
            last_error: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        }
        .insert(self.connection())
        .await
        .map_err(db_error)?;
        Ok(true)
    }

    /// Requeue entries left in `submitting` by an interrupted process.
    pub async fn recover_interrupted_outbox(&self) -> Result<u64> {
        let result = outbox::Entity::update_many()
            .col_expr(outbox::Column::Status, Expr::value("retry".to_string()))
            .col_expr(outbox::Column::NextAttemptAt, Expr::value(now_epoch()))
            .col_expr(
                outbox::Column::LastError,
                Expr::value(Some("submission interrupted by restart".to_string())),
            )
            .col_expr(outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(outbox::Column::Status.eq("submitting"))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected)
    }

    /// Return the oldest due Outbox entry for an account.
    pub async fn next_due_outbox(
        &self,
        account: AccountId,
        now: i64,
    ) -> Result<Option<OutboxMessage>> {
        let account_id = i64::try_from(account.get())
            .map_err(|_| Error::InvalidData("account id does not fit".to_string()))?;
        let model = outbox::Entity::find()
            .filter(outbox::Column::AccountId.eq(account_id))
            .filter(outbox::Column::Status.is_in(["queued", "retry"]))
            .filter(outbox::Column::NextAttemptAt.lte(now))
            .order_by_asc(outbox::Column::NextAttemptAt)
            .order_by_asc(outbox::Column::Id)
            .one(self.connection())
            .await
            .map_err(db_error)?;
        model.map(outbox_from_model).transpose()
    }

    /// Claim a due entry for submission. Returns false if another worker won.
    pub async fn mark_outbox_submitting(&self, id: i64) -> Result<bool> {
        let result = outbox::Entity::update_many()
            .col_expr(
                outbox::Column::Status,
                Expr::value("submitting".to_string()),
            )
            .col_expr(outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(outbox::Column::Id.eq(id))
            .filter(outbox::Column::Status.is_in(["queued", "retry"]))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected == 1)
    }

    pub async fn mark_outbox_submitted(&self, id: i64) -> Result<()> {
        outbox::Entity::update_many()
            .col_expr(outbox::Column::Status, Expr::value("submitted".to_string()))
            .col_expr(
                outbox::Column::LastError,
                Expr::value(Option::<String>::None),
            )
            .col_expr(outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(outbox::Column::Id.eq(id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn mark_outbox_retry(
        &self,
        id: i64,
        attempts: i32,
        next_attempt_at: i64,
        error: &str,
    ) -> Result<()> {
        outbox::Entity::update_many()
            .col_expr(outbox::Column::Status, Expr::value("retry".to_string()))
            .col_expr(outbox::Column::Attempts, Expr::value(attempts))
            .col_expr(outbox::Column::NextAttemptAt, Expr::value(next_attempt_at))
            .col_expr(
                outbox::Column::LastError,
                Expr::value(Some(error.to_string())),
            )
            .col_expr(outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(outbox::Column::Id.eq(id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn mark_outbox_failed(&self, id: i64, attempts: i32, error: &str) -> Result<()> {
        outbox::Entity::update_many()
            .col_expr(outbox::Column::Status, Expr::value("failed".to_string()))
            .col_expr(outbox::Column::Attempts, Expr::value(attempts))
            .col_expr(
                outbox::Column::LastError,
                Expr::value(Some(error.to_string())),
            )
            .col_expr(outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(outbox::Column::Id.eq(id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// List Outbox entries for an account, newest first.
    pub async fn list_outbox(&self, account: AccountId) -> Result<Vec<OutboxMessage>> {
        let account_id = i64::try_from(account.get())
            .map_err(|_| Error::InvalidData("account id does not fit".to_string()))?;
        let rows = outbox::Entity::find()
            .filter(outbox::Column::AccountId.eq(account_id))
            .order_by_desc(outbox::Column::Id)
            .all(self.connection())
            .await
            .map_err(db_error)?;
        rows.into_iter().map(outbox_from_model).collect()
    }
}

fn outbox_from_model(model: outbox::Model) -> Result<OutboxMessage> {
    Ok(OutboxMessage {
        id: model.id,
        account: AccountId::new(
            u64::try_from(model.account_id)
                .map_err(|_| Error::Database("invalid outbox account id".to_string()))?,
        ),
        message: MessageId::new(
            u64::try_from(model.message_id)
                .map_err(|_| Error::Database("invalid outbox message id".to_string()))?,
        ),
        envelope_from: model.envelope_from,
        recipients: serde_json::from_str(&model.recipients)
            .map_err(|error| Error::Database(format!("decode outbox recipients: {error}")))?,
        status: model.status,
        attempts: model.attempts,
        next_attempt_at: model.next_attempt_at,
        last_error: model.last_error,
    })
}
