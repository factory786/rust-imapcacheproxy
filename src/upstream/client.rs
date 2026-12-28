//! Concrete upstream IMAP client built on `async-imap`.

use std::time::Duration;

use async_imap::extensions::idle::IdleResponse;
use async_imap::imap_proto::{
    Address, BodyStructure, Capability, ContentEncoding, Envelope as ImapEnvelope, Response,
    SectionPath, Status,
};
use async_imap::types::{Fetch, Flag, NameAttribute};
use async_imap::Authenticator;
use async_imap::Session;
use futures_util::TryStreamExt;
use secrecy::{ExposeSecret, SecretString};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use crate::error::{Error, Result};
use crate::mailbox::{
    AuthReference, Envelope, FlagUpdateMode, Flags, MailboxAttributes, MessageSection, MimePart,
    MimeStructure, SpecialUse,
};
use crate::upstream::{
    RemoteFlagUpdate, RemoteMailbox, RemoteMessageContent, RemoteMessageMetadata,
    UpstreamCapabilities, UpstreamMailboxStatus,
};

use super::connection::{connect, map_imap_error, ImapClient, UpstreamConnectionConfig};
use super::credentials::{CredentialProvider, UpstreamCredential};
use super::tls::TlsConnectorFactory;

/// Default maximum message size accepted from upstream.
///
/// `async-imap` buffers message literals, so oversized messages are rejected
/// before their body is requested.
pub const DEFAULT_MAX_MESSAGE_SIZE_BYTES: u64 = 64 * 1024 * 1024;

pub type ImapSession = Session<TlsStream<TcpStream>>;

/// An authenticated upstream session.
#[derive(Debug)]
pub struct ImapUpstream {
    pub(crate) session: ImapSession,
    pub(crate) max_message_size: u64,
}

impl ImapUpstream {
    /// Connect and authenticate one upstream account.
    pub async fn connect(
        config: &UpstreamConnectionConfig,
        username: &str,
        auth_reference: &AuthReference,
        credentials: &dyn CredentialProvider,
        tls: &TlsConnectorFactory,
    ) -> Result<Self> {
        if username.trim().is_empty() {
            return Err(Error::Config(
                "upstream username must not be empty".to_string(),
            ));
        }
        let credential = credentials.credential(auth_reference).await?;
        Self::connect_with_credential(config, username, credential, tls).await
    }

    /// Authenticate using credential material owned by this connection attempt.
    pub async fn connect_with_credential(
        config: &UpstreamConnectionConfig,
        username: &str,
        credential: UpstreamCredential,
        tls: &TlsConnectorFactory,
    ) -> Result<Self> {
        if username.trim().is_empty() {
            return Err(Error::Config(
                "upstream username must not be empty".to_string(),
            ));
        }

        let client_tls = match credential.client_certificate() {
            Some((certificate, private_key)) => tls.with_client_certificate(
                certificate.expose_secret().as_bytes(),
                private_key.expose_secret().as_bytes(),
            )?,
            None => tls.clone(),
        };
        let mut client = connect(config, &client_tls).await?;
        let credential = if matches!(credential, UpstreamCredential::Auto { .. }) {
            let capabilities = discover_capabilities(&mut client).await?;
            credential.select_auto(&capabilities)?
        } else {
            credential
        };
        let session = authenticate(client, username, credential, config.connection_timeout).await?;
        Ok(Self {
            session,
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE_BYTES,
        })
    }

    /// Override the maximum accepted message size.
    pub fn with_max_message_size(mut self, max_message_size: u64) -> Self {
        self.max_message_size = max_message_size;
        self
    }

    /// Wait for an upstream change using IDLE.
    ///
    /// The caller must first confirm that IDLE is advertised. The session is
    /// returned so the caller can resynchronize on the same connection.
    pub async fn idle_wait(self, timeout: Duration) -> Result<(Self, super::IdleOutcome)> {
        let max_message_size = self.max_message_size;
        let mut handle = self.session.idle();
        handle.init().await.map_err(map_imap_error)?;
        let (wait, _stop) = handle.wait_with_timeout(timeout);
        let outcome = match wait.await {
            Ok(IdleResponse::NewData(_)) => super::IdleOutcome::Changed,
            Ok(IdleResponse::Timeout) => super::IdleOutcome::Timeout,
            Ok(IdleResponse::ManualInterrupt) => super::IdleOutcome::ManualInterrupt,
            Err(error) => return Err(map_imap_error(error)),
        };
        let session = handle.done().await.map_err(map_imap_error)?;
        Ok((
            Self {
                session,
                max_message_size,
            },
            outcome,
        ))
    }

    /// Discover the server's advertised capabilities.
    pub async fn capabilities(&mut self) -> Result<UpstreamCapabilities> {
        let capabilities = self.session.capabilities().await.map_err(map_imap_error)?;
        Ok(map_capabilities(&capabilities))
    }

