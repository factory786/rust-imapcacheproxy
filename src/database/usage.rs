use async_trait::async_trait;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::error::Result;
use crate::storage::UsageSnapshotStore;

use super::entities::app_metadata;
use super::{db_error, now_epoch, Database};

const USAGE_SNAPSHOT_KEY: &str = "storage.usage.total_bytes";

#[async_trait]
impl UsageSnapshotStore for Database {
    async fn load_usage_total(&self) -> Result<Option<u64>> {
        let row = app_metadata::Entity::find()
            .filter(app_metadata::Column::Key.eq(USAGE_SNAPSHOT_KEY))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        Ok(row.and_then(|row| row.value.parse().ok()))
    }

    async fn save_usage_total(&self, total_bytes: u64) -> Result<()> {
        let existing = app_metadata::Entity::find()
            .filter(app_metadata::Column::Key.eq(USAGE_SNAPSHOT_KEY))
            .one(self.connection())
            .await
            .map_err(db_error)?;
        if let Some(row) = existing {
            let mut active: app_metadata::ActiveModel = row.into();
            active.value = Set(total_bytes.to_string());
            active.updated_at = Set(now_epoch());
            active.update(self.connection()).await.map_err(db_error)?;
        } else {
            app_metadata::ActiveModel {
                key: Set(USAGE_SNAPSHOT_KEY.to_string()),
                value: Set(total_bytes.to_string()),
                created_at: Set(now_epoch()),
                updated_at: Set(now_epoch()),
                ..Default::default()
            }
            .insert(self.connection())
            .await
            .map_err(db_error)?;
        }
        Ok(())
    }
}
