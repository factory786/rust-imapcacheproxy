mod m20261215_000001_create_app_metadata;
mod m20261215_000002_create_core_schema;
mod m20261215_000003_fix_app_metadata_timestamps;

use sea_orm_migration::prelude::*;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261215_000001_create_app_metadata::Migration),
            Box::new(m20261215_000002_create_core_schema::Migration),
            Box::new(m20261215_000003_fix_app_metadata_timestamps::Migration),
        ]
    }
}