    /// List all mailboxes and read their current UID state.
    ///
    /// Non-selectable hierarchy nodes are returned without UID state. Each
    /// selectable mailbox is examined in turn; EXAMINE does not alter message
    /// state.
    pub async fn list_mailboxes(&mut self) -> Result<Vec<RemoteMailbox>> {
        let names = self
            .session
            .list(None, Some("*"))
            .await
            .map_err(map_imap_error)?
            .try_collect::<Vec<_>>()
            .await
            .map_err(map_imap_error)?;

        let mut mailboxes = Vec::with_capacity(names.len());
        for name in names {
            let remote_name = name.name().to_string();
            validate_mailbox_name(&remote_name)?;
            let delimiter = name.delimiter().map(str::to_string);
            let mut attributes = MailboxAttributes::default();
            for attribute in name.attributes() {
                match attribute {
                    NameAttribute::NoSelect => attributes.no_select = true,
                    NameAttribute::Marked => attributes.marked = true,
                    NameAttribute::NoInferiors => attributes.has_no_children = true,
                    NameAttribute::Extension(value)
                        if value.eq_ignore_ascii_case("\\HasChildren") =>
                    {
                        attributes.has_children = true;
                    }
                    NameAttribute::Extension(value)
                        if value.eq_ignore_ascii_case("\\HasNoChildren") =>
                    {
                        attributes.has_no_children = true;
                    }
                    NameAttribute::All => attributes.special_use = Some(SpecialUse::All),
                    NameAttribute::Archive => attributes.special_use = Some(SpecialUse::Archive),
                    NameAttribute::Drafts => attributes.special_use = Some(SpecialUse::Drafts),
                    NameAttribute::Flagged => attributes.special_use = Some(SpecialUse::Flagged),
                    NameAttribute::Junk => attributes.special_use = Some(SpecialUse::Junk),
                    NameAttribute::Sent => attributes.special_use = Some(SpecialUse::Sent),
                    NameAttribute::Trash => attributes.special_use = Some(SpecialUse::Trash),
                    _ => {}
                }
            }

            let (uidvalidity, uidnext, highest_modseq) = if attributes.no_select {
                (None, None, None)
            } else {
                match self.session.examine(&remote_name).await {
                    Ok(status) => (status.uid_validity, status.uid_next, status.highest_modseq),
                    Err(error) => {
                        let error = map_imap_error(error);
                        if matches!(
                            error,
                            Error::Authentication(_) | Error::Network(_) | Error::Tls(_)
                        ) {
                            return Err(error);
                        }
                        log::warn!(
                            "could not EXAMINE upstream mailbox {remote_name}: {error}; keeping it for a later synchronization pass"
                        );
                        (None, None, None)
                    }
                }
            };

            mailboxes.push(RemoteMailbox {
                remote_name,
                delimiter,
                attributes,
                uidvalidity,
                uidnext,
                highest_modseq,
            });
        }
        Ok(mailboxes)
    }

    /// Select a mailbox read-only and return its UID state.
    pub async fn select_mailbox(&mut self, name: &str) -> Result<UpstreamMailboxStatus> {
        let status = self.session.examine(name).await.map_err(map_imap_error)?;
        Ok(UpstreamMailboxStatus {
            exists: status.exists,
            uidvalidity: status.uid_validity,
            uidnext: status.uid_next,
            highest_modseq: status.highest_modseq,
        })
    }

    /// Return every message UID in the selected mailbox.
    pub async fn search_all_uids(&mut self) -> Result<Vec<u32>> {
        self.search_uids_since(None).await
    }

    /// Return UIDs greater than `after_uid`, or all UIDs when absent.
    pub async fn search_uids_since(&mut self, after_uid: Option<u32>) -> Result<Vec<u32>> {
        let query = match after_uid {
            Some(uid) => format!("UID {}:*", uid.saturating_add(1)),
            None => "ALL".to_string(),
        };
        let mut uids = self
            .session
            .uid_search(query)
            .await
            .map_err(map_imap_error)?
            .into_iter()
            .collect::<Vec<_>>();
        uids.sort_unstable();
        Ok(uids)
    }

