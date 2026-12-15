use std::sync::Arc;

use serde_json::json;

use crate::database::Database;
use crate::error::{Error, Result};
use crate::mailbox::{
    local_mailbox_name, split_local_mailbox_name, AccountId, FlagUpdate, FlagUpdateMode, Flags,
    Mailbox, Message, MessageSection, SearchQuery, SearchResult,
};
use crate::storage::{publish_message, MessageStore, StorageReference, StoredContent};
use crate::upstream::RemoteMessageMetadata;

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

/// Local mailbox backend used by the client-facing server.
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

    /// Apply a local flag change and queue it for upstream replay.
    pub async fn update_flags(
        &self,
        scoped: &ScopedMailbox,
        uidvalidity: u32,
        update: &FlagUpdate,
    ) -> Result<Vec<Message>> {
        let mut updated = Vec::new();
        for uid in &update.uids {
            let Some(message) = self
                .database
                .find_message_in_mailbox(&scoped.mailbox, uidvalidity, *uid)
                .await?
            else {
                continue;
            };
            let base = message.flags.clone();
            let flags = apply_flag_update(&base, update.mode, &update.flags);
            if !self
                .database
                .update_message_flags(&scoped.mailbox, uidvalidity, *uid, &flags)
                .await?
            {
                continue;
            }
            self.database
                .enqueue_mailbox_operation(
                    scoped.mailbox.account,
                    scoped.mailbox.id,
                    Some(message.id),
                    "set_flags",
                    &json!({
                        "uid": uid,
                        "mode": flag_mode_name(update.mode),
                        "flags": flags,
                        "base_flags": base,
                    }),
                )
                .await?;
            updated.push(Message { flags, ..message });
        }
        Ok(updated)
    }

    /// Delete messages locally and queue the upstream expunge.
    pub async fn expunge(
        &self,
        scoped: &ScopedMailbox,
        uidvalidity: u32,
        uids: Option<Vec<u32>>,
    ) -> Result<Vec<u32>> {
        let explicit = uids.is_some();
        let candidates = match uids {
            Some(uids) => uids,
            None => self
                .database
                .list_messages(&scoped.mailbox, uidvalidity)
                .await?
                .into_iter()
                .filter(|message| message.flags.deleted)
                .map(|message| message.identity.uid())
                .collect(),
        };
        let mut removed = Vec::new();
        for uid in candidates {
            if explicit {
                let Some(message) = self
                    .database
                    .find_message_in_mailbox(&scoped.mailbox, uidvalidity, uid)
                    .await?
                else {
                    continue;
                };
                if !message.flags.deleted {
                    continue;
                }
            }
            if let Some(message) = self
                .database
                .delete_message_by_uid(&scoped.mailbox, uidvalidity, uid)
                .await?
            {
                if let Some(reference) = message.storage_reference.as_deref() {
                    let reference = StorageReference::new(reference)?;
                    self.store.remove(&reference)?;
                }
                removed.push(uid);
            }
        }
        if !removed.is_empty() {
            self.database
                .enqueue_mailbox_operation(
                    scoped.mailbox.account,
                    scoped.mailbox.id,
                    None,
                    "expunge",
                    &json!({ "uids": removed }),
                )
                .await?;
        }
        Ok(removed)
    }

    /// Copy or move messages to another local mailbox and queue the upstream operation.
    pub async fn transfer(
        &self,
        source: &ScopedMailbox,
        source_uidvalidity: u32,
        destination: &ScopedMailbox,
        uids: &[u32],
        move_messages: bool,
    ) -> Result<()> {
        let mut copied_uids = Vec::new();
        for uid in uids {
            let Some(message) = self
                .database
                .find_message_in_mailbox(&source.mailbox, source_uidvalidity, *uid)
                .await?
            else {
                continue;
            };
            let new_uid = self
                .database
                .allocate_local_uid(&destination.mailbox)
                .await?;
            let copied = self
                .database
                .upsert_message_metadata(
                    &destination.mailbox,
                    &RemoteMessageMetadata {
                        uid: new_uid,
                        flags: message.flags.clone(),
                        internal_date: message.internal_date,
                        size: message.size,
                        envelope: message.envelope.clone(),
                        headers: message.headers.clone(),
                        mime: message.mime.clone(),
                    },
                )
                .await?;
            if let Some(reference) = message.storage_reference.as_deref() {
                let reference = StorageReference::new(reference)?;
                if let Some(content) = self.store.load(&reference)? {
                    publish_message(
                        self.store.as_ref(),
                        self.database.as_ref(),
                        copied.id,
                        &content,
                    )
                    .await?;
                }
            }
            copied_uids.push(*uid);
            if move_messages {
                let removed = self
                    .database
                    .delete_message_by_uid(&source.mailbox, source_uidvalidity, *uid)
                    .await?;
                if let Some(reference) = removed
                    .as_ref()
                    .and_then(|message| message.storage_reference.as_deref())
                {
                    let reference = StorageReference::new(reference)?;
                    self.store.remove(&reference)?;
                }
            }
        }
        if !copied_uids.is_empty() {
            self.database
                .enqueue_mailbox_operation(
                    source.mailbox.account,
                    source.mailbox.id,
                    None,
                    if move_messages { "move" } else { "copy" },
                    &json!({
                        "uids": copied_uids,
                        "destination": destination.mailbox.remote_name,
                    }),
                )
                .await?;
        }
        Ok(())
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

fn apply_flag_update(base: &Flags, mode: FlagUpdateMode, update: &Flags) -> Flags {
    let mut flags = base.clone();
    match mode {
        FlagUpdateMode::Replace => flags = update.clone(),
        FlagUpdateMode::Add => {
            flags.seen |= update.seen;
            flags.answered |= update.answered;
            flags.flagged |= update.flagged;
            flags.deleted |= update.deleted;
            flags.draft |= update.draft;
            flags.recent |= update.recent;
            flags.keywords.extend(update.keywords.iter().cloned());
        }
        FlagUpdateMode::Remove => {
            flags.seen &= !update.seen;
            flags.answered &= !update.answered;
            flags.flagged &= !update.flagged;
            flags.deleted &= !update.deleted;
            flags.draft &= !update.draft;
            flags.recent &= !update.recent;
            for keyword in &update.keywords {
                flags.keywords.remove(keyword);
            }
        }
    }
    flags
}

fn flag_mode_name(mode: FlagUpdateMode) -> &'static str {
    match mode {
        FlagUpdateMode::Add => "add",
        FlagUpdateMode::Remove => "remove",
        FlagUpdateMode::Replace => "replace",
    }
}
