use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE accounts ADD COLUMN uuid TEXT NOT NULL DEFAULT '';
                 ALTER TABLE accounts ADD COLUMN lifecycle TEXT NOT NULL DEFAULT 'active';
                 ALTER TABLE accounts ADD COLUMN local_users TEXT NOT NULL DEFAULT '[]';
                 ALTER TABLE accounts ADD COLUMN cached_only_serving INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE accounts ADD COLUMN settings_json TEXT NOT NULL DEFAULT '{}';
                 UPDATE accounts SET uuid = lower(hex(randomblob(16))) WHERE uuid = '';
                 CREATE INDEX IF NOT EXISTS idx_accounts_uuid ON accounts (uuid);",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "DROP INDEX IF EXISTS idx_accounts_uuid;
                 ALTER TABLE accounts DROP COLUMN settings_json;
                 ALTER TABLE accounts DROP COLUMN cached_only_serving;
                 ALTER TABLE accounts DROP COLUMN local_users;
                 ALTER TABLE accounts DROP COLUMN lifecycle;
                 ALTER TABLE accounts DROP COLUMN uuid;",
            )
            .await?;
        Ok(())
    }
}