    /// Fetch flags for specific UIDs.
    pub async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<RemoteFlagUpdate>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let uid_set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        self.fetch_flag_query(uid_set, "(UID FLAGS)").await
    }

    /// Fetch flags changed since a CONDSTORE mod-sequence.
    pub async fn fetch_flags_changed_since(
        &mut self,
        modseq: u64,
    ) -> Result<Vec<RemoteFlagUpdate>> {
        self.fetch_flag_query("1:*", &format!("(UID FLAGS) (CHANGEDSINCE {modseq})"))
            .await
    }

    async fn fetch_flag_query(
        &mut self,
        uid_set: impl AsRef<str>,
        query: &str,
    ) -> Result<Vec<RemoteFlagUpdate>> {
        let fetches = self
            .session
            .uid_fetch(uid_set, query)
            .await
            .map_err(map_imap_error)?
            .try_collect::<Vec<_>>()
            .await
            .map_err(map_imap_error)?;
        Ok(fetches
            .into_iter()
            .filter_map(|fetch| {
                let uid = fetch.uid?;
                Some(RemoteFlagUpdate {
                    uid,
                    flags: map_flags(&fetch),
                })
            })
            .collect())
    }

    /// Fetch metadata, flags, headers, envelope, and MIME structure.
    pub async fn fetch_metadata(&mut self, uids: &[u32]) -> Result<Vec<RemoteMessageMetadata>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let uid_set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let fetches = self
            .session
            .uid_fetch(
                uid_set,
                "(UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE BODY.PEEK[HEADER] BODYSTRUCTURE)",
            )
            .await
            .map_err(map_imap_error)?
            .try_collect::<Vec<_>>()
            .await
            .map_err(map_imap_error)?;

        let mut metadata = Vec::with_capacity(fetches.len());
        for fetch in fetches {
            // UID FETCH responses must carry UID; untagged FETCH updates may not.
            let Some(uid) = fetch.uid else {
                continue;
            };
            let size = u64::from(fetch.size.ok_or_else(|| {
                Error::Protocol("FETCH response did not include RFC822.SIZE".to_string())
            })?);
            let mime = match fetch.bodystructure() {
                Some(structure) => Some(MimeStructure::new(map_body_structure(structure, ""))?),
                None => None,
            };
            metadata.push(RemoteMessageMetadata {
                uid,
                flags: map_flags(&fetch),
                internal_date: fetch.internal_date().map(|date| date.timestamp()),
                size,
                envelope: fetch.envelope().map(map_envelope),
                headers: fetch
                    .header()
                    .map(|header| String::from_utf8_lossy(header).into_owned()),
                mime,
            });
        }
        metadata.sort_by_key(|message| message.uid);
        Ok(metadata)
    }

    /// Fetch complete message content after checking its size.
    pub async fn fetch_content(&mut self, uid: u32) -> Result<RemoteMessageContent> {
        let size = self.fetch_size(uid).await?;
        if size > self.max_message_size {
            return Err(Error::Unavailable(format!(
                "message UID {uid} is {size} bytes, exceeding the {} byte limit",
                self.max_message_size
            )));
        }

        let fetches = self
            .session
            .uid_fetch(uid.to_string(), "(UID BODY.PEEK[])")
            .await
            .map_err(map_imap_error)?
            .try_collect::<Vec<_>>()
            .await
            .map_err(map_imap_error)?;
        let fetch = fetches
            .into_iter()
            .find(|fetch| fetch.uid == Some(uid))
            .ok_or_else(|| Error::NotFound(format!("upstream message UID {uid}")))?;
        let content = fetch
            .body()
            .ok_or_else(|| {
                Error::Protocol(format!(
                    "FETCH response for UID {uid} did not include message body"
                ))
            })?
            .to_vec();
        if content.is_empty() {
            return Err(Error::Protocol(format!(
                "upstream returned empty content for UID {uid}"
            )));
        }
        Ok(RemoteMessageContent { uid, content })
    }

    /// Fetch one message section.
    pub async fn fetch_section(&mut self, uid: u32, section: &MessageSection) -> Result<Vec<u8>> {
        let spec = match section {
            MessageSection::Full => "",
            MessageSection::Headers => "HEADER",
            MessageSection::Body => "TEXT",
            MessageSection::MimePart(section) => section.as_str(),
        };
        let query = format!("(UID BODY.PEEK[{spec}])");
        let fetches = self
            .session
            .uid_fetch(uid.to_string(), query)
            .await
            .map_err(map_imap_error)?
            .try_collect::<Vec<_>>()
            .await
            .map_err(map_imap_error)?;
        let fetch = fetches
            .into_iter()
            .find(|fetch| fetch.uid == Some(uid))
            .ok_or_else(|| Error::NotFound(format!("upstream message UID {uid}")))?;

        let data = match section {
            MessageSection::Full => fetch.body(),
            MessageSection::Headers => fetch.header(),
            MessageSection::Body => fetch.text(),
            MessageSection::MimePart(section) => {
                let path = SectionPath::Part(parse_section_numbers(section)?, None);
                fetch.section(&path)
            }
        };
        data.map(|data| data.to_vec()).ok_or_else(|| {
            Error::Protocol(format!(
                "FETCH response for UID {uid} did not include section {section:?}"
            ))
        })
    }

    async fn fetch_size(&mut self, uid: u32) -> Result<u64> {
        let fetches = self
            .session
            .uid_fetch(uid.to_string(), "(UID RFC822.SIZE)")
            .await
            .map_err(map_imap_error)?
            .try_collect::<Vec<_>>()
            .await
            .map_err(map_imap_error)?;
        let fetch = fetches
            .into_iter()
            .find(|fetch| fetch.uid == Some(uid))
            .ok_or_else(|| Error::NotFound(format!("upstream message UID {uid}")))?;
        fetch.size.map(u64::from).ok_or_else(|| {
            Error::Protocol("FETCH response did not include RFC822.SIZE".to_string())
        })
    }

    /// Select a mailbox for modification.
    pub async fn select_mailbox_read_write(&mut self, name: &str) -> Result<UpstreamMailboxStatus> {
        let status = self.session.select(name).await.map_err(map_imap_error)?;
        Ok(UpstreamMailboxStatus {
            exists: status.exists,
            uidvalidity: status.uid_validity,
            uidnext: status.uid_next,
            highest_modseq: status.highest_modseq,
        })
    }

    /// Apply a flag change to specific UIDs.
    pub async fn store_flags(
        &mut self,
        uids: &[u32],
        mode: FlagUpdateMode,
        flags: &Flags,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let uid_set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let operation = match mode {
            FlagUpdateMode::Add => "+FLAGS.SILENT",
            FlagUpdateMode::Remove => "-FLAGS.SILENT",
            FlagUpdateMode::Replace => "FLAGS.SILENT",
        };
        let query = format!("{operation} {}", format_flags(flags));
        let stream = self
            .session
            .uid_store(&uid_set, &query)
            .await
            .map_err(map_imap_error)?;
        stream
            .try_collect::<Vec<_>>()
            .await
            .map_err(map_imap_error)?;
        Ok(())
    }

    /// Append a message and resolve its new UID by Message-ID when possible.
    pub async fn append_message(
        &mut self,
        mailbox: &str,
        flags: &Flags,
        content: &[u8],
        message_id: Option<&str>,
    ) -> Result<Option<u32>> {
        let flags = format_flags(flags);
        let flags = if flags.is_empty() {
            None
        } else {
            Some(flags.as_str())
        };
        self.session
            .append(mailbox, flags, None, content)
            .await
            .map_err(map_imap_error)?;
        let Some(message_id) = message_id else {
            return Ok(None);
        };
        let message_id = message_id.replace(['"', '\\'], "");
        if message_id.is_empty() {
            return Ok(None);
        }
        let query = format!("HEADER Message-ID \"{message_id}\"");
        let uids = self
            .session
            .uid_search(query)
            .await
            .map_err(map_imap_error)?;
        Ok(uids.into_iter().max())
    }

    /// Copy specific UIDs to another mailbox.
    pub async fn copy_messages(&mut self, uids: &[u32], destination: &str) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let uid_set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        self.session
            .uid_copy(&uid_set, destination)
            .await
            .map_err(map_imap_error)
    }

    /// Expunge specific UIDs, or every message marked `\Deleted`.
    pub async fn expunge_messages(&mut self, uids: Option<&[u32]>) -> Result<()> {
        match uids {
            Some(uids) if !uids.is_empty() => {
                let uid_set = uids
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                let stream = self
                    .session
                    .uid_expunge(&uid_set)
                    .await
                    .map_err(map_imap_error)?;
                stream
                    .try_collect::<Vec<_>>()
                    .await
                    .map_err(map_imap_error)?;
            }
            Some(_) => {}
            None => {
                self.session
                    .expunge()
                    .await
                    .map_err(map_imap_error)?
                    .try_collect::<Vec<_>>()
                    .await
                    .map_err(map_imap_error)?;
            }
        }
        Ok(())
    }

    /// Delete a mailbox.
    pub async fn delete_mailbox(&mut self, name: &str) -> Result<()> {
        self.session.delete(name).await.map_err(map_imap_error)
    }

    /// Rename a mailbox.
    pub async fn rename_mailbox(&mut self, from: &str, to: &str) -> Result<()> {
        self.session.rename(from, to).await.map_err(map_imap_error)
    }

    /// Log out and close the connection.
    pub async fn logout(mut self) -> Result<()> {
        self.session.logout().await.map_err(map_imap_error)
    }
}

