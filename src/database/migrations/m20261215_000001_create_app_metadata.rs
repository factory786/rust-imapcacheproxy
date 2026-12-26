use sea_orm_migration::{prelude::*, schema::*};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum AppMetadata {
    Table,
    Id,
    Key,
    Value,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(AppMetadata::Table)
                    .if_not_exists()
                    .col(pk_auto(AppMetadata::Id))
                    .col(string_uniq(AppMetadata::Key))
                    .col(text(AppMetadata::Value))
                    .col(big_integer(Alias::new("created_at")))
                    .col(big_integer(Alias::new("updated_at")))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(AppMetadata::Table).to_owned())
            .await
    }
}
