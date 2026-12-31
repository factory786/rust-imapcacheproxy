mod m20261215_000001_create_app_metadata;
mod m20261215_000002_create_core_schema;
mod m20261215_000003_fix_app_metadata_timestamps;
mod m20261215_000004_create_search_index;
mod m20261215_000005_create_sync_events;
mod m20261215_000006_add_account_runtime_settings;
mod m20261216_000007_create_outbox;
mod m20261217_000008_add_pending_append;
mod m20261218_000009_add_account_lifecycle;
mod m20261219_000010_create_vault;
mod m20261220_000011_drop_vault_tables;
mod m20261230_000012_create_global_outbox;

use sea_orm_migration::prelude::*;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261215_000001_create_app_metadata::Migration),
            Box::new(m20261215_000002_create_core_schema::Migration),
            Box::new(m20261215_000003_fix_app_metadata_timestamps::Migration),
            Box::new(m20261215_000004_create_search_index::Migration),
            Box::new(m20261215_000005_create_sync_events::Migration),
            Box::new(m20261215_000006_add_account_runtime_settings::Migration),
            Box::new(m20261216_000007_create_outbox::Migration),
            Box::new(m20261217_000008_add_pending_append::Migration),
            Box::new(m20261218_000009_add_account_lifecycle::Migration),
            Box::new(m20261219_000010_create_vault::Migration),
            Box::new(m20261220_000011_drop_vault_tables::Migration),
            Box::new(m20261230_000012_create_global_outbox::Migration),
        ]
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use sea_orm::ConnectionTrait;
    use sea_orm_migration::MigratorTrait;

    use super::Migrator;
    use crate::database::{Database, DatabaseConfig};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    #[tokio::test]
    async fn account_lifecycle_migration_backfills_uuid_for_existing_rows() {
        let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "imapcacheproxy-migration-{}-{}",
            std::process::id(),
            nonce
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let config = DatabaseConfig::sqlite(dir.join("metadata.db")).unwrap();
        let database = Database::connect(&config).await.unwrap();

        Migrator::up(database.connection(), Some(8)).await.unwrap();
        database
            .connection()
            .execute_unprepared(
                "INSERT INTO accounts
                 (local_name, upstream_host, upstream_port, username, auth_reference,
                  tls_mode, tls_server_name, allow_plaintext, status, created_at, updated_at)
                 VALUES ('work', 'imap.example.com', 993, 'alice', 'work-credentials',
                         'implicit', NULL, 0, 'unknown', 0, 0)",
            )
            .await
            .unwrap();

        Migrator::up(database.connection(), Some(1)).await.unwrap();
        let row = database
            .connection()
            .query_one_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Sqlite,
                "SELECT uuid, lifecycle, local_users, cached_only_serving FROM accounts",
            ))
            .await
            .unwrap()
            .unwrap();
        let uuid: String = row.try_get("", "uuid").unwrap();
        assert_eq!(uuid.len(), 32);
        assert!(!uuid.is_empty());
        assert_eq!(row.try_get::<String>("", "lifecycle").unwrap(), "active");
        assert_eq!(row.try_get::<String>("", "local_users").unwrap(), "[]");
        assert_eq!(row.try_get::<i64>("", "cached_only_serving").unwrap(), 0);

        database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
