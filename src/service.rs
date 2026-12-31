use std::io::Cursor;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::json;

use crate::config::{AccountLifecycle, EffectiveMailboxPolicy, PolicyRegistry};
use crate::database::{
    Database, MailboxOperation, MailboxSyncCheckpoint, MailboxSyncCursor, OutboxMessage,
    PendingBodyDownload, SyncEvent,
};
use crate::error::{Error, Result};
use crate::mailbox::{
    local_mailbox_name, local_mailbox_segment, remote_mailbox_name, split_local_mailbox_name,
    Account, AccountId, AccountStatus, Envelope, FlagUpdate, FlagUpdateMode, Flags, Mailbox,
    MailboxId, Message, MessageId, MessageSection, SearchQuery, SearchResult,
};
use crate::message_parse::parse_message_metadata;
use crate::storage::{
    publish_message, MessageStore, SectionStream, StorageReference, StoredContent,
};
use crate::upstream::{
    is_transient_network_error, ContentFetchCoordinator, RemoteMailbox, RemoteMessageMetadata,
};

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

/// M1-service: the sole owner of local mailbox data.
///
/// Database and message-store handles are private. The front-facing server
/// and S1 use only the typed operations exposed here.
pub struct MailboxService {
    database: Arc<Database>,
    store: Arc<dyn MessageStore>,
    content_source: Option<Arc<dyn UpstreamContentSource>>,
    content_coordinator: ContentFetchCoordinator,
    policies: Arc<RwLock<PolicyRegistry>>,
    cached_only_serving_allowed: bool,
}

/// Fetches complete message content from an account's upstream server.
#[async_trait::async_trait]
pub trait UpstreamContentSource: Send + Sync {
    async fn fetch_content(
        &self,
        account: &Account,
        mailbox: &Mailbox,
        uid: u32,
    ) -> Result<Vec<u8>>;
}

impl MailboxService {
    pub fn new(database: Arc<Database>, store: Arc<dyn MessageStore>) -> Self {
        Self {
            database,
            store,
            content_source: None,
            content_coordinator: ContentFetchCoordinator::new(),
            policies: Arc::new(RwLock::new(PolicyRegistry::default())),
            cached_only_serving_allowed: false,
        }
    }

    pub fn with_cached_only_serving(mut self, allowed: bool) -> Self {
        self.cached_only_serving_allowed = allowed;
        self
    }

    pub fn with_content_source(mut self, source: Arc<dyn UpstreamContentSource>) -> Self {
        self.content_source = Some(source);
        self
    }

    pub fn with_policies(self, policies: Arc<PolicyRegistry>) -> Self {
        self.with_shared_policies(Arc::new(RwLock::new((*policies).clone())))
    }

    pub fn with_shared_policies(mut self, policies: Arc<RwLock<PolicyRegistry>>) -> Self {
        self.policies = policies;
        self
    }

    pub fn policy_for(&self, account: AccountId, mailbox: &str) -> EffectiveMailboxPolicy {
        self.policies
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .policy_for(account, mailbox)
    }

    pub fn account_policy(&self, account: AccountId) -> EffectiveMailboxPolicy {
        self.policies
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .account_policy(account)
    }

    pub fn replace_policies(&self, policies: PolicyRegistry) {
        *self
            .policies
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policies;
    }

