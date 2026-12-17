use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "accounts")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub uuid: String,
    pub local_name: String,
    pub upstream_host: String,
    pub upstream_port: i32,
    pub username: String,
    pub auth_reference: String,
    pub tls_mode: String,
    pub tls_server_name: Option<String>,
    pub allow_plaintext: bool,
    pub connection_limit: i32,
    pub backoff_seconds: i64,
    pub status: String,
    pub lifecycle: String,
    pub local_users: String,
    pub cached_only_serving: bool,
    pub settings_json: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
