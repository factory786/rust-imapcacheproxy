use sea_orm::DbBackend;
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if manager.get_database_backend() != DbBackend::Sqlite {
            return Ok(());
        }

        manager
            .get_connection()
            .execute_unprepared(
                r#"
CREATE TABLE app_metadata_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key TEXT NOT NULL UNIQUE,
    value TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
INSERT INTO app_metadata_new (id, key, value, created_at, updated_at)
SELECT id, key, value,
    CASE WHEN typeof(created_at) = 'text'
         THEN COALESCE(CAST(strftime('%s', created_at) AS INTEGER), 0)
         ELSE CAST(created_at AS INTEGER) END,
    CASE WHEN typeof(updated_at) = 'text'
         THEN COALESCE(CAST(strftime('%s', updated_at) AS INTEGER), 0)
         ELSE CAST(updated_at AS INTEGER) END
FROM app_metadata;
DROP TABLE app_metadata;
ALTER TABLE app_metadata_new RENAME TO app_metadata;
"#,
            )
            .await?;
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