    pub fn policies_snapshot(&self) -> PolicyRegistry {
        self.policies
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    // ----- Accounts -----------------------------------------------------

    pub async fn list_accounts(&self) -> Result<Vec<Account>> {
        self.database.list_accounts().await
    }

    pub async fn find_account(&self, id: AccountId) -> Result<Account> {
        self.database.find_account(id).await
    }

    pub async fn set_account_status(&self, id: AccountId, status: AccountStatus) -> Result<()> {
        self.database.set_account_status(id, status).await
    }

    // ----- Mailbox queries ---------------------------------------------

    pub async fn list_account_mailboxes(&self, account: AccountId) -> Result<Vec<Mailbox>> {
        self.database.list_mailboxes(account).await
    }

    pub async fn find_mailbox(&self, id: MailboxId) -> Result<Mailbox> {
        self.database.find_mailbox(id).await
    }

    pub async fn upsert_mailbox(
        &self,
        account: AccountId,
        remote: &RemoteMailbox,
    ) -> Result<Mailbox> {
        self.database.upsert_mailbox(account, remote).await
    }

    pub async fn mark_mailbox_sync_started(&self, id: MailboxId) -> Result<()> {
        self.database.mark_mailbox_sync_started(id).await
    }

    pub async fn mark_mailbox_sync_completed(
        &self,
        id: MailboxId,
        uidnext: Option<u32>,
        highest_modseq: Option<u64>,
    ) -> Result<()> {
        self.database
            .mark_mailbox_sync_completed(id, uidnext, highest_modseq)
            .await
    }

    pub async fn mark_mailbox_sync_failed(&self, id: MailboxId, error: &str) -> Result<()> {
        self.database.mark_mailbox_sync_failed(id, error).await
    }

    // ----- Synchronization state ---------------------------------------

    pub async fn load_mailbox_cursor(&self, mailbox: MailboxId) -> Result<MailboxSyncCursor> {
        self.database.load_mailbox_cursor(mailbox).await
    }

    pub async fn load_mailbox_checkpoint(
        &self,
        mailbox: MailboxId,
    ) -> Result<MailboxSyncCheckpoint> {
        self.database.load_mailbox_checkpoint(mailbox).await
    }

    pub async fn save_mailbox_cursor(
        &self,
        mailbox: MailboxId,
        cursor: MailboxSyncCursor,
        status: &str,
        last_error: Option<&str>,
    ) -> Result<()> {
        self.database
            .save_mailbox_cursor(mailbox, cursor, status, last_error)
            .await
    }

    pub async fn reset_mailbox_cursor(&self, mailbox: MailboxId) -> Result<()> {
        self.database.reset_mailbox_cursor(mailbox).await
    }

    // ----- Remote message state ----------------------------------------

    pub async fn max_message_uid(
        &self,
        mailbox: &Mailbox,
        uidvalidity: u32,
    ) -> Result<Option<u32>> {
        self.database.max_message_uid(mailbox, uidvalidity).await
    }

    pub async fn upsert_message_metadata(
        &self,
        mailbox: &Mailbox,
        remote: &RemoteMessageMetadata,
    ) -> Result<Message> {
        self.database.upsert_message_metadata(mailbox, remote).await
    }

    pub async fn list_message_uids(&self, mailbox: &Mailbox, uidvalidity: u32) -> Result<Vec<u32>> {
        self.database.list_message_uids(mailbox, uidvalidity).await
    }

    pub async fn find_message_in_mailbox(
        &self,
        mailbox: &Mailbox,
        uidvalidity: u32,
        uid: u32,
    ) -> Result<Option<Message>> {
        self.database
            .find_message_in_mailbox(mailbox, uidvalidity, uid)
            .await
    }

    pub async fn find_message_by_id(&self, id: MessageId) -> Result<Message> {
        self.database.find_message_by_id(id).await
    }

    /// Apply upstream flags. Remote-state application never queues an
    /// outbound operation.
    pub async fn apply_remote_flags(
        &self,
        mailbox: &Mailbox,
        uidvalidity: u32,
        uid: u32,
        flags: &Flags,
    ) -> Result<bool> {
        self.database
            .update_message_flags(mailbox, uidvalidity, uid, flags)
            .await
    }

    /// Remove a message that disappeared upstream. Content removal is owned by
    /// the service, not by S1.
    pub async fn delete_message_by_uid(
        &self,
        mailbox: &Mailbox,
        uidvalidity: u32,
        uid: u32,
    ) -> Result<Option<Message>> {
        let message = self
            .database
            .delete_message_by_uid(mailbox, uidvalidity, uid)
            .await?;
        if let Some(message) = &message {
            self.remove_content(message)?;
        }
        Ok(message)
    }

    pub async fn allocate_local_uid(&self, mailbox: &Mailbox) -> Result<u32> {
        self.database.allocate_local_uid(mailbox).await
    }

    pub async fn pending_flag_uids(
        &self,
        mailbox: MailboxId,
    ) -> Result<std::collections::BTreeSet<u32>> {
        self.database.pending_flag_uids(mailbox).await
    }

    // ----- Operation queue ----------------------------------------------

    pub async fn enqueue_body_download(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        message: MessageId,
    ) -> Result<bool> {
        self.database
            .enqueue_body_download(account, mailbox, message)
            .await
    }

    pub async fn pending_body_downloads(
        &self,
        account: AccountId,
    ) -> Result<Vec<PendingBodyDownload>> {
        self.database.pending_body_downloads(account).await
    }

    pub async fn complete_body_download(&self, id: i64) -> Result<()> {
        self.database.complete_body_download(id).await
    }

    pub async fn fail_body_download(&self, id: i64, error: &str) -> Result<()> {
        self.database.fail_body_download(id, error).await
    }

    // ----- Durable remote-state event log ------------------------------

    /// Append a remote-state event to a mailbox-local ordered log.
    pub async fn append_sync_event(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> Result<SyncEvent> {
        let mailbox_record = self.find_mailbox(mailbox).await?;
        if mailbox_record.account != account {
            return Err(Error::InvalidData(format!(
                "mailbox {} does not belong to account {}",
                mailbox.get(),
                account.get()
            )));
        }
        self.database
            .append_sync_event(account, mailbox, event_type, payload)
            .await
    }

    /// Read events after the consumer checkpoint or an explicit sequence.
    pub async fn read_sync_events(
        &self,
        consumer: &str,
        mailbox: MailboxId,
        after_sequence: Option<u64>,
        limit: u32,
    ) -> Result<(Vec<SyncEvent>, u64)> {
        self.database
            .read_sync_events(consumer, mailbox, after_sequence, limit)
            .await
    }

    /// Acknowledge one event in order.
    pub async fn ack_sync_event(&self, consumer: &str, event_id: i64) -> Result<u64> {
        self.database.ack_sync_event(consumer, event_id).await
    }

    /// Reset a consumer checkpoint so the mailbox log can be replayed.
    pub async fn reset_sync_event_checkpoint(
        &self,
        consumer: &str,
        mailbox: MailboxId,
    ) -> Result<()> {
        self.database
            .reset_sync_event_checkpoint(consumer, mailbox)
            .await
    }

    pub async fn enqueue_mailbox_operation(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        message: Option<MessageId>,
        operation_type: &str,
        data: &serde_json::Value,
    ) -> Result<i64> {
        self.database
            .enqueue_mailbox_operation(account, mailbox, message, operation_type, data)
            .await
    }

    pub async fn pending_rename_sources(
        &self,
        account: AccountId,
    ) -> Result<std::collections::BTreeSet<String>> {
        self.database.pending_rename_sources(account).await
    }

    pub async fn pending_mailbox_operations(
        &self,
        account: AccountId,
    ) -> Result<Vec<MailboxOperation>> {
        self.database.pending_mailbox_operations(account).await
    }

    pub async fn complete_mailbox_operation(&self, id: i64) -> Result<()> {
        self.database.complete_mailbox_operation(id).await
    }

    pub async fn retry_mailbox_operation(&self, id: i64, error: &str) -> Result<()> {
        self.database.retry_mailbox_operation(id, error).await
    }

    pub async fn conflict_mailbox_operation(&self, id: i64, error: &str) -> Result<()> {
        self.database.conflict_mailbox_operation(id, error).await
    }

    pub async fn fail_mailbox_operation(&self, id: i64, error: &str) -> Result<()> {
        self.database.fail_mailbox_operation(id, error).await
    }

    // ----- Content ------------------------------------------------------

    pub async fn publish_content(&self, id: MessageId, content: &[u8]) -> Result<StorageReference> {
        publish_message(self.store.as_ref(), self.database.as_ref(), id, content).await
    }

    pub fn load_content(&self, message: &Message) -> Result<Option<Vec<u8>>> {
        let Some(reference) = message.storage_reference.as_deref() else {
            return Ok(None);
        };
        self.store.load(&StorageReference::new(reference)?)
    }

    fn remove_content(&self, message: &Message) -> Result<()> {
        let Some(reference) = message.storage_reference.as_deref() else {
            return Ok(());
        };
        self.store.remove(&StorageReference::new(reference)?)
    }

    /// Filter account identifiers to those the local listener may expose.
    ///
    /// Active accounts are always accessible. Cached-only accounts require the
    /// global permission and their own opt-in. Disabled and pending accounts
    /// are never exposed.
    pub async fn accessible_accounts(&self, account_ids: &[AccountId]) -> Result<Vec<AccountId>> {
        let mut accessible = Vec::new();
        for account_id in account_ids {
            let model = self
                .database
                .list_account_models()
                .await?
                .into_iter()
                .find(|model| model.id == i64::try_from(account_id.get()).unwrap_or(-1));
            let Some(model) = model else {
                continue;
            };
            let lifecycle = model
                .lifecycle
                .parse()
                .unwrap_or(AccountLifecycle::Disabled);
            let allowed = match lifecycle {
                AccountLifecycle::Active => true,
                AccountLifecycle::CachedOnly => {
                    self.cached_only_serving_allowed && model.cached_only_serving
                }
                AccountLifecycle::PendingAuth | AccountLifecycle::Disabled => false,
            };
            if allowed {
                accessible.push(*account_id);
            }
        }
        Ok(accessible)
    }

    pub async fn is_cached_only(&self, account: AccountId) -> Result<bool> {
        let model = self
            .database
            .list_account_models()
            .await?
            .into_iter()
            .find(|model| model.id == i64::try_from(account.get()).unwrap_or(-1));
        Ok(model
            .map(|model| model.lifecycle == AccountLifecycle::CachedOnly.as_str())
            .unwrap_or(false))
    }

    async fn ensure_writable(&self, account: AccountId) -> Result<()> {
        if self.is_cached_only(account).await? {
            return Err(Error::Unsupported(
                "account is cached-only and is available for read-only access".to_string(),
            ));
        }
        Ok(())
    }

    async fn ensure_local_name_available(
        &self,
        account_id: AccountId,
        local_name: &str,
        except: Option<MailboxId>,
        allow_local_only: bool,
    ) -> Result<()> {
        let account = self.database.find_account(account_id).await?;
        for mailbox in self.database.list_mailboxes(account_id).await? {
            if Some(mailbox.id) == except {
                continue;
            }
            let candidate = local_mailbox_name(
                &account.name,
                &mailbox.remote_name,
                mailbox.delimiter.as_deref(),
            )?;
            if candidate == local_name {
                if allow_local_only && mailbox.local_only {
                    continue;
                }
                return Err(Error::Conflict(format!(
                    "mailbox {local_name} already exists"
                )));
            }
        }
        Ok(())
    }

    /// Return each accessible account's RFC 2342 personal namespace prefix.
    pub async fn account_namespaces(
        &self,
        account_ids: &[AccountId],
    ) -> Result<Vec<(String, String)>> {
        let mut namespaces = Vec::new();
        for account_id in account_ids {
            let account = self.database.find_account(*account_id).await?;
            namespaces.push((format!("{}/", account.name), "/".to_string()));
        }
        namespaces.sort();
        namespaces.dedup();
        Ok(namespaces)
    }

    pub async fn account_name(&self, account: AccountId) -> Result<String> {
        Ok(self.database.find_account(account).await?.name)
    }

    pub async fn list_mailboxes(&self, account_ids: &[AccountId]) -> Result<Vec<ScopedMailbox>> {
        let mut result = Vec::new();
        for account_id in account_ids {
            let account = self.database.find_account(*account_id).await?;
            for mailbox in self.database.list_mailboxes(*account_id).await? {
                let local_name = local_mailbox_name(
                    &account.name,
                    &mailbox.remote_name,
                    mailbox.delimiter.as_deref(),
                )?;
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
        if let Ok((account_name, local_segment)) = split_local_mailbox_name(local_name) {
            for account_id in account_ids {
                let account = self.database.find_account(*account_id).await?;
                if account.name != account_name {
                    continue;
                }
                let mailboxes = self.database.list_mailboxes(*account_id).await?;
                if let Some(mailbox) = mailboxes.iter().find(|mailbox| {
                    local_mailbox_name(
                        &account.name,
                        &mailbox.remote_name,
                        mailbox.delimiter.as_deref(),
                    )
                    .is_ok_and(|candidate| candidate == local_name)
                }) {
                    return Ok(ScopedMailbox {
                        mailbox: mailbox.clone(),
                        local_name: local_mailbox_name(
                            &account.name,
                            &mailbox.remote_name,
                            mailbox.delimiter.as_deref(),
                        )?,
                    });
                }
                if let Some(mailbox) = mailboxes
                    .into_iter()
                    .find(|mailbox| mailbox.remote_name == local_segment)
                {
                    return Ok(ScopedMailbox {
                        local_name: local_mailbox_name(
                            &account.name,
                            &mailbox.remote_name,
                            mailbox.delimiter.as_deref(),
                        )?,
                        mailbox,
                    });
                }
            }
        }
        if account_ids.len() == 1 {
            let account_id = account_ids[0];
            let account = self.database.find_account(account_id).await?;
            let mailboxes = self.database.list_mailboxes(account_id).await?;
            if let Some(mailbox) = mailboxes.iter().find(|mailbox| {
                local_mailbox_segment(&mailbox.remote_name, mailbox.delimiter.as_deref())
                    .is_ok_and(|candidate| candidate == local_name)
            }) {
                return Ok(ScopedMailbox {
                    mailbox: mailbox.clone(),
                    local_name: local_mailbox_name(
                        &account.name,
                        &mailbox.remote_name,
                        mailbox.delimiter.as_deref(),
                    )?,
                });
            }
            if let Some(mailbox) = mailboxes
                .into_iter()
                .find(|mailbox| mailbox.remote_name == local_name)
            {
                return Ok(ScopedMailbox {
                    local_name: local_mailbox_name(
                        &account.name,
                        &mailbox.remote_name,
                        mailbox.delimiter.as_deref(),
                    )?,
                    mailbox,
                });
            }
        }
        Err(Error::NotFound(format!("mailbox {local_name}")))
    }

    /// Delete a mailbox, queueing an upstream delete for synchronized mailboxes.
    pub async fn delete_local_mailbox(
        &self,
        account_ids: &[AccountId],
        local_name: &str,
    ) -> Result<ScopedMailbox> {
        let scoped = self.resolve_mailbox(account_ids, local_name).await?;
        self.ensure_writable(scoped.mailbox.account).await?;
        if scoped.mailbox.local_only {
            self.remove_mailbox_content(&scoped.mailbox).await?;
            self.database.delete_mailbox(scoped.mailbox.id).await?;
            return Ok(scoped);
        }
        self.database
            .set_mailbox_sync_status(scoped.mailbox.id, "pending_delete")
            .await?;
        let data = json!({"name": scoped.mailbox.remote_name});
        if let Err(error) = self
            .database
            .enqueue_mailbox_operation(
                scoped.mailbox.account,
                scoped.mailbox.id,
                None,
                "delete_mailbox",
                &data,
            )
            .await
        {
            let _ = self
                .database
                .set_mailbox_sync_status(scoped.mailbox.id, "idle")
                .await;
            return Err(error);
        }
        Ok(scoped)
    }

    async fn remove_mailbox_content(&self, mailbox: &Mailbox) -> Result<()> {
        if let Some(uidvalidity) = mailbox.uidvalidity {
            for message in self.database.list_messages(mailbox, uidvalidity).await? {
                self.remove_content(&message)?;
            }
        }
        Ok(())
    }

    pub async fn finalize_mailbox_delete(&self, mailbox: MailboxId) -> Result<()> {
        let mailbox = self.database.find_mailbox(mailbox).await?;
        self.remove_mailbox_content(&mailbox).await?;
        self.database.delete_mailbox(mailbox.id).await
    }

    pub async fn set_mailbox_sync_status(&self, id: MailboxId, status: &str) -> Result<()> {
        self.database.set_mailbox_sync_status(id, status).await
    }

    /// Rename a mailbox, queueing an upstream rename for synchronized mailboxes.
    pub async fn rename_local_mailbox(
        &self,
        account_ids: &[AccountId],
        local_name: &str,
        new_name: &str,
    ) -> Result<ScopedMailbox> {
        let scoped = self.resolve_mailbox(account_ids, local_name).await?;
        self.ensure_writable(scoped.mailbox.account).await?;
        let account = self.database.find_account(scoped.mailbox.account).await?;
        let delimiter = scoped.mailbox.delimiter.as_deref();
        let remote_name = match split_local_mailbox_name(new_name) {
            Ok((account_name, local_segment)) if account_name == account.name => {
                remote_mailbox_name(local_segment, delimiter)?
            }
            Ok(_) if account_ids.len() != 1 => {
                return Err(Error::Unavailable(
                    "mailbox name must be account-scoped when multiple accounts are accessible"
                        .to_string(),
                ));
            }
            _ if account_ids.len() == 1 => remote_mailbox_name(new_name, delimiter)?,
            _ => {
                return Err(Error::Unavailable(
                    "mailbox name must be account-scoped when multiple accounts are accessible"
                        .to_string(),
                ));
            }
        };
        let new_local_name = local_mailbox_name(
            &account.name,
            &remote_name,
            scoped.mailbox.delimiter.as_deref(),
        )?;
        self.ensure_local_name_available(
            scoped.mailbox.account,
            &new_local_name,
            Some(scoped.mailbox.id),
            false,
        )
        .await?;
        let old_name = scoped.mailbox.remote_name.clone();
        let mailbox = self
            .database
            .rename_mailbox(scoped.mailbox.id, &remote_name)
            .await?;
        if !scoped.mailbox.local_only && mailbox.remote_name != old_name {
            let data = json!({"old_name": old_name, "new_name": mailbox.remote_name});
            if let Err(error) = self
                .database
                .enqueue_mailbox_operation(
                    mailbox.account,
                    mailbox.id,
                    None,
                    "rename_mailbox",
                    &data,
                )
                .await
            {
                let _ = self
                    .database
                    .rename_mailbox(mailbox.id, &scoped.mailbox.remote_name)
                    .await;
                return Err(error);
            }
        }
        Ok(ScopedMailbox {
            local_name: local_mailbox_name(
                &account.name,
                &mailbox.remote_name,
                mailbox.delimiter.as_deref(),
            )?,
            mailbox,
        })
    }

    pub async fn rename_mailbox_by_id(&self, id: MailboxId, name: &str) -> Result<()> {
        self.database.rename_mailbox(id, name).await.map(|_| ())
    }

    /// Append a message to a local-only mailbox or queue it for an upstream mailbox.
    pub async fn append_local_message(
        &self,
        account_ids: &[AccountId],
        local_name: &str,
        flags: Flags,
        internal_date: Option<i64>,
        content: &[u8],
    ) -> Result<Message> {
        let scoped = self.resolve_mailbox(account_ids, local_name).await?;
        self.ensure_writable(scoped.mailbox.account).await?;
        let parsed = parse_message_metadata(content);
        let outbox = if scoped.mailbox.local_only
            && scoped.mailbox.remote_name.eq_ignore_ascii_case("Outbox")
        {
            let envelope = parsed.envelope.as_ref().ok_or_else(|| {
                Error::InvalidData("Outbox message must contain valid headers".to_string())
            })?;
            let recipients = outbox_recipients(envelope);
            if recipients.is_empty() {
                return Err(Error::InvalidData(
                    "Outbox message requires at least one To, Cc, or Bcc recipient".to_string(),
                ));
            }
            Some((outbox_sender(envelope), recipients))
        } else {
            None
        };
        let message = self
            .store_appended_message(&scoped, &flags, internal_date, content, parsed)
            .await?;
        if let Some((from, recipients)) = outbox {
            if let Err(error) = self
                .database
                .enqueue_outbox(scoped.mailbox.account, message.id, &from, &recipients)
                .await
            {
                let _ = self
                    .delete_message_by_uid(
                        &scoped.mailbox,
                        message.identity.uidvalidity(),
                        message.identity.uid(),
                    )
                    .await;
                return Err(error);
            }
        } else if !scoped.mailbox.local_only {
            self.database
                .mark_message_pending_append(message.id, true)
                .await?;
            let data = json!({
                "uid": message.identity.uid(),
                "flags": flags,
                "internal_date": internal_date,
            });
            if let Err(error) = self
                .database
                .enqueue_mailbox_operation(
                    scoped.mailbox.account,
                    scoped.mailbox.id,
                    Some(message.id),
                    "append",
                    &data,
                )
                .await
            {
                let _ = self
                    .database
                    .mark_message_pending_append(message.id, false)
                    .await;
                return Err(error);
            }
        }
        self.find_message_by_id(message.id).await
    }

    /// Append an SMTP submission directly to an account's local Outbox.
    pub async fn append_outbox_message(
        &self,
        account: AccountId,
        local_name: &str,
        envelope_from: &str,
        recipients: &[String],
        content: &[u8],
    ) -> Result<Message> {
        if recipients.is_empty() {
            return Err(Error::InvalidData(
                "Outbox message requires at least one recipient".to_string(),
            ));
        }
        let scoped = self.resolve_mailbox(&[account], local_name).await?;
        self.ensure_writable(account).await?;
        if !scoped.mailbox.local_only || !scoped.mailbox.remote_name.eq_ignore_ascii_case("Outbox")
        {
            return Err(Error::InvalidData(format!(
                "{} is not a local Outbox mailbox",
                scoped.local_name
            )));
        }
        let parsed = parse_message_metadata(content);
        let message = self
            .store_appended_message(&scoped, &Flags::default(), None, content, parsed)
            .await?;
        if let Err(error) = self
            .database
            .enqueue_outbox(account, message.id, envelope_from, recipients)
            .await
        {
            let _ = self
                .delete_message_by_uid(
                    &scoped.mailbox,
                    message.identity.uidvalidity(),
                    message.identity.uid(),
                )
                .await;
            return Err(error);
        }
        self.find_message_by_id(message.id).await
    }

    async fn store_appended_message(
        &self,
        scoped: &ScopedMailbox,
        flags: &Flags,
        internal_date: Option<i64>,
        content: &[u8],
        parsed: crate::message_parse::ParsedMessageMetadata,
    ) -> Result<Message> {
        let uid = self.database.allocate_local_uid(&scoped.mailbox).await?;
        let message = self
            .database
            .upsert_message_metadata(
                &scoped.mailbox,
                &RemoteMessageMetadata {
                    uid,
                    flags: flags.clone(),
                    internal_date: Some(internal_date.unwrap_or_else(crate::database::now_epoch)),
                    size: content.len() as u64,
                    envelope: parsed.envelope,
                    headers: parsed.headers,
                    mime: parsed.mime,
                },
            )
            .await?;
        if let Err(error) = self.publish_content(message.id, content).await {
            let uidvalidity = message.identity.uidvalidity();
            let _ = self
                .database
                .delete_message_by_uid(&scoped.mailbox, uidvalidity, uid)
                .await;
            return Err(error);
        }
        Ok(message)
    }

    pub async fn enqueue_global_outbox(
        &self,
        envelope_from: &str,
        recipients: &[String],
        content: &[u8],
    ) -> Result<i64> {
        self.database
            .enqueue_global_outbox(envelope_from, recipients, content)
            .await
    }

    pub async fn next_due_global_outbox(
        &self,
        now: i64,
    ) -> Result<Option<crate::database::GlobalOutboxMessage>> {
        self.database.next_due_global_outbox(now).await
    }

    pub async fn recover_interrupted_global_outbox(&self) -> Result<u64> {
        self.database.recover_interrupted_global_outbox().await
    }

    pub async fn mark_global_outbox_submitting(&self, id: i64) -> Result<bool> {
        self.database.mark_global_outbox_submitting(id).await
    }

    pub async fn mark_global_outbox_submitted(&self, id: i64) -> Result<()> {
        self.database.mark_global_outbox_submitted(id).await
    }

    pub async fn mark_global_outbox_retry(
        &self,
        id: i64,
        attempts: i32,
        next_attempt_at: i64,
        error: &str,
    ) -> Result<()> {
        self.database
            .mark_global_outbox_retry(id, attempts, next_attempt_at, error)
            .await
    }

    pub async fn mark_global_outbox_failed(
        &self,
        id: i64,
        attempts: i32,
        error: &str,
    ) -> Result<()> {
        self.database
            .mark_global_outbox_failed(id, attempts, error)
            .await
    }

    pub async fn list_global_outbox(&self) -> Result<Vec<crate::database::GlobalOutboxMessage>> {
        self.database.list_global_outbox().await
    }

    pub async fn reconcile_pending_append(
        &self,
        mailbox: &Mailbox,
        remote: &RemoteMessageMetadata,
    ) -> Result<Option<Message>> {
        self.database
            .reconcile_pending_append(mailbox, remote)
            .await
    }

    pub async fn reassign_message_uid(&self, id: MessageId, uid: u32) -> Result<()> {
        self.database.reassign_message_uid(id, uid).await
    }

    pub async fn next_due_outbox(
        &self,
        account: AccountId,
        now: i64,
    ) -> Result<Option<OutboxMessage>> {
        self.database.next_due_outbox(account, now).await
    }

    pub async fn recover_interrupted_outbox(&self) -> Result<u64> {
        self.database.recover_interrupted_outbox().await
    }

    pub async fn mark_outbox_submitting(&self, id: i64) -> Result<bool> {
        self.database.mark_outbox_submitting(id).await
    }

    pub async fn mark_outbox_submitted(&self, id: i64) -> Result<()> {
        self.database.mark_outbox_submitted(id).await
    }

    pub async fn mark_outbox_retry(
        &self,
        id: i64,
        attempts: i32,
        next_attempt_at: i64,
        error: &str,
    ) -> Result<()> {
        self.database
            .mark_outbox_retry(id, attempts, next_attempt_at, error)
            .await
    }

    pub async fn mark_outbox_failed(&self, id: i64, attempts: i32, error: &str) -> Result<()> {
        self.database.mark_outbox_failed(id, attempts, error).await
    }

    pub async fn list_outbox(&self, account: AccountId) -> Result<Vec<OutboxMessage>> {
        self.database.list_outbox(account).await
    }

    /// Create a mailbox visible only to local clients.
    ///
    /// Names prefixed with an accessible account are routed to that account.
    /// Unprefixed names are accepted when the session can access exactly one
    /// account. The mailbox is skipped by upstream synchronization.
    pub async fn create_mailbox(
        &self,
        account_ids: &[AccountId],
        local_name: &str,
    ) -> Result<ScopedMailbox> {
        if let Ok((account_name, remote_name)) = split_local_mailbox_name(local_name) {
            for account_id in account_ids {
                let account = self.database.find_account(*account_id).await?;
                if account.name != account_name {
                    continue;
                }
                self.ensure_writable(*account_id).await?;
                let local_name = local_mailbox_name(&account.name, remote_name, Some("/"))?;
                self.ensure_local_name_available(*account_id, &local_name, None, true)
                    .await?;
                let mailbox = self
                    .database
                    .create_local_mailbox(*account_id, remote_name)
                    .await?;
                return Ok(ScopedMailbox {
                    local_name: local_mailbox_name(
                        &account.name,
                        &mailbox.remote_name,
                        mailbox.delimiter.as_deref(),
                    )?,
                    mailbox,
                });
            }
        }
        if account_ids.len() == 1 {
            let account_id = account_ids[0];
            let account = self.database.find_account(account_id).await?;
            self.ensure_writable(account_id).await?;
            let canonical_name = local_mailbox_name(&account.name, local_name, Some("/"))?;
            self.ensure_local_name_available(account_id, &canonical_name, None, true)
                .await?;
            let mailbox = self
                .database
                .create_local_mailbox(account_id, local_name)
                .await?;
            return Ok(ScopedMailbox {
                local_name: local_mailbox_name(
                    &account.name,
                    &mailbox.remote_name,
                    mailbox.delimiter.as_deref(),
                )?,
                mailbox,
            });
        }
        if split_local_mailbox_name(local_name).is_err() {
            return Err(Error::Unavailable(
                "mailbox name must be account-scoped when multiple accounts are accessible"
                    .to_string(),
            ));
        }
        Err(Error::NotFound(format!("account for mailbox {local_name}")))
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
            .unwrap_or(0)
            .max(max_uid.saturating_add(1))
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
        self.ensure_writable(scoped.mailbox.account).await?;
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
        self.ensure_writable(scoped.mailbox.account).await?;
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

    /// Copy or move messages to another local mailbox.
    ///
    /// A local-only destination keeps the operation entirely local. A
    /// local-only source cannot be transferred to an upstream mailbox because
    /// no upstream UID exists.
    pub async fn transfer(
        &self,
        source: &ScopedMailbox,
        source_uidvalidity: u32,
        destination: &ScopedMailbox,
        uids: &[u32],
        move_messages: bool,
    ) -> Result<bool> {
        self.ensure_writable(source.mailbox.account).await?;
        self.ensure_writable(destination.mailbox.account).await?;
        if source.mailbox.local_only && !destination.mailbox.local_only {
            return Err(Error::Unsupported(
                "copy or move from a local-only mailbox to an upstream mailbox is not supported"
                    .to_string(),
            ));
        }
        let mut delete_local_source = move_messages;
        let mut queue_upstream_delete = false;
        if destination.mailbox.local_only && !source.mailbox.local_only && move_messages {
            let policy = self
                .policy_for(source.mailbox.account, &source.mailbox.remote_name)
                .local_move_policy;
            match policy {
                crate::config::LocalDestinationMovePolicy::Reject => {
                    return Err(Error::Unsupported(format!(
                        "moving to a local-only mailbox is disabled by local_move_policy = {}",
                        policy.as_str()
                    )));
                }
                crate::config::LocalDestinationMovePolicy::CopyOnly => {
                    delete_local_source = false;
                }
                crate::config::LocalDestinationMovePolicy::MoveAfterCopy => {
                    queue_upstream_delete = true;
                }
            }
        }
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
            if delete_local_source {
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
        if !copied_uids.is_empty() && !destination.mailbox.local_only {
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
        if queue_upstream_delete && !copied_uids.is_empty() {
            self.database
                .enqueue_mailbox_operation(
                    source.mailbox.account,
                    source.mailbox.id,
                    None,
                    "delete",
                    &json!({ "uids": copied_uids }),
                )
                .await?;
        }
        Ok(delete_local_source)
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

    /// Fetch and persist complete content for a message when it is not cached.
    ///
    /// Concurrent requests for the same message are serialized, and the cache
    /// is re-checked after acquiring the lock.
    pub async fn ensure_message_content(&self, message: &Message) -> Result<Message> {
        if message.content.is_complete() {
            return Ok(message.clone());
        }
        let Some(source) = self.content_source.as_ref() else {
            return Ok(message.clone());
        };
        let mailbox = self
            .database
            .find_mailbox(message.identity.mailbox())
            .await?;
        if self.is_cached_only(mailbox.account).await? {
            return Ok(message.clone());
        }
        if mailbox.local_only {
            return Ok(message.clone());
        }
        let policy = self.policy_for(mailbox.account, &mailbox.remote_name);
        if !policy.download_on_demand {
            return Ok(message.clone());
        }
        if let Some(limit) = policy.interactive_max_bytes {
            if message.size > limit {
                return Err(Error::Unavailable(format!(
                    "message is {} bytes, above the interactive fetch limit of {limit} bytes",
                    message.size
                )));
            }
        }
        let _guard = self
            .content_coordinator
            .lock_owned(
                mailbox.id,
                message.identity.uidvalidity(),
                message.identity.uid(),
            )
            .await;
        let latest = self.database.find_message_by_id(message.id).await?;
        if latest.content.is_complete() {
            return Ok(latest);
        }
        let account = self.database.find_account(mailbox.account).await?;
        let started = std::time::Instant::now();
        let deadline = started + policy.interactive_max_wait.max(Duration::from_secs(1));
        let mut attempt = 0;
        let content = loop {
            attempt += 1;
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                log::warn!(
                    "on-demand content fetch timed out for account {} mailbox {} uid {} after {:?} (limit {}s)",
                    account.name,
                    mailbox.remote_name,
                    latest.identity.uid(),
                    started.elapsed(),
                    policy.interactive_max_wait_seconds()
                );
                return Err(Error::Unavailable(format!(
                    "message content is not cached and upstream fetch exceeded {}s",
                    policy.interactive_max_wait_seconds()
                )));
            }
            let fetched = tokio::time::timeout(
                remaining,
                source.fetch_content(&account, &mailbox, latest.identity.uid()),
            )
            .await;
            match fetched {
                Ok(Ok(content)) => break content,
                Ok(Err(error))
                    if attempt == 1
                        && is_transient_network_error(&error)
                        && !deadline
                            .saturating_duration_since(std::time::Instant::now())
                            .is_zero() =>
                {
                    log::warn!(
                        "on-demand content fetch for account {} mailbox {} uid {} failed transiently after {:?}: {error}; retrying once",
                        account.name,
                        mailbox.remote_name,
                        latest.identity.uid(),
                        started.elapsed()
                    );
                    let pause = deadline
                        .saturating_duration_since(std::time::Instant::now())
                        .min(Duration::from_millis(500));
                    tokio::time::sleep(pause).await;
                }
                Ok(Err(error)) => {
                    log::warn!(
                        "on-demand content fetch failed for account {} mailbox {} uid {} after {:?}: {error}",
                        account.name,
                        mailbox.remote_name,
                        latest.identity.uid(),
                        started.elapsed()
                    );
                    return Err(Error::Unavailable(format!(
                        "message content is not cached and upstream fetch failed: {error}"
                    )));
                }
                Err(_) => {
                    log::warn!(
                        "on-demand content fetch timed out for account {} mailbox {} uid {} after {:?} (limit {}s)",
                        account.name,
                        mailbox.remote_name,
                        latest.identity.uid(),
                        started.elapsed(),
                        policy.interactive_max_wait_seconds()
                    );
                    return Err(Error::Unavailable(format!(
                        "message content is not cached and upstream fetch exceeded {}s",
                        policy.interactive_max_wait_seconds()
                    )));
                }
            }
        };
        self.publish_content(latest.id, &content).await?;
        self.database.find_message_by_id(latest.id).await
    }

    pub fn open_section(
        &self,
        message: &Message,
        section: &MessageSection,
    ) -> Result<Option<SectionStream>> {
        if let Some(reference) = message.storage_reference.as_deref() {
            if let Some(stream) = self
                .store
                .open_section(&StorageReference::new(reference)?, section)?
            {
                return Ok(Some(stream));
            }
        }
        if matches!(section, MessageSection::Headers) {
            if let Some(headers) = message_headers(message) {
                let length = headers.len() as u64;
                return Ok(Some(SectionStream {
                    reader: Box::new(Cursor::new(headers)),
                    length,
                }));
            }
        }
        Ok(None)
    }

    pub fn read_section(
        &self,
        message: &Message,
        section: &MessageSection,
    ) -> Result<StoredContent> {
        if let Some(reference) = message.storage_reference.as_deref() {
            let content = self
                .store
                .read_section(&StorageReference::new(reference)?, section)?;
            if matches!(content, StoredContent::Available(_)) {
                return Ok(content);
            }
            if matches!(section, MessageSection::Headers) {
                if let Some(headers) = message_headers(message) {
                    return Ok(StoredContent::Available(headers));
                }
            }
            return Ok(content);
        }
        if matches!(section, MessageSection::Headers) {
            if let Some(headers) = message_headers(message) {
                return Ok(StoredContent::Available(headers));
            }
        }
        Ok(StoredContent::NotCached)
    }
}

fn message_headers(message: &Message) -> Option<Vec<u8>> {
    if let Some(headers) = message.headers.as_deref() {
        return Some(headers.as_bytes().to_vec());
    }
    let envelope = message.envelope.as_ref()?;
    let mut headers = String::new();
    append_header(&mut headers, "Date", envelope.date.as_deref());
    append_header(&mut headers, "Subject", envelope.subject.as_deref());
    let from = joined(&envelope.from);
    let to = joined(&envelope.to);
    let cc = joined(&envelope.cc);
    append_header(&mut headers, "From", from.as_deref());
    append_header(&mut headers, "To", to.as_deref());
    append_header(&mut headers, "Cc", cc.as_deref());
    append_header(&mut headers, "Message-ID", envelope.message_id.as_deref());
    append_header(&mut headers, "In-Reply-To", envelope.in_reply_to.as_deref());
    headers.push_str("\r\n");
    Some(headers.into_bytes())
}

fn joined(addresses: &[String]) -> Option<String> {
    (!addresses.is_empty()).then(|| addresses.join(", "))
}

fn append_header(output: &mut String, name: &str, value: Option<&str>) {
    let Some(value) = value else {
        return;
    };
    let value = value.replace(['\r', '\n'], " ");
    output.push_str(name);
    output.push_str(": ");
    output.push_str(&value);
    output.push_str("\r\n");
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

fn outbox_sender(envelope: &Envelope) -> String {
    envelope
        .from
        .iter()
        .flat_map(|value| parse_addresses(value))
        .next()
        .unwrap_or_default()
}

fn outbox_recipients(envelope: &Envelope) -> Vec<String> {
    let mut recipients = Vec::new();
    for value in envelope
        .to
        .iter()
        .chain(envelope.cc.iter())
        .chain(envelope.bcc.iter())
    {
        for address in parse_addresses(value) {
            if !recipients.iter().any(|existing| existing == &address) {
                recipients.push(address);
            }
        }
    }
    recipients
}

fn parse_addresses(value: &str) -> Vec<String> {
    let Ok(addresses) = mailparse::addrparse(value) else {
        return Vec::new();
    };
    addresses
        .iter()
        .flat_map(|address| match address {
            mailparse::MailAddr::Single(single) => vec![single.addr.clone()],
            mailparse::MailAddr::Group(group) => group
                .addrs
                .iter()
                .map(|single| single.addr.clone())
                .collect(),
        })
        .filter(|address| address.contains('@'))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::config::{AccountConfig, SecurityMode, UpstreamConfig};
    use crate::database::{Database, DatabaseConfig};
    use crate::storage::{FilesystemMessageStore, MessageStore, StorageReference};
    use crate::upstream::RemoteMessageMetadata;

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-service-{}-{}",
                std::process::id(),
                nonce
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct Fixture {
        service: MailboxService,
        database: Arc<Database>,
        store: Arc<FilesystemMessageStore>,
        _dir: TestDir,
        account: AccountId,
        mailbox: Mailbox,
        message: Message,
    }

    async fn fixture() -> Fixture {
        let dir = TestDir::new();
        let config = DatabaseConfig::sqlite(dir.0.join("metadata.db")).unwrap();
        let database = Arc::new(Database::connect(&config).await.unwrap());
        database.run_migrations().await.unwrap();
        let account = AccountId::new(
            database
                .sync_accounts(&[AccountConfig {
                    name: "work".to_string(),
                    upstream: UpstreamConfig {
                        host: "imap.example.test".to_string(),
                        port: 993,
                        security: SecurityMode::Tls,
                        username: "alice".to_string(),
                    },
                    auth_reference: "WORK_PASSWORD".to_string(),
                    ..AccountConfig::default()
                }])
                .await
                .unwrap()[0]
                .id as u64,
        );
        let mailbox = database
            .upsert_mailbox(
                account,
                &crate::upstream::RemoteMailbox {
                    remote_name: "INBOX".to_string(),
                    delimiter: Some("/".to_string()),
                    attributes: Default::default(),
                    uidvalidity: Some(1),
                    uidnext: Some(10),
                    highest_modseq: None,
                },
            )
            .await
            .unwrap();
        let message = database
            .upsert_message_metadata(
                &mailbox,
                &RemoteMessageMetadata {
                    uid: 1,
                    flags: Flags::default(),
                    internal_date: Some(1),
                    size: 4,
                    envelope: None,
                    headers: Some("Subject: test\r\n\r\n".to_string()),
                    mime: None,
                },
            )
            .await
            .unwrap();
        let store = Arc::new(FilesystemMessageStore::open(dir.0.join("content")).unwrap());
        let service = MailboxService::new(Arc::clone(&database), store.clone());
        Fixture {
            service,
            database,
            store,
            _dir: dir,
            account,
            mailbox,
            message,
        }
    }

    fn scoped(fixture: &Fixture) -> ScopedMailbox {
        ScopedMailbox {
            mailbox: fixture.mailbox.clone(),
            local_name: "work/INBOX".to_string(),
        }
    }

    #[tokio::test]
    async fn appending_to_outbox_queues_a_submission() {
        let fixture = fixture().await;
        fixture
            .service
            .create_mailbox(&[fixture.account], "work/Outbox")
            .await
            .unwrap();
        fixture
            .service
            .append_local_message(
                &[fixture.account],
                "work/Outbox",
                Flags::default(),
                None,
                b"From: Alice <alice@example.com>\r\nTo: Bob <bob@example.com>\r\nCc: carol@example.com\r\nSubject: hi\r\n\r\nbody\r\n",
            )
            .await
            .unwrap();
        let entries = fixture.service.list_outbox(fixture.account).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].status, "queued");
        assert_eq!(entries[0].envelope_from, "alice@example.com");
        assert_eq!(
            entries[0].recipients,
            vec!["bob@example.com", "carol@example.com"]
        );
    }

    #[tokio::test]
    async fn outbox_rejects_messages_without_recipients() {
        let fixture = fixture().await;
        fixture
            .service
            .create_mailbox(&[fixture.account], "work/Outbox")
            .await
            .unwrap();
        let result = fixture
            .service
            .append_local_message(
                &[fixture.account],
                "work/Outbox",
                Flags::default(),
                None,
                b"From: alice@example.com\r\nSubject: no recipient\r\n\r\nbody\r\n",
            )
            .await;
        assert!(result.is_err());
        assert!(fixture
            .service
            .list_outbox(fixture.account)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn remote_flag_application_does_not_queue_an_outbound_operation() {
        let fixture = fixture().await;
        let uidvalidity = fixture.mailbox.uidvalidity.unwrap();
        let flags = Flags {
            seen: true,
            ..Flags::default()
        };
        assert!(fixture
            .service
            .apply_remote_flags(&fixture.mailbox, uidvalidity, 1, &flags)
            .await
            .unwrap());
        assert!(fixture
            .service
            .pending_mailbox_operations(fixture.account)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn client_flag_update_queues_an_outbound_operation() {
        let fixture = fixture().await;
        let uidvalidity = fixture.mailbox.uidvalidity.unwrap();
        let update = FlagUpdate {
            uids: vec![1],
            mode: FlagUpdateMode::Add,
            flags: Flags {
                seen: true,
                ..Flags::default()
            },
        };
        fixture
            .service
            .update_flags(&scoped(&fixture), uidvalidity, &update)
            .await
            .unwrap();
        let operations = fixture
            .service
            .pending_mailbox_operations(fixture.account)
            .await
            .unwrap();
        assert_eq!(operations.len(), 1);
        assert_eq!(operations[0].operation_type, "set_flags");
    }

    #[tokio::test]
    async fn content_is_published_and_removed_through_the_service() {
        let fixture = fixture().await;
        let reference = fixture
            .service
            .publish_content(fixture.message.id, b"body")
            .await
            .unwrap();
        assert_eq!(
            fixture.store.load(&reference).unwrap().unwrap(),
            b"body".to_vec()
        );
        let stored = fixture
            .service
            .find_message_by_id(fixture.message.id)
            .await
            .unwrap();
        assert!(stored.content.is_complete());

        fixture
            .service
            .delete_message_by_uid(&fixture.mailbox, 1, 1)
            .await
            .unwrap();
        assert!(fixture
            .service
            .find_message_in_mailbox(&fixture.mailbox, 1, 1)
            .await
            .unwrap()
            .is_none());
        assert!(fixture.store.load(&reference).unwrap().is_none());
        fixture.database.close().await.unwrap();
    }

    struct CountingContentSource {
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl UpstreamContentSource for CountingContentSource {
        async fn fetch_content(
            &self,
            _account: &Account,
            _mailbox: &Mailbox,
            _uid: u32,
        ) -> Result<Vec<u8>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(b"Subject: fetched\r\n\r\nbody\r\n".to_vec())
        }
    }

    struct TransientFailureSource {
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl UpstreamContentSource for TransientFailureSource {
        async fn fetch_content(
            &self,
            _account: &Account,
            _mailbox: &Mailbox,
            _uid: u32,
        ) -> Result<Vec<u8>> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(Error::Network(
                    "peer closed connection without sending TLS close_notify".to_string(),
                ));
            }
            Ok(b"Subject: retried\r\n\r\nbody\r\n".to_vec())
        }
    }

    #[tokio::test]
    async fn on_demand_disabled_does_not_fetch_uncached_content() {
        let fixture = fixture().await;
        let mut account = AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.test".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "alice".to_string(),
            },
            auth_reference: "WORK_PASSWORD".to_string(),
            ..AccountConfig::default()
        };
        account.mailbox_policies = vec![crate::config::MailboxPolicyConfig {
            name: "INBOX".to_string(),
            download_on_demand: Some(false),
            ..Default::default()
        }];
        let policies = Arc::new(
            crate::config::PolicyRegistry::from_account_configs(
                &[account],
                &[("work".to_string(), fixture.account)],
                None,
            )
            .unwrap(),
        );
        let source = Arc::new(CountingContentSource {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let service = fixture
            .service
            .with_content_source(source.clone())
            .with_policies(policies);

        let message = service
            .ensure_message_content(&fixture.message)
            .await
            .unwrap();

        assert!(!message.content.is_complete());
        assert_eq!(source.calls.load(Ordering::SeqCst), 0);
        fixture.database.close().await.unwrap();
    }

    struct SlowContentSource;

    #[async_trait::async_trait]
    impl UpstreamContentSource for SlowContentSource {
        async fn fetch_content(
            &self,
            _account: &Account,
            _mailbox: &Mailbox,
            _uid: u32,
        ) -> Result<Vec<u8>> {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok(b"Subject: slow\r\n\r\nbody\r\n".to_vec())
        }
    }

    fn interactive_policy(
        account: AccountId,
        mailbox: crate::config::MailboxPolicyConfig,
    ) -> Arc<crate::config::PolicyRegistry> {
        let config = AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.test".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "alice".to_string(),
            },
            auth_reference: "WORK_PASSWORD".to_string(),
            mailbox_policies: vec![mailbox],
            ..AccountConfig::default()
        };
        Arc::new(
            crate::config::PolicyRegistry::from_account_configs(
                &[config],
                &[("work".to_string(), account)],
                None,
            )
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn on_demand_fetch_is_bounded_by_the_interactive_wait() {
        let fixture = fixture().await;
        let policies = interactive_policy(
            fixture.account,
            crate::config::MailboxPolicyConfig {
                name: "INBOX".to_string(),
                interactive_max_wait_seconds: Some(1),
                ..Default::default()
            },
        );
        let service = fixture
            .service
            .with_content_source(Arc::new(SlowContentSource))
            .with_policies(policies);
        let started = std::time::Instant::now();
        let error = service
            .ensure_message_content(&fixture.message)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unavailable(_)));
        assert!(started.elapsed() < Duration::from_secs(5));
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn on_demand_fetch_retries_a_transient_network_failure_once() {
        let fixture = fixture().await;
        let policies = interactive_policy(
            fixture.account,
            crate::config::MailboxPolicyConfig {
                name: "INBOX".to_string(),
                interactive_max_wait_seconds: Some(5),
                ..Default::default()
            },
        );
        let source = Arc::new(TransientFailureSource {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let service = fixture
            .service
            .with_content_source(source.clone())
            .with_policies(policies);
        let message = service
            .ensure_message_content(&fixture.message)
            .await
            .unwrap();
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);
        assert!(message.content.is_complete());
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn on_demand_fetch_rejects_content_above_the_interactive_limit() {
        let fixture = fixture().await;
        let policies = interactive_policy(
            fixture.account,
            crate::config::MailboxPolicyConfig {
                name: "INBOX".to_string(),
                interactive_max_bytes: Some(1),
                ..Default::default()
            },
        );
        let source = Arc::new(CountingContentSource {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let service = fixture
            .service
            .with_content_source(source.clone())
            .with_policies(policies);
        let error = service
            .ensure_message_content(&fixture.message)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unavailable(_)));
        assert_eq!(source.calls.load(Ordering::SeqCst), 0);
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn service_is_usable_without_an_imap_server() {
        let fixture = fixture().await;
        let mailboxes = fixture
            .service
            .list_mailboxes(&[fixture.account])
            .await
            .unwrap();
        assert_eq!(mailboxes.len(), 1);
        assert_eq!(mailboxes[0].local_name, "work/INBOX");

        let scoped = fixture
            .service
            .resolve_mailbox(&[fixture.account], "work/INBOX")
            .await
            .unwrap();
        let snapshot = fixture.service.snapshot(scoped).await.unwrap();
        assert_eq!(snapshot.uidvalidity, 1);
        assert_eq!(snapshot.messages.len(), 1);
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn service_owns_the_store_handle() {
        let fixture = fixture().await;
        let reference = fixture
            .service
            .publish_content(fixture.message.id, b"body")
            .await
            .unwrap();
        assert!(StorageReference::new(reference.as_str()).is_ok());
        let stored = fixture
            .service
            .find_message_by_id(fixture.message.id)
            .await
            .unwrap();
        assert_eq!(
            fixture.service.load_content(&stored).unwrap().unwrap(),
            b"body".to_vec()
        );
        fixture.database.close().await.unwrap();
    }
    fn policy_registry(account: AccountId, days: u64) -> crate::config::PolicyRegistry {
        crate::config::PolicyRegistry::from_account_configs(
            &[AccountConfig {
                name: "work".to_string(),
                upstream: UpstreamConfig {
                    host: "imap.example.test".to_string(),
                    port: 993,
                    security: SecurityMode::Tls,
                    username: "alice".to_string(),
                },
                auth_reference: "WORK_PASSWORD".to_string(),
                sync_policy: crate::config::SyncPolicyConfig {
                    download_recent_days: Some(days),
                    download_on_demand: Some(true),
                    ..crate::config::SyncPolicyConfig::default()
                },
                ..AccountConfig::default()
            }],
            &[("work".to_string(), account)],
            None,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn policy_reload_replaces_the_effective_policy() {
        let fixture = fixture().await;
        let service = fixture
            .service
            .with_policies(Arc::new(policy_registry(fixture.account, 30)));
        assert_eq!(
            service
                .policy_for(fixture.account, "INBOX")
                .download_window_days(),
            Some(30)
        );
        service.replace_policies(policy_registry(fixture.account, 7));
        assert_eq!(
            service
                .policy_for(fixture.account, "INBOX")
                .download_window_days(),
            Some(7)
        );
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn invalid_policy_reload_keeps_the_previous_policy() {
        let fixture = fixture().await;
        let service = fixture
            .service
            .with_policies(Arc::new(policy_registry(fixture.account, 30)));
        let duplicate = AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.test".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "alice".to_string(),
            },
            auth_reference: "WORK_PASSWORD".to_string(),
            mailbox_policies: vec![
                crate::config::MailboxPolicyConfig {
                    name: "INBOX".to_string(),
                    ..Default::default()
                },
                crate::config::MailboxPolicyConfig {
                    name: "inbox".to_string(),
                    ..Default::default()
                },
            ],
            ..AccountConfig::default()
        };
        assert!(crate::config::PolicyRegistry::from_account_configs(
            &[duplicate],
            &[("work".to_string(), fixture.account)],
            None,
        )
        .is_err());
        assert_eq!(
            service
                .policy_for(fixture.account, "INBOX")
                .download_window_days(),
            Some(30)
        );
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn concurrent_policy_reads_see_a_consistent_snapshot() {
        let fixture = fixture().await;
        let service = Arc::new(
            fixture
                .service
                .with_policies(Arc::new(policy_registry(fixture.account, 30))),
        );
        let readers = (0..4)
            .map(|_| {
                let service = Arc::clone(&service);
                let account = fixture.account;
                std::thread::spawn(move || {
                    for _ in 0..1_000 {
                        let days = service.policy_for(account, "INBOX").download_window_days();
                        assert!(days == Some(30) || days == Some(7));
                    }
                })
            })
            .collect::<Vec<_>>();
        for index in 0..1_000 {
            service.replace_policies(policy_registry(
                fixture.account,
                if index % 2 == 0 { 7 } else { 30 },
            ));
        }
        for reader in readers {
            reader.join().unwrap();
        }
        fixture.database.close().await.unwrap();
    }
    fn local_move_service(
        fixture: &Fixture,
        policy: crate::config::LocalDestinationMovePolicy,
    ) -> MailboxService {
        let account = AccountConfig {
            name: "work".to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.test".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "alice".to_string(),
            },
            auth_reference: "WORK_PASSWORD".to_string(),
            local_move_policy: policy,
            ..AccountConfig::default()
        };
        let registry = crate::config::PolicyRegistry::from_account_configs(
            &[account],
            &[("work".to_string(), fixture.account)],
            None,
        )
        .unwrap();
        let store: Arc<dyn MessageStore> = fixture.store.clone();
        MailboxService::new(Arc::clone(&fixture.database), store).with_policies(Arc::new(registry))
    }

    async fn local_destination(fixture: &Fixture) -> ScopedMailbox {
        let mailbox = fixture
            .database
            .create_local_mailbox(fixture.account, "Archive")
            .await
            .unwrap();
        ScopedMailbox {
            local_name: "work/Archive".to_string(),
            mailbox,
        }
    }

    #[tokio::test]
    async fn local_destination_move_rejects_by_default() {
        let fixture = fixture().await;
        let destination = local_destination(&fixture).await;
        let error = fixture
            .service
            .transfer(&scoped(&fixture), 1, &destination, &[1], true)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unsupported(_)));
        assert!(fixture
            .service
            .find_message_in_mailbox(&fixture.mailbox, 1, 1)
            .await
            .unwrap()
            .is_some());
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn copy_only_keeps_the_local_source_and_upstream_untouched() {
        let fixture = fixture().await;
        let service = local_move_service(
            &fixture,
            crate::config::LocalDestinationMovePolicy::CopyOnly,
        );
        let destination = local_destination(&fixture).await;
        let source_removed = service
            .transfer(&scoped(&fixture), 1, &destination, &[1], true)
            .await
            .unwrap();
        assert!(!source_removed);
        assert!(service
            .find_message_in_mailbox(&fixture.mailbox, 1, 1)
            .await
            .unwrap()
            .is_some());
        assert!(service
            .find_message_in_mailbox(
                &destination.mailbox,
                destination.mailbox.uidvalidity.unwrap(),
                1,
            )
            .await
            .unwrap()
            .is_some());
        assert!(service
            .pending_mailbox_operations(fixture.account)
            .await
            .unwrap()
            .is_empty());
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn move_after_copy_queues_an_upstream_delete() {
        let fixture = fixture().await;
        let service = local_move_service(
            &fixture,
            crate::config::LocalDestinationMovePolicy::MoveAfterCopy,
        );
        let destination = local_destination(&fixture).await;
        let source_removed = service
            .transfer(&scoped(&fixture), 1, &destination, &[1], true)
            .await
            .unwrap();
        assert!(source_removed);
        assert!(service
            .find_message_in_mailbox(&fixture.mailbox, 1, 1)
            .await
            .unwrap()
            .is_none());
        assert!(service
            .find_message_in_mailbox(
                &destination.mailbox,
                destination.mailbox.uidvalidity.unwrap(),
                1,
            )
            .await
            .unwrap()
            .is_some());
        let operations = service
            .pending_mailbox_operations(fixture.account)
            .await
            .unwrap();
        assert!(operations
            .iter()
            .any(|operation| operation.operation_type == "delete"));
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn cached_only_access_requires_global_and_per_account_permission() {
        let mut fixture = fixture().await;
        fixture
            .database
            .set_account_lifecycle("work", AccountLifecycle::CachedOnly)
            .await
            .unwrap();

        assert!(fixture
            .service
            .accessible_accounts(&[fixture.account])
            .await
            .unwrap()
            .is_empty());

        fixture
            .database
            .set_cached_only_serving("work", true)
            .await
            .unwrap();
        assert!(fixture
            .service
            .accessible_accounts(&[fixture.account])
            .await
            .unwrap()
            .is_empty());

        fixture.service = MailboxService::new(
            Arc::clone(&fixture.database),
            Arc::clone(&fixture.store) as Arc<dyn MessageStore>,
        )
        .with_cached_only_serving(true);
        assert_eq!(
            fixture
                .service
                .accessible_accounts(&[fixture.account])
                .await
                .unwrap(),
            vec![fixture.account]
        );
        fixture.database.close().await.unwrap();
    }

    #[tokio::test]
    async fn cached_only_accounts_reject_writes_and_do_not_contact_upstream() {
        let fixture = fixture().await;
        fixture
            .database
            .set_account_lifecycle("work", AccountLifecycle::CachedOnly)
            .await
            .unwrap();
        fixture
            .database
            .set_cached_only_serving("work", true)
            .await
            .unwrap();
        let source = Arc::new(CountingContentSource {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let service = MailboxService::new(
            Arc::clone(&fixture.database),
            Arc::clone(&fixture.store) as Arc<dyn MessageStore>,
        )
        .with_cached_only_serving(true)
        .with_content_source(source.clone());

        let update = FlagUpdate {
            uids: vec![1],
            mode: FlagUpdateMode::Add,
            flags: Flags {
                seen: true,
                ..Flags::default()
            },
        };
        assert!(matches!(
            service.update_flags(&scoped(&fixture), 1, &update).await,
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            service
                .append_local_message(
                    &[fixture.account],
                    "work/INBOX",
                    Flags::default(),
                    None,
                    b"Subject: new\r\n\r\nbody\r\n"
                )
                .await,
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            service
                .create_mailbox(&[fixture.account], "work/Local")
                .await,
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            service
                .delete_local_mailbox(&[fixture.account], "work/INBOX")
                .await,
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            service
                .rename_local_mailbox(&[fixture.account], "work/INBOX", "work/Archive")
                .await,
            Err(Error::Unsupported(_))
        ));

        let message = service
            .ensure_message_content(&fixture.message)
            .await
            .unwrap();
        assert!(!message.content.is_complete());
        assert_eq!(source.calls.load(Ordering::SeqCst), 0);
        fixture.database.close().await.unwrap();
    }
}
