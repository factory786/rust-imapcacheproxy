use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE accounts
                    ADD COLUMN connection_limit INTEGER NOT NULL DEFAULT 1;
                 ALTER TABLE accounts
                    ADD COLUMN backoff_seconds INTEGER NOT NULL DEFAULT 30;",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE accounts DROP COLUMN backoff_seconds;
                 ALTER TABLE accounts DROP COLUMN connection_limit;",
            )
            .await?;
        Ok(())
    }
}
