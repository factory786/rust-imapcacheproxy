//! Local search index backed by SQLite FTS5.
//!
//! The index is derived state: `messages` remains authoritative. FTS5's
//! trigram tokenizer preserves IMAP's substring matching semantics and makes
//! `LIKE '%text%'` queries indexable.

use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, Statement, Value,
};

use crate::error::{Error, Result};
use crate::mailbox::{
    Envelope, Mailbox, Message, MessageId, SearchFilter, SearchQuery, SearchResult,
};
use crate::storage::{MessageStore, StorageReference, COMPLETE_CONTENT_STATE};

use super::entities::message;
use super::{db_error, messages::message_from_model, Database};

pub(crate) const CREATE_SEARCH_INDEX_SQL: &str =
    "CREATE VIRTUAL TABLE IF NOT EXISTS message_search USING fts5(
    subject,
    sender,
    recipients,
    cc,
    message_id_header,
    body,
    headers,
    body_indexed UNINDEXED,
    tokenize = 'trigram'
)";

impl Database {
    /// Add or refresh the searchable metadata for one message.
    pub(crate) async fn index_message_metadata(&self, model: &message::Model) -> Result<()> {
        let envelope = model
            .envelope
            .as_deref()
            .and_then(|value| serde_json::from_str::<Envelope>(value).ok())
            .unwrap_or_default();
        let subject = envelope.subject.unwrap_or_default();
        let sender = envelope.from.join(" ");
        let recipients = envelope.to.join(" ");
        let cc = envelope.cc.join(" ");
        let message_id = envelope
            .message_id
            .or_else(|| model.message_id.clone())
            .unwrap_or_default();
        let headers = model.headers.clone().unwrap_or_default();

        let update = Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Sqlite,
            "UPDATE message_search SET subject = ?, sender = ?, recipients = ?, cc = ?, \
             message_id_header = ?, headers = ? WHERE rowid = ?",
            vec![
                Value::from(subject.clone()),
                Value::from(sender.clone()),
                Value::from(recipients.clone()),
                Value::from(cc.clone()),
                Value::from(message_id.clone()),
                Value::from(headers.clone()),
                Value::from(model.id),
            ],
        );
        let result = self
            .connection()
            .execute_raw(update)
            .await
            .map_err(db_error)?;
        if result.rows_affected() > 0 {
            return Ok(());
        }