fn parse_section_numbers(section: &str) -> Result<Vec<u32>> {
    section
        .split('.')
        .map(|part| {
            part.parse::<u32>()
                .map_err(|_| Error::InvalidData(format!("invalid MIME section number: {section}")))
        })
        .collect()
}

fn format_flags(flags: &Flags) -> String {
    let mut values = Vec::new();
    if flags.seen {
        values.push("\\Seen".to_string());
    }
    if flags.answered {
        values.push("\\Answered".to_string());
    }
    if flags.flagged {
        values.push("\\Flagged".to_string());
    }
    if flags.deleted {
        values.push("\\Deleted".to_string());
    }
    if flags.draft {
        values.push("\\Draft".to_string());
    }
    values.extend(flags.keywords.iter().cloned());
    format!("({})", values.join(" "))
}

fn map_flags(fetch: &Fetch) -> Flags {
    let mut flags = Flags::default();
    for flag in fetch.flags() {
        match flag {
            Flag::Seen => flags.seen = true,
            Flag::Answered => flags.answered = true,
            Flag::Flagged => flags.flagged = true,
            Flag::Deleted => flags.deleted = true,
            Flag::Draft => flags.draft = true,
            Flag::Recent => flags.recent = true,
            Flag::Custom(keyword) => {
                flags.keywords.insert(keyword.into_owned());
            }
            Flag::MayCreate => {}
        }
    }
    flags
}

