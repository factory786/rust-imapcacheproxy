use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE TABLE sync_events (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    account_id INTEGER NOT NULL,
                    mailbox_id INTEGER NOT NULL,
                    sequence INTEGER NOT NULL,
                    event_type TEXT NOT NULL,
                    payload TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    FOREIGN KEY (account_id) REFERENCES accounts(id) ON DELETE CASCADE,
                    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE,
                    UNIQUE (mailbox_id, sequence)
                );
                CREATE INDEX idx_sync_events_mailbox_sequence
                    ON sync_events (mailbox_id, sequence);
                CREATE TABLE sync_event_checkpoints (
                    consumer TEXT NOT NULL,
                    mailbox_id INTEGER NOT NULL,
                    last_sequence INTEGER NOT NULL DEFAULT 0,
                    updated_at INTEGER NOT NULL,
                    PRIMARY KEY (consumer, mailbox_id),
                    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
                );",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "DROP TABLE IF EXISTS sync_event_checkpoints;
                 DROP TABLE IF EXISTS sync_events;",
            )
            .await?;
        Ok(())
    }
}
