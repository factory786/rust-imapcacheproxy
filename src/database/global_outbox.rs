use sea_orm::sea_query::Expr;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::error::{Error, Result};

use super::entities::global_outbox;
use super::{db_error, now_epoch, Database};

/// A message queued for submission through the global SMTP fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalOutboxMessage {
    pub id: i64,
    pub envelope_from: String,
    pub recipients: Vec<String>,
    pub content: Vec<u8>,
    pub status: String,
    pub attempts: i32,
    pub next_attempt_at: i64,
    pub last_error: Option<String>,
}

impl Database {
    pub async fn enqueue_global_outbox(
        &self,
        envelope_from: &str,
        recipients: &[String],
        content: &[u8],
    ) -> Result<i64> {
        if recipients.is_empty() {
            return Err(Error::InvalidData(
                "global outbox message requires at least one recipient".to_string(),
            ));
        }
        if content.is_empty() {
            return Err(Error::InvalidData(
                "global outbox message content must not be empty".to_string(),
            ));
        }
        let recipients = serde_json::to_string(recipients)
            .map_err(|error| Error::Database(format!("serialize recipients: {error}")))?;
        let now = now_epoch();
        let inserted = global_outbox::ActiveModel {
            envelope_from: Set(envelope_from.to_string()),
            recipients: Set(recipients),
            content: Set(content.to_vec()),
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
        Ok(inserted.id)
    }

    pub async fn recover_interrupted_global_outbox(&self) -> Result<u64> {
        let result = global_outbox::Entity::update_many()
            .col_expr(
                global_outbox::Column::Status,
                Expr::value("retry".to_string()),
            )
            .col_expr(
                global_outbox::Column::NextAttemptAt,
                Expr::value(now_epoch()),
            )
            .col_expr(
                global_outbox::Column::LastError,
                Expr::value(Some("submission interrupted by restart".to_string())),
            )
            .col_expr(global_outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(global_outbox::Column::Status.eq("submitting"))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected)
    }

    pub async fn next_due_global_outbox(&self, now: i64) -> Result<Option<GlobalOutboxMessage>> {
        let model = global_outbox::Entity::find()
            .filter(global_outbox::Column::Status.is_in(["queued", "retry"]))
            .filter(global_outbox::Column::NextAttemptAt.lte(now))
            .order_by_asc(global_outbox::Column::NextAttemptAt)
            .order_by_asc(global_outbox::Column::Id)
            .one(self.connection())
            .await
            .map_err(db_error)?;
        model.map(global_outbox_from_model).transpose()
    }

    pub async fn mark_global_outbox_submitting(&self, id: i64) -> Result<bool> {
        let result = global_outbox::Entity::update_many()
            .col_expr(
                global_outbox::Column::Status,
                Expr::value("submitting".to_string()),
            )
            .col_expr(global_outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(global_outbox::Column::Id.eq(id))
            .filter(global_outbox::Column::Status.is_in(["queued", "retry"]))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected == 1)
    }

    pub async fn mark_global_outbox_submitted(&self, id: i64) -> Result<()> {
        global_outbox::Entity::update_many()
            .col_expr(
                global_outbox::Column::Status,
                Expr::value("submitted".to_string()),
            )
            .col_expr(
                global_outbox::Column::LastError,
                Expr::value(Option::<String>::None),
            )
            .col_expr(global_outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(global_outbox::Column::Id.eq(id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn mark_global_outbox_retry(
        &self,
        id: i64,
        attempts: i32,
        next_attempt_at: i64,
        error: &str,
    ) -> Result<()> {
        global_outbox::Entity::update_many()
            .col_expr(
                global_outbox::Column::Status,
                Expr::value("retry".to_string()),
            )
            .col_expr(global_outbox::Column::Attempts, Expr::value(attempts))
            .col_expr(
                global_outbox::Column::NextAttemptAt,
                Expr::value(next_attempt_at),
            )
            .col_expr(
                global_outbox::Column::LastError,
                Expr::value(Some(error.to_string())),
            )
            .col_expr(global_outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(global_outbox::Column::Id.eq(id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn mark_global_outbox_failed(
        &self,
        id: i64,
        attempts: i32,
        error: &str,
    ) -> Result<()> {
        global_outbox::Entity::update_many()
            .col_expr(
                global_outbox::Column::Status,
                Expr::value("failed".to_string()),
            )
            .col_expr(global_outbox::Column::Attempts, Expr::value(attempts))
            .col_expr(
                global_outbox::Column::LastError,
                Expr::value(Some(error.to_string())),
            )
            .col_expr(global_outbox::Column::UpdatedAt, Expr::value(now_epoch()))
            .filter(global_outbox::Column::Id.eq(id))
            .exec(self.connection())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn list_global_outbox(&self) -> Result<Vec<GlobalOutboxMessage>> {
        let rows = global_outbox::Entity::find()
            .order_by_desc(global_outbox::Column::Id)
            .all(self.connection())
            .await
            .map_err(db_error)?;
        rows.into_iter().map(global_outbox_from_model).collect()
    }
}

fn global_outbox_from_model(model: global_outbox::Model) -> Result<GlobalOutboxMessage> {
    Ok(GlobalOutboxMessage {
        id: model.id,
        envelope_from: model.envelope_from,
        recipients: serde_json::from_str(&model.recipients).map_err(|error| {
            Error::Database(format!("decode global outbox recipients: {error}"))
        })?,
        content: model.content,
        status: model.status,
        attempts: model.attempts,
        next_attempt_at: model.next_attempt_at,
        last_error: model.last_error,
    })
}
