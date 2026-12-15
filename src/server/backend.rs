use std::sync::Arc;

use crate::database::Database;
use crate::error::{Error, Result};
use crate::mailbox::{
    local_mailbox_name, split_local_mailbox_name, AccountId, Mailbox, Message, MessageSection,
    SearchQuery, SearchResult,
};
use crate::storage::{MessageStore, StorageReference, StoredContent};

/// A mailbox addressable by its account-scoped local name.
#[derive(Debug, Clone)]
pub struct ScopedMailbox {
    pub mailbox: Mailbox,
    pub local_name: String,
}

/// Local state needed to answer SELECT, STATUS, SEARCH, and FETCH.
#[derive(Debug, Clone)]
pub struct MailboxSnapshot {
    pub scoped: ScopedMailbox,
    pub uidvalidity: u32,
    pub uidnext: u32,
    pub messages: Vec<Message>,
    pub recent: u32,
    pub unseen: u32,
}

/// Read-only local mailbox backend used by the client-facing server.
pub struct LocalBackend {
    database: Arc<Database>,
    store: Arc<dyn MessageStore>,
}

impl LocalBackend {
    pub fn new(database: Arc<Database>, store: Arc<dyn MessageStore>) -> Self {
        Self { database, store }
    }

    pub fn database(&self) -> &Database {
        &self.database
    }

    pub fn store(&self) -> &dyn MessageStore {
        self.store.as_ref()
    }

    pub async fn list_mailboxes(&self, account_ids: &[AccountId]) -> Result<Vec<ScopedMailbox>> {
        let mut result = Vec::new();
        for account_id in account_ids {
            let account = self.database.find_account(*account_id).await?;
            for mailbox in self.database.list_mailboxes(*account_id).await? {
                let local_name = local_mailbox_name(&account.name, &mailbox.remote_name)?;
                result.push(ScopedMailbox {
                    mailbox,
                    local_name,
                });
            }
        }
        result.sort_by(|left, right| left.local_name.cmp(&right.local_name));
        Ok(result)
    }

    pub async fn resolve_mailbox(
        &self,
        account_ids: &[AccountId],
        local_name: &str,
    ) -> Result<ScopedMailbox> {
        let (account_name, remote_name) = split_local_mailbox_name(local_name)?;
        for account_id in account_ids {
            let account = self.database.find_account(*account_id).await?;
            if account.name != account_name {
                continue;
            }
            if let Some(mailbox) = self
                .database
                .list_mailboxes(*account_id)
                .await?
                .into_iter()
                .find(|mailbox| mailbox.remote_name == remote_name)
            {
                return Ok(ScopedMailbox {
                    mailbox,
                    local_name: local_name.to_string(),
                });
            }
        }
        Err(Error::NotFound(format!("mailbox {local_name}")))
    }

    pub async fn snapshot(&self, scoped: ScopedMailbox) -> Result<MailboxSnapshot> {
        let uidvalidity = scoped.mailbox.uidvalidity.ok_or_else(|| {
            Error::Unavailable(format!(
                "mailbox {} has not been synchronized",
                scoped.local_name
            ))
        })?;
        let messages = self
            .database
            .list_messages(&scoped.mailbox, uidvalidity)
            .await?;
        let recent = messages
            .iter()
            .filter(|message| message.flags.recent)
            .count() as u32;
        let unseen = messages
            .iter()
            .filter(|message| !message.flags.seen)
            .count() as u32;
        let max_uid = messages
            .iter()
            .map(|message| message.identity.uid())
            .max()
            .unwrap_or(0);
        let uidnext = scoped
            .mailbox
            .uidnext
            .unwrap_or_else(|| max_uid.saturating_add(1))
            .max(1);
        Ok(MailboxSnapshot {
            scoped,
            uidvalidity,
            uidnext,
            messages,
            recent,
            unseen,
        })
    }

    pub async fn search_messages(
        &self,
        scoped: &ScopedMailbox,
        uidvalidity: u32,
        query: &SearchQuery,
    ) -> Result<SearchResult> {
        self.database
            .search_messages(&scoped.mailbox, uidvalidity, query)
            .await
    }

    pub fn read_section(
        &self,
        message: &Message,
        section: &MessageSection,
    ) -> Result<StoredContent> {
        let Some(reference) = message.storage_reference.as_deref() else {
            return Ok(StoredContent::NotCached);
        };
        let reference = StorageReference::new(reference)?;
        self.store.read_section(&reference, section)
    }
}
