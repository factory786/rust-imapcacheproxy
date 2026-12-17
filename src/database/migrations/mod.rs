mod m20261215_000001_create_app_metadata;
mod m20261215_000002_create_core_schema;
mod m20261215_000003_fix_app_metadata_timestamps;
mod m20261215_000004_create_search_index;
mod m20261215_000005_create_sync_events;
mod m20261215_000006_add_account_runtime_settings;
mod m20261216_000007_create_outbox;
mod m20261217_000008_add_pending_append;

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
        ]
    }
}