        let insert = Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Sqlite,
            "INSERT INTO message_search(rowid, subject, sender, recipients, cc, \
             message_id_header, body, headers, body_indexed) VALUES (?, ?, ?, ?, ?, ?, '', ?, 0)",
            vec![
                Value::from(model.id),
                Value::from(subject),
                Value::from(sender),
                Value::from(recipients),
                Value::from(cc),
                Value::from(message_id),
                Value::from(headers),
            ],
        );
        self.connection()
            .execute_raw(insert)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Index the body text of a message whose content is now available.
    pub(crate) async fn index_message_body(&self, id: MessageId, content: &[u8]) -> Result<()> {
        let database_id = i64::try_from(id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "message id {} does not fit in the database",
                id.get()
            ))
        })?;
        let body = String::from_utf8_lossy(message_body(content)).into_owned();
        let update = Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Sqlite,
            "UPDATE message_search SET body = ?, body_indexed = 1 WHERE rowid = ?",
            vec![Value::from(body.clone()), Value::from(database_id)],
        );
        let result = self
            .connection()
            .execute_raw(update)
            .await
            .map_err(db_error)?;
        if result.rows_affected() > 0 {
            return Ok(());
        }

        let insert = Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Sqlite,
            "INSERT INTO message_search(rowid, subject, sender, recipients, cc, \
             message_id_header, body, headers, body_indexed) VALUES (?, '', '', '', '', '', ?, '', 1)",
            vec![Value::from(database_id), Value::from(body)],
        );
        self.connection()
            .execute_raw(insert)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Remove indexed body text while keeping message metadata searchable.
    pub(crate) async fn clear_message_body(&self, id: MessageId) -> Result<()> {
        let database_id = i64::try_from(id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "message id {} does not fit in the database",
                id.get()
            ))
        })?;
        let update = Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Sqlite,
            "UPDATE message_search SET body = '', body_indexed = 0 WHERE rowid = ?",
            vec![Value::from(database_id)],
        );
        self.connection()
            .execute_raw(update)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Remove a message from the search index.
    pub(crate) async fn delete_message_index(&self, id: i64) -> Result<()> {
        let statement = Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Sqlite,
            "DELETE FROM message_search WHERE rowid = ?",
            vec![Value::from(id)],
        );
        self.connection()
            .execute_raw(statement)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Rebuild the search index from authoritative metadata and stored content.
    pub async fn rebuild_search_index(&self, store: &dyn MessageStore) -> Result<()> {
        self.connection()
            .execute_unprepared("DROP TABLE IF EXISTS message_search")
            .await
            .map_err(db_error)?;
        self.connection()
            .execute_unprepared(CREATE_SEARCH_INDEX_SQL)
            .await
            .map_err(db_error)?;

        let messages = message::Entity::find()
            .all(self.connection())
            .await
            .map_err(db_error)?;
        for model in &messages {
            self.index_message_metadata(model).await?;
            if model.content_state != COMPLETE_CONTENT_STATE {
                continue;
            }
            let Some(reference) = model
                .storage_reference
                .as_deref()
                .and_then(|value| StorageReference::new(value).ok())
            else {
                continue;
            };
            match store.load(&reference)? {
                Some(content) => {
                    self.index_message_body(MessageId::new(model.id as u64), &content)
                        .await?;
                }
                None => {
                    self.clear_message_body(MessageId::new(model.id as u64))
                        .await?
                }
            }
        }
        Ok(())
    }

    /// Rebuild the index when it is missing or out of sync with `messages`.
    pub async fn ensure_search_index(&self, store: &dyn MessageStore) -> Result<()> {
        let message_count = message::Entity::find()
            .count(self.connection())
            .await
            .map_err(db_error)?;
        let index_count = self
            .connection()
            .query_one_raw(Statement::from_string(
                sea_orm::DatabaseBackend::Sqlite,
                "SELECT COUNT(*) AS count FROM message_search".to_string(),
            ))
            .await
            .ok()
            .flatten()
            .and_then(|row| row.try_get::<i64>("", "count").ok())
            .unwrap_or(-1);
        if index_count != i64::try_from(message_count).unwrap_or(-1) {
            log::warn!(
                "search index has {index_count} rows for {message_count} messages; rebuilding"
            );
            self.rebuild_search_index(store).await?;
        }
        Ok(())
    }

    /// Search messages in one mailbox generation.
    pub async fn search_messages(
        &self,
        mailbox: &Mailbox,
        uidvalidity: u32,
        query: &SearchQuery,
    ) -> Result<SearchResult> {
        let mailbox_id = i64::try_from(mailbox.id.get()).map_err(|_| {
            Error::InvalidData(format!(
                "mailbox id {} does not fit in the database",
                mailbox.id.get()
            ))
        })?;

        let mut sql = String::from(
            "SELECT m.id FROM messages m JOIN message_search ms ON ms.rowid = m.id \
             WHERE m.mailbox_id = ? AND m.uidvalidity = ?",
        );
        let mut values = vec![Value::from(mailbox_id), Value::from(i64::from(uidvalidity))];
        if let Some(range) = query.uid_range {
            sql.push_str(" AND m.uid >= ? AND m.uid <= ?");
            values.push(Value::from(i64::from(range.start)));
            values.push(Value::from(i64::from(range.end)));
        }
        for filter in &query.filters {
            let (column, value) = match filter {
                SearchFilter::From(value) => ("sender", value),
                SearchFilter::To(value) => ("recipients", value),
                SearchFilter::Cc(value) => ("cc", value),
                SearchFilter::Subject(value) => ("subject", value),
                SearchFilter::Body(value) => ("body", value),
                _ => continue,
            };
            sql.push_str(&format!(" AND ms.{column} LIKE ? ESCAPE '\\'"));
            values.push(Value::from(like_pattern(value)));
        }

        let rows = self
            .connection()
            .query_all_raw(Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Sqlite,
                sql,
                values,
            ))
            .await
            .map_err(db_error)?;
        let ids = rows
            .iter()
            .map(|row| row.try_get::<i64>("", "id"))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(db_error)?;

        let mut uids = Vec::new();
        if !ids.is_empty() {
            let models = message::Entity::find()
                .filter(message::Column::Id.is_in(ids))
                .all(self.connection())
                .await
                .map_err(db_error)?;
            for model in models {
                let message = message_from_model(model, mailbox)?;
                if query
                    .filters
                    .iter()
                    .all(|filter| matches_filter(&message, filter))
                {
                    uids.push(message.identity.uid());
                }
            }
        }
        uids.sort_unstable();

        let complete = self
            .search_completeness(mailbox_id, uidvalidity, query)
            .await?;
        Ok(SearchResult {
            mailbox: mailbox.id,
            uidvalidity,
            uids,
            complete,
        })
    }

    async fn search_completeness(
        &self,
        mailbox_id: i64,
        uidvalidity: u32,
        query: &SearchQuery,
    ) -> Result<bool> {
        let mut sql = String::from(
            "SELECT COUNT(*) AS total, \
             COALESCE(SUM(CASE WHEN ms.rowid IS NULL THEN 1 ELSE 0 END), 0) AS missing, \
             COALESCE(SUM(CASE WHEN ms.body_indexed = 0 THEN 1 ELSE 0 END), 0) AS body_missing, \
             COALESCE(SUM(CASE WHEN m.headers IS NULL OR m.headers = '' THEN 1 ELSE 0 END), 0) AS header_missing, \
             COALESCE(SUM(CASE WHEN m.envelope IS NULL THEN 1 ELSE 0 END), 0) AS envelope_missing \
             FROM messages m LEFT JOIN message_search ms ON ms.rowid = m.id \
             WHERE m.mailbox_id = ? AND m.uidvalidity = ?",
        );
        let mut values = vec![Value::from(mailbox_id), Value::from(i64::from(uidvalidity))];
        if let Some(range) = query.uid_range {
            sql.push_str(" AND m.uid >= ? AND m.uid <= ?");
            values.push(Value::from(i64::from(range.start)));
            values.push(Value::from(i64::from(range.end)));
        }
        let row = self
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Sqlite,
                sql,
                values,
            ))
            .await
            .map_err(db_error)?
            .ok_or_else(|| {
                Error::Database("search completeness query returned no row".to_string())
            })?;
        let total = row.try_get::<i64>("", "total").map_err(db_error)?;
        let missing = row.try_get::<i64>("", "missing").map_err(db_error)?;
        let body_missing = row.try_get::<i64>("", "body_missing").map_err(db_error)?;
        let header_missing = row.try_get::<i64>("", "header_missing").map_err(db_error)?;
        let envelope_missing = row
            .try_get::<i64>("", "envelope_missing")
            .map_err(db_error)?;

        if total == 0 || missing > 0 {
            return Ok(missing == 0);
        }
        let needs_body = query
            .filters
            .iter()
            .any(|filter| matches!(filter, SearchFilter::Body(_)));
        let needs_header = query
            .filters
            .iter()
            .any(|filter| matches!(filter, SearchFilter::Header { .. }));
        let needs_envelope = query.filters.iter().any(|filter| {
            matches!(
                filter,
                SearchFilter::From(_)
                    | SearchFilter::To(_)
                    | SearchFilter::Cc(_)
                    | SearchFilter::Subject(_)
            )
        });
        Ok((!needs_body || body_missing == 0)
            && (!needs_header || header_missing == 0)
            && (!needs_envelope || envelope_missing == 0))
    }
}