fn map_envelope(envelope: &ImapEnvelope<'_>) -> Envelope {
    Envelope {
        date: bytes_to_string(&envelope.date),
        subject: bytes_to_string(&envelope.subject),
        from: map_addresses(&envelope.from),
        sender: map_addresses(&envelope.sender),
        reply_to: map_addresses(&envelope.reply_to),
        to: map_addresses(&envelope.to),
        cc: map_addresses(&envelope.cc),
        bcc: map_addresses(&envelope.bcc),
        in_reply_to: bytes_to_string(&envelope.in_reply_to),
        message_id: bytes_to_string(&envelope.message_id),
    }
}

fn bytes_to_string(value: &Option<std::borrow::Cow<'_, [u8]>>) -> Option<String> {
    value
        .as_ref()
        .map(|value| String::from_utf8_lossy(value).into_owned())
}

fn map_addresses(addresses: &Option<Vec<Address<'_>>>) -> Vec<String> {
    addresses
        .as_ref()
        .map(|addresses| addresses.iter().map(map_address).collect())
        .unwrap_or_default()
}

fn map_address(address: &Address<'_>) -> String {
    let mailbox = address
        .mailbox
        .as_ref()
        .map(|value| String::from_utf8_lossy(value).into_owned())
        .unwrap_or_default();
    let host = address
        .host
        .as_ref()
        .map(|value| String::from_utf8_lossy(value).into_owned())
        .unwrap_or_default();
    let mailbox_address = if mailbox.is_empty() {
        host
    } else if host.is_empty() {
        mailbox
    } else {
        format!("{mailbox}@{host}")
    };
    match address_name(address.name.as_ref()) {
        Some(name) if !name.is_empty() => format!("{name} <{mailbox_address}>"),
        _ => mailbox_address,
    }
}

fn address_name(name: Option<&std::borrow::Cow<'_, [u8]>>) -> Option<String> {
    name.map(|name| String::from_utf8_lossy(name).into_owned())
}

fn map_body_structure(structure: &BodyStructure<'_>, section: &str) -> MimePart {
    match structure {
        BodyStructure::Basic { common, other, .. } => MimePart {
            section: section.to_string(),
            media_type: common.ty.ty.to_ascii_lowercase(),
            media_subtype: common.ty.subtype.to_ascii_lowercase(),
            encoding: Some(encoding_to_string(&other.transfer_encoding)),
            size: Some(u64::from(other.octets)),
            children: Vec::new(),
        },
        BodyStructure::Text { common, other, .. } => MimePart {
            section: section.to_string(),
            media_type: common.ty.ty.to_ascii_lowercase(),
            media_subtype: common.ty.subtype.to_ascii_lowercase(),
            encoding: Some(encoding_to_string(&other.transfer_encoding)),
            size: Some(u64::from(other.octets)),
            children: Vec::new(),
        },
        BodyStructure::Message {
            common,
            other,
            body,
            ..
        } => MimePart {
            section: section.to_string(),
            media_type: common.ty.ty.to_ascii_lowercase(),
            media_subtype: common.ty.subtype.to_ascii_lowercase(),
            encoding: Some(encoding_to_string(&other.transfer_encoding)),
            size: Some(u64::from(other.octets)),
            children: vec![map_body_structure(body, &child_section(section, 1))],
        },
        BodyStructure::Multipart { common, bodies, .. } => MimePart {
            section: section.to_string(),
            media_type: "multipart".to_string(),
            media_subtype: common.ty.subtype.to_ascii_lowercase(),
            encoding: None,
            size: None,
            children: bodies
                .iter()
                .enumerate()
                .map(|(index, body)| map_body_structure(body, &child_section(section, index + 1)))
                .collect(),
        },
    }
}

fn child_section(parent: &str, index: usize) -> String {
    if parent.is_empty() {
        index.to_string()
    } else {
        format!("{parent}.{index}")
    }
}

fn encoding_to_string(encoding: &ContentEncoding<'_>) -> String {
    match encoding {
        ContentEncoding::SevenBit => "7BIT".to_string(),
        ContentEncoding::EightBit => "8BIT".to_string(),
        ContentEncoding::Binary => "BINARY".to_string(),
        ContentEncoding::Base64 => "BASE64".to_string(),
        ContentEncoding::QuotedPrintable => "QUOTED-PRINTABLE".to_string(),
        ContentEncoding::Other(value) => value.to_string(),
    }
}

