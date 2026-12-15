use sea_orm_migration::{prelude::*, schema::*};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("accounts")
                    .if_not_exists()
                    .col(pk_auto(Alias::new("id")))
                    .col(string_uniq(Alias::new("local_name")))
                    .col(string(Alias::new("upstream_host")))
                    .col(integer(Alias::new("upstream_port")))
                    .col(string(Alias::new("username")))
                    .col(string(Alias::new("auth_reference")))
                    .col(string(Alias::new("tls_mode")))
                    .col(string_null(Alias::new("tls_server_name")))
                    .col(boolean(Alias::new("allow_plaintext")))
                    .col(string(Alias::new("status")))
                    .col(big_integer(Alias::new("created_at")))
                    .col(big_integer(Alias::new("updated_at")))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("mailboxes")
                    .if_not_exists()
                    .col(pk_auto(Alias::new("id")))
                    .col(big_integer(Alias::new("account_id")))
                    .col(string(Alias::new("remote_name")))
                    .col(text(Alias::new("attributes")))
                    .col(big_integer_null(Alias::new("uidvalidity")))
                    .col(big_integer_null(Alias::new("uidnext")))
                    .col(big_integer_null(Alias::new("highest_modseq")))
                    .col(big_integer_null(Alias::new("last_sync_at")))
                    .col(string(Alias::new("sync_status")))
                    .col(big_integer(Alias::new("created_at")))
                    .col(big_integer(Alias::new("updated_at")))
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_mailboxes_account")
                            .from("mailboxes", "account_id")
                            .to("accounts", "id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("messages")
                    .if_not_exists()
                    .col(pk_auto(Alias::new("id")))
                    .col(big_integer(Alias::new("mailbox_id")))
                    .col(big_integer(Alias::new("uidvalidity")))
                    .col(big_integer(Alias::new("uid")))
                    .col(string_null(Alias::new("message_id")))
                    .col(big_integer_null(Alias::new("internal_date")))
                    .col(big_integer(Alias::new("size")))
                    .col(text(Alias::new("flags")))
                    .col(text_null(Alias::new("envelope")))
                    .col(text_null(Alias::new("headers")))
                    .col(text_null(Alias::new("mime_structure")))
                    .col(string(Alias::new("content_state")))
                    .col(string_null(Alias::new("storage_reference")))
                    .col(big_integer_null(Alias::new("last_sync_at")))
                    .col(big_integer_null(Alias::new("last_access_at")))
                    .col(big_integer(Alias::new("created_at")))
                    .col(big_integer(Alias::new("updated_at")))
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_messages_mailbox")
                            .from("messages", "mailbox_id")
                            .to("mailboxes", "id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("sync_state")
                    .if_not_exists()
                    .col(pk_auto(Alias::new("id")))
                    .col(big_integer(Alias::new("mailbox_id")))
                    .col(big_integer_null(Alias::new("last_uid_checked")))
                    .col(big_integer_null(Alias::new("highest_modseq")))
                    .col(big_integer_null(Alias::new("last_successful_sync")))
                    .col(big_integer_null(Alias::new("last_attempted_sync")))
                    .col(string(Alias::new("sync_status")))
                    .col(text_null(Alias::new("last_error")))
                    .col(big_integer(Alias::new("created_at")))
                    .col(big_integer(Alias::new("updated_at")))
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_sync_state_mailbox")
                            .from("sync_state", "mailbox_id")
                            .to("mailboxes", "id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("pending_operations")
                    .if_not_exists()
                    .col(pk_auto(Alias::new("id")))
                    .col(big_integer(Alias::new("account_id")))
                    .col(big_integer(Alias::new("mailbox_id")))
                    .col(big_integer_null(Alias::new("message_id")))
                    .col(string(Alias::new("operation_type")))
                    .col(text(Alias::new("operation_data")))
                    .col(string(Alias::new("status")))
                    .col(integer(Alias::new("retry_count")))
                    .col(big_integer(Alias::new("created_at")))
                    .col(big_integer(Alias::new("updated_at")))
                    .col(text_null(Alias::new("last_error")))
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_pending_operations_account")
                            .from("pending_operations", "account_id")
                            .to("accounts", "id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_pending_operations_mailbox")
                            .from("pending_operations", "mailbox_id")
                            .to("mailboxes", "id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_pending_operations_message")
                            .from("pending_operations", "message_id")
                            .to("messages", "id")
                            .on_delete(ForeignKeyAction::SetNull),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .name("uq_mailboxes_account_remote")
                    .table("mailboxes")
                    .col(Alias::new("account_id"))
                    .col(Alias::new("remote_name"))
                    .unique()
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("uq_messages_identity")
                    .table("messages")
                    .col(Alias::new("mailbox_id"))
                    .col(Alias::new("uidvalidity"))
                    .col(Alias::new("uid"))
                    .unique()
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_messages_mailbox_uid")
                    .table("messages")
                    .col(Alias::new("mailbox_id"))
                    .col(Alias::new("uid"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("uq_sync_state_mailbox")
                    .table("sync_state")
                    .col(Alias::new("mailbox_id"))
                    .unique()
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_pending_operations_account_status")
                    .table("pending_operations")
                    .col(Alias::new("account_id"))
                    .col(Alias::new("status"))
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table("pending_operations").to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table("sync_state").to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table("messages").to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table("mailboxes").to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table("accounts").to_owned())
            .await
    }
}