fn matches_filter(message: &Message, filter: &SearchFilter) -> bool {
    match filter {
        SearchFilter::All => true,
        SearchFilter::Unseen => !message.flags.seen,
        SearchFilter::Seen => message.flags.seen,
        SearchFilter::Flagged => message.flags.flagged,
        SearchFilter::Deleted => message.flags.deleted,
        SearchFilter::Draft => message.flags.draft,
        SearchFilter::Answered => message.flags.answered,
        SearchFilter::Recent => message.flags.recent,
        SearchFilter::From(value) => envelope_contains(message, value, |envelope| &envelope.from),
        SearchFilter::To(value) => envelope_contains(message, value, |envelope| &envelope.to),
        SearchFilter::Cc(value) => envelope_contains(message, value, |envelope| &envelope.cc),
        SearchFilter::Subject(value) => message
            .envelope
            .as_ref()
            .and_then(|envelope| envelope.subject.as_deref())
            .is_some_and(|subject| contains_ignore_case(subject, value)),
        SearchFilter::Header { name, value } => message
            .headers
            .as_deref()
            .is_some_and(|headers| header_contains(headers, name, value)),
        // Body filters are applied against the FTS index in SQL.
        SearchFilter::Body(_) => true,
        SearchFilter::Since(date) => message.internal_date.is_some_and(|value| value >= *date),
        SearchFilter::Before(date) => message.internal_date.is_some_and(|value| value < *date),
        SearchFilter::On(date) => message
            .internal_date
            .is_some_and(|value| value.div_euclid(86_400) == date.div_euclid(86_400)),
        SearchFilter::Larger(size) => message.size > *size,
        SearchFilter::Smaller(size) => message.size < *size,
        SearchFilter::Keyword(keyword) => message.flags.keywords.contains(keyword),
        SearchFilter::Unkeyword(keyword) => !message.flags.keywords.contains(keyword),
    }
}

fn envelope_contains(
    message: &Message,
    value: &str,
    field: impl Fn(&Envelope) -> &Vec<String>,
) -> bool {
    message.envelope.as_ref().is_some_and(|envelope| {
        field(envelope)
            .iter()
            .any(|entry| contains_ignore_case(entry, value))
    })
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

fn header_contains(headers: &str, name: &str, value: &str) -> bool {
    headers.lines().any(|line| {
        line.split_once(':')
            .is_some_and(|(header_name, header_value)| {
                header_name.trim().eq_ignore_ascii_case(name)
                    && contains_ignore_case(header_value, value)
            })
    })
}

fn like_pattern(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

fn message_body(content: &[u8]) -> &[u8] {
    if let Some(index) = find_subslice(content, b"\r\n\r\n") {
        &content[index + 4..]
    } else if let Some(index) = find_subslice(content, b"\n\n") {
        &content[index + 2..]
    } else {
        content
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
