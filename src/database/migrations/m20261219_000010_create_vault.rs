use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE TABLE account_auth (
                     account_uuid TEXT PRIMARY KEY,
                     auth_method TEXT NOT NULL DEFAULT 'password',
                     auth_state TEXT NOT NULL DEFAULT 'pending',
                     updated_at INTEGER NOT NULL
                 );
                 CREATE TABLE vault_users (
                     id INTEGER PRIMARY KEY,
                     username TEXT NOT NULL UNIQUE,
                     kdf_salt BLOB NOT NULL,
                     kdf_memory_kib INTEGER NOT NULL,
                     kdf_iterations INTEGER NOT NULL,
                     kdf_parallelism INTEGER NOT NULL,
                     verifier_nonce BLOB NOT NULL,
                     verifier_ciphertext BLOB NOT NULL,
                     created_at INTEGER NOT NULL,
                     updated_at INTEGER NOT NULL
                 );
                 CREATE TABLE vault_account_keys (
                     user_id INTEGER NOT NULL,
                     account_uuid TEXT NOT NULL,
                     key_version INTEGER NOT NULL,
                     nonce BLOB NOT NULL,
                     wrapped_key BLOB NOT NULL,
                     updated_at INTEGER NOT NULL,
                     PRIMARY KEY (user_id, account_uuid),
                     FOREIGN KEY (user_id) REFERENCES vault_users(id) ON DELETE CASCADE
                 );
                 CREATE TABLE vault_credentials (
                     account_uuid TEXT NOT NULL,
                     secret_type TEXT NOT NULL,
                     key_version INTEGER NOT NULL,
                     nonce BLOB NOT NULL,
                     ciphertext BLOB NOT NULL,
                     updated_at INTEGER NOT NULL,
                     PRIMARY KEY (account_uuid, secret_type)
                 );",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "DROP TABLE IF EXISTS vault_credentials;
                 DROP TABLE IF EXISTS vault_account_keys;
                 DROP TABLE IF EXISTS vault_users;
                 DROP TABLE IF EXISTS account_auth;",
            )
            .await?;
        Ok(())
    }
}
