use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "messages")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub mailbox_id: i64,
    pub uidvalidity: i64,
    pub uid: i64,
    pub message_id: Option<String>,
    pub internal_date: Option<i64>,
    pub size: i64,
    pub flags: String,
    pub envelope: Option<String>,
    pub headers: Option<String>,
    pub mime_structure: Option<String>,
    pub content_state: String,
    /// True until an upstream APPEND has been reconciled with its remote UID.
    pub pending_append: bool,
    pub storage_reference: Option<String>,
    pub last_sync_at: Option<i64>,
    pub last_access_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