fn validate_mailbox_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name
            .chars()
            .any(|character| matches!(character, '\0' | '\r' | '\n'))
    {
        return Err(Error::Protocol(format!(
            "upstream returned an invalid mailbox name: {name:?}"
        )));
    }
    Ok(())
}

fn map_capabilities(capabilities: &async_imap::types::Capabilities) -> UpstreamCapabilities {
    capabilities_from(|name| capabilities.has_str(name))
}

fn map_capability_list(capabilities: &[Capability<'_>]) -> UpstreamCapabilities {
    capabilities_from(|name| {
        capabilities.iter().any(|capability| match capability {
            Capability::Imap4rev1 => name.eq_ignore_ascii_case("IMAP4rev1"),
            Capability::Auth(value) => name
                .strip_prefix("AUTH=")
                .is_some_and(|name| value.eq_ignore_ascii_case(name)),
            Capability::Atom(value) => value.eq_ignore_ascii_case(name),
        })
    })
}

fn capabilities_from(has: impl Fn(&str) -> bool) -> UpstreamCapabilities {
    UpstreamCapabilities {
        condstore: has("CONDSTORE"),
        qresync: has("QRESYNC"),
        idle: has("IDLE"),
        move_support: has("MOVE"),
        uidplus: has("UIDPLUS"),
        starttls: has("STARTTLS"),
        login_disabled: has("LOGINDISABLED"),
        xoauth2: has("AUTH=XOAUTH2") || has("XOAUTH2"),
        oauthbearer: has("AUTH=OAUTHBEARER") || has("OAUTHBEARER"),
    }
}

pub(crate) async fn discover_capabilities(client: &mut ImapClient) -> Result<UpstreamCapabilities> {
    client
        .get_mut()
        .write_all(b"XCAP CAPABILITY\r\n")
        .await
        .map_err(|error| Error::Network(format!("send CAPABILITY: {error}")))?;
    client
        .get_mut()
        .flush()
        .await
        .map_err(|error| Error::Network(format!("flush CAPABILITY: {error}")))?;
    let mut capabilities = None;
    loop {
        let Some(response) = client
            .read_response()
            .await
            .map_err(|error| Error::Network(format!("read CAPABILITY response: {error}")))?
        else {
            return Err(Error::Network(
                "upstream closed the connection during CAPABILITY".to_string(),
            ));
        };
        match response.parsed() {
            Response::Capabilities(values) => capabilities = Some(map_capability_list(values)),
            Response::Done { status, .. } => {
                return match status {
                    Status::Ok => capabilities.ok_or_else(|| {
                        Error::Protocol(
                            "upstream CAPABILITY response did not include capabilities".to_string(),
                        )
                    }),
                    Status::No | Status::Bad => {
                        Err(Error::Protocol("upstream rejected CAPABILITY".to_string()))
                    }
                    other => Err(Error::Protocol(format!(
                        "unexpected CAPABILITY status: {other:?}"
                    ))),
                }
            }
            _ => {}
        }
    }
}

async fn authenticate(
    client: ImapClient,
    username: &str,
    credential: UpstreamCredential,
    connection_timeout: Duration,
) -> Result<ImapSession> {
    match credential {
        UpstreamCredential::Password(password) => {
            login(client, username, &password, connection_timeout).await
        }
        UpstreamCredential::OAuthAccessToken(token) => {
            let authenticator = XOAuth2 {
                username: username.to_string(),
                token,
            };
            tokio::time::timeout(
                connection_timeout,
                client.authenticate("XOAUTH2", authenticator),
            )
            .await
            .map_err(|_| Error::Network("upstream authentication timed out".to_string()))?
            .map_err(|(error, _)| map_imap_error(error))
        }
        UpstreamCredential::ClientCertificate { .. } => tokio::time::timeout(
            connection_timeout,
            client.authenticate("EXTERNAL", EmptyAuthenticator),
        )
        .await
        .map_err(|_| Error::Network("upstream authentication timed out".to_string()))?
        .map_err(|(error, _)| map_imap_error(error)),
        UpstreamCredential::Auto { .. } => Err(Error::InvalidData(
            "auto authentication was not resolved before login".to_string(),
        )),
    }
}

struct EmptyAuthenticator;

impl Authenticator for EmptyAuthenticator {
    type Response = Vec<u8>;

    fn process(&mut self, _challenge: &[u8]) -> Self::Response {
        Vec::new()
    }
}

struct XOAuth2 {
    username: String,
    token: SecretString,
}

impl Authenticator for XOAuth2 {
    type Response = Vec<u8>;

    fn process(&mut self, _challenge: &[u8]) -> Self::Response {
        format!(
            "user={}\x01auth=Bearer {}\x01\x01",
            self.username,
            self.token.expose_secret()
        )
        .into_bytes()
    }
}

async fn login(
    client: ImapClient,
    username: &str,
    password: &SecretString,
    timeout: Duration,
) -> Result<ImapSession> {
    let result = tokio::time::timeout(timeout, client.login(username, password.expose_secret()))
        .await
        .map_err(|_| {
            Error::Network(format!(
                "upstream login timed out after {}s",
                timeout.as_secs()
            ))
        })?;

    result.map_err(|(error, _client)| map_imap_error(error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailbox::TlsMode;
    use crate::upstream::credentials::StaticCredentialProvider;
    use crate::upstream::test_server::{spawn_tls, TestMailbox, TestServerOptions};

    fn settings(server: &crate::upstream::test_server::TestServer) -> UpstreamConnectionConfig {
        UpstreamConnectionConfig {
            host: "localhost".to_string(),
            port: server.addr.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("localhost".to_string()),
            allow_plaintext: false,
            connection_timeout: Duration::from_secs(5),
        }
    }

    fn trusting(server: &crate::upstream::test_server::TestServer) -> TlsConnectorFactory {
        TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap()
    }

    #[tokio::test]
    async fn authenticates_with_valid_credentials() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await;
        assert!(client.is_ok(), "{client:?}");
    }

    #[tokio::test]
    async fn connects_using_owned_one_use_password() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let mut client = ImapUpstream::connect_with_credential(
            &settings(&server),
            "user@example.com",
            UpstreamCredential::Password(SecretString::from("secret")),
            &trusting(&server),
        )
        .await
        .unwrap();
        assert!(client.capabilities().await.is_ok());
    }

    #[tokio::test]
    async fn rejects_invalid_owned_password() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let result = ImapUpstream::connect_with_credential(
            &settings(&server),
            "user@example.com",
            UpstreamCredential::Password(SecretString::from("wrong")),
            &trusting(&server),
        )
        .await;
        assert!(result.is_err());
    }

    struct AutoCredentialProvider {
        credential: UpstreamCredential,
    }

    #[async_trait::async_trait]
    impl CredentialProvider for AutoCredentialProvider {
        async fn password(&self, _reference: &AuthReference) -> Result<SecretString> {
            Err(Error::Authentication("password not available".to_string()))
        }

        async fn credential(&self, _reference: &AuthReference) -> Result<UpstreamCredential> {
            Ok(self.credential.clone())
        }
    }

    fn auto_provider(credential: UpstreamCredential) -> AutoCredentialProvider {
        AutoCredentialProvider { credential }
    }

    #[tokio::test]
    async fn auto_authentication_uses_password_when_login_is_available() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let credentials = auto_provider(UpstreamCredential::Auto {
            password: Some(SecretString::from("secret")),
            oauth: None,
            client_certificate: None,
        });
        let reference = AuthReference::new("test-credentials").unwrap();
        let client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await;
        assert!(client.is_ok(), "{client:?}");
    }

    #[tokio::test]
    async fn auto_authentication_uses_oauth_when_advertised() {
        let server = spawn_tls(TestServerOptions {
            capabilities: "IMAP4rev1 AUTH=XOAUTH2".to_string(),
            oauth_token: Some("test-token".to_string()),
            ..TestServerOptions::default()
        })
        .await;
        let credentials = auto_provider(UpstreamCredential::Auto {
            password: None,
            oauth: Some(SecretString::from("test-token")),
            client_certificate: None,
        });
        let reference = AuthReference::new("test-credentials").unwrap();
        let client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await;
        assert!(client.is_ok(), "{client:?}");
    }

    #[tokio::test]
    async fn explicit_password_overrides_auto_login_disabled_guard() {
        let server = spawn_tls(TestServerOptions {
            capabilities: "IMAP4rev1 LOGINDISABLED".to_string(),
            ..TestServerOptions::default()
        })
        .await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await;
        assert!(client.is_ok(), "{client:?}");
    }

    #[tokio::test]
    async fn auto_authentication_refuses_login_when_disabled() {
        let server = spawn_tls(TestServerOptions {
            capabilities: "IMAP4rev1 LOGINDISABLED".to_string(),
            ..TestServerOptions::default()
        })
        .await;
        let credentials = auto_provider(UpstreamCredential::Auto {
            password: Some(SecretString::from("secret")),
            oauth: None,
            client_certificate: None,
        });
        let reference = AuthReference::new("test-credentials").unwrap();
        let error = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("disabled LOGIN"), "{error}");
    }

    #[tokio::test]
    async fn ignores_unsolicited_fetch_without_uid() {
        let server = spawn_tls(TestServerOptions {
            unsolicited_fetch: true,
            ..TestServerOptions::default()
        })
        .await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let mut client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap();

        let metadata = client.fetch_metadata(&[101]).await.unwrap();
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].uid, 101);

        let flags = client.fetch_flags(&[101]).await.unwrap();
        assert_eq!(flags.len(), 1);
        assert_eq!(flags[0].uid, 101);
    }

    #[tokio::test]
    async fn list_mailboxes_continues_after_one_examine_failure() {
        let server = spawn_tls(TestServerOptions {
            mailboxes: vec![
                TestMailbox::new("Archive", "\\HasNoChildren", 1, 10, Some(1)),
                TestMailbox::new("INBOX", "\\HasNoChildren", 2, 20, Some(2)),
            ],
            fail_examine: vec!["Archive".to_string()],
            ..TestServerOptions::default()
        })
        .await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let mut client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap();

        let mailboxes = client.list_mailboxes().await.unwrap();
        assert_eq!(mailboxes.len(), 2);
        let archive = mailboxes
            .iter()
            .find(|mailbox| mailbox.remote_name == "Archive")
            .unwrap();
        assert_eq!(archive.uidvalidity, None);
        let inbox = mailboxes
            .iter()
            .find(|mailbox| mailbox.remote_name == "INBOX")
            .unwrap();
        assert_eq!(inbox.uidvalidity, Some(2));
        assert_eq!(inbox.uidnext, Some(20));
    }

    #[tokio::test]
    async fn list_mailboxes_preserves_special_use_attributes() {
        let server = spawn_tls(TestServerOptions {
            mailboxes: vec![TestMailbox::new(
                "Éléments envoyés",
                "\\Sent \\HasNoChildren",
                1,
                1,
                None,
            )],
            ..TestServerOptions::default()
        })
        .await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let mut client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap();

        let mailboxes = client.list_mailboxes().await.unwrap();
        assert_eq!(mailboxes.len(), 1);
        assert_eq!(mailboxes[0].attributes.special_use, Some(SpecialUse::Sent));
    }

    #[tokio::test]
    async fn appends_message_and_resolves_uid() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let mut client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap();

        let uid = client
            .append_message(
                "INBOX",
                &Flags {
                    seen: true,
                    ..Flags::default()
                },
                b"Subject: appended\r\nMessage-ID: <append@example.com>\r\n\r\nbody\r\n",
                Some("<append@example.com>"),
            )
            .await
            .unwrap();
        assert_eq!(uid, Some(TestServerOptions::default().mailboxes[0].uidnext));
    }

    #[tokio::test]
    async fn deletes_and_renames_mailboxes() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let mut client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap();
        client.rename_mailbox("INBOX", "Archive").await.unwrap();
        client.delete_mailbox("Archive").await.unwrap();
    }

    #[tokio::test]
    async fn maps_advertised_capabilities() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let mut client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap();
        let capabilities = client.capabilities().await.unwrap();
        assert!(capabilities.condstore);
        assert!(capabilities.qresync);
        assert!(capabilities.idle);
        assert!(capabilities.move_support);
        assert!(capabilities.uidplus);
        assert!(capabilities.starttls);
    }

    #[tokio::test]
    async fn unsupported_capabilities_default_to_false() {
        let server = spawn_tls(TestServerOptions {
            capabilities: "IMAP4rev1".to_string(),
            ..TestServerOptions::default()
        })
        .await;
        let credentials = StaticCredentialProvider::new("secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let mut client = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap();
        let capabilities = client.capabilities().await.unwrap();
        assert!(!capabilities.condstore);
        assert!(!capabilities.qresync);
        assert!(!capabilities.idle);
        assert!(!capabilities.move_support);
        assert!(!capabilities.uidplus);
        assert!(!capabilities.starttls);
    }

    #[tokio::test]
    async fn reports_authentication_failure_without_secret() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let credentials = StaticCredentialProvider::new("wrong-secret");
        let reference = AuthReference::new("test-credentials").unwrap();
        let error = ImapUpstream::connect(
            &settings(&server),
            "user@example.com",
            &reference,
            &credentials,
            &trusting(&server),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, Error::Authentication(_)), "{error:?}");
        assert!(!error.to_string().contains("wrong-secret"));
    }

    #[test]
    fn rejects_unsafe_mailbox_names() {
        assert!(validate_mailbox_name("INBOX").is_ok());
        assert!(validate_mailbox_name("Archive/2026").is_ok());
        assert!(validate_mailbox_name("").is_err());
        assert!(validate_mailbox_name("bad\nname").is_err());
        assert!(validate_mailbox_name("bad\0name").is_err());
    }

    #[test]
    fn xoauth2_response_contains_user_and_bearer_token() {
        let mut auth = XOAuth2 {
            username: "user@example.com".to_string(),
            token: SecretString::from("access-token"),
        };
        assert_eq!(
            auth.process(b""),
            b"user=user@example.com\x01auth=Bearer access-token\x01\x01".to_vec()
        );
    }
}
