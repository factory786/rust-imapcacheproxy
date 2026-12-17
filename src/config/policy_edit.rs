//! Atomic edits of mailbox policy overrides in TOML configuration files.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use toml_edit::{DocumentMut, Item, Table, Value};

use crate::error::{Error, Result};

use super::{load_accounts_file, load_config_file};

/// Mailbox policy fields to write. `None` leaves the field unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MailboxPolicyEdit {
    pub download_recent_days: Option<u64>,
    pub download_on_demand: Option<bool>,
    pub content_retention_days: Option<u64>,
    pub storage_limit_bytes: Option<u64>,
}

impl MailboxPolicyEdit {
    pub fn is_empty(&self) -> bool {
        self.download_recent_days.is_none()
            && self.download_on_demand.is_none()
            && self.content_retention_days.is_none()
            && self.storage_limit_bytes.is_none()
    }
}

/// Set or create a mailbox policy override and validate the result atomically.
pub fn set_mailbox_policy(
    path: &Path,
    is_config: bool,
    account: &str,
    mailbox: &str,
    edit: MailboxPolicyEdit,
) -> Result<()> {
    if edit.is_empty() {
        return Err(Error::Config(
            "policy set requires at least one policy field".to_string(),
        ));
    }
    edit_file(path, is_config, |document| {
        let accounts = accounts_mut(document)?;
        let account = find_account(accounts, account)?;
        let mailboxes = mailboxes_mut(account)?;
        let index = find_mailbox(mailboxes, mailbox);
        if let Some(index) = index {
            let table = mailboxes
                .get_mut(index)
                .ok_or_else(|| Error::Config("mailbox policy disappeared".to_string()))?;
            apply_edit(table, edit);
        } else {
            let mut table = Table::new();
            table["name"] = Item::Value(Value::from(mailbox));
            apply_edit(&mut table, edit);
            mailboxes.push(table);
        }
        Ok(())
    })
}

/// Remove a mailbox policy override entirely.
pub fn unset_mailbox_policy(
    path: &Path,
    is_config: bool,
    account: &str,
    mailbox: &str,
) -> Result<()> {
    edit_file(path, is_config, |document| {
        let accounts = accounts_mut(document)?;
        let account = find_account(accounts, account)?;
        let Some(item) = account.get_mut("mailboxes") else {
            return Err(not_found(mailbox));
        };
        let mailboxes = item
            .as_array_of_tables_mut()
            .ok_or_else(|| Error::Config("mailboxes is not an array of tables".to_string()))?;
        let index = find_mailbox(mailboxes, mailbox).ok_or_else(|| not_found(mailbox))?;
        mailboxes.remove(index);
        if mailboxes.is_empty() {
            account.remove("mailboxes");
        }
        Ok(())
    })
}

/// Validate a configuration or accounts file without writing.
pub fn validate_policy_file(path: &Path, is_config: bool) -> Result<()> {
    if is_config {
        load_config_file(path)?.validate()
    } else {
        load_accounts_file(path).map(|_| ())
    }
}

fn apply_edit(table: &mut Table, edit: MailboxPolicyEdit) {
    if let Some(days) = edit.download_recent_days {
        table["download_recent_days"] = Item::Value(Value::from(days as i64));
    }
    if let Some(on_demand) = edit.download_on_demand {
        table["download_on_demand"] = Item::Value(Value::from(on_demand));
    }
    if let Some(days) = edit.content_retention_days {
        table["content_retention_days"] = Item::Value(Value::from(days as i64));
    }
    if let Some(limit) = edit.storage_limit_bytes {
        table["storage_limit_bytes"] = Item::Value(Value::from(limit as i64));
    }
}

fn accounts_mut(document: &mut DocumentMut) -> Result<&mut toml_edit::ArrayOfTables> {
    document
        .get_mut("accounts")
        .and_then(Item::as_array_of_tables_mut)
        .ok_or_else(|| Error::Config("file has no accounts array".to_string()))
}

fn find_account<'a>(
    accounts: &'a mut toml_edit::ArrayOfTables,
    name: &str,
) -> Result<&'a mut Table> {
    accounts
        .iter_mut()
        .find(|account| account.get("name").and_then(Item::as_str) == Some(name))
        .ok_or_else(|| Error::Config(format!("account {name} is not configured")))
}

fn mailboxes_mut(account: &mut Table) -> Result<&mut toml_edit::ArrayOfTables> {
    if !account.contains_key("mailboxes") {
        account["mailboxes"] = Item::ArrayOfTables(Default::default());
    }
    account
        .get_mut("mailboxes")
        .and_then(Item::as_array_of_tables_mut)
        .ok_or_else(|| Error::Config("mailboxes is not an array of tables".to_string()))
}

fn find_mailbox(mailboxes: &toml_edit::ArrayOfTables, name: &str) -> Option<usize> {
    mailboxes.iter().position(|mailbox| {
        mailbox
            .get("name")
            .and_then(Item::as_str)
            .is_some_and(|existing| existing.eq_ignore_ascii_case(name))
    })
}

fn not_found(mailbox: &str) -> Error {
    Error::Config(format!("mailbox policy for {mailbox} does not exist"))
}

fn edit_file<F>(path: &Path, is_config: bool, edit: F) -> Result<()>
where
    F: FnOnce(&mut DocumentMut) -> Result<()>,
{
    let _lock = FileLock::acquire(path)?;
    let mut contents = String::new();
    File::open(path)
        .and_then(|mut file| file.read_to_string(&mut contents))
        .map_err(|error| {
            Error::Config(format!(
                "read configuration file {}: {error}",
                path.display()
            ))
        })?;
    let mut document = contents.parse::<DocumentMut>().map_err(|error| {
        Error::Config(format!(
            "parse configuration file {}: {error}",
            path.display()
        ))
    })?;
    edit(&mut document)?;

    let temp = temp_path(path);
    let result = write_and_validate(path, &temp, document.to_string().as_bytes(), is_config);
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn write_and_validate(path: &Path, temp: &Path, contents: &[u8], is_config: bool) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .map_err(|error| {
            Error::Config(format!("create temporary file {}: {error}", temp.display()))
        })?;
    file.write_all(contents)
        .and_then(|_| file.sync_all())
        .map_err(|error| {
            Error::Config(format!("write temporary file {}: {error}", temp.display()))
        })?;
    drop(file);
    if let Ok(metadata) = fs::metadata(path) {
        let _ = fs::set_permissions(temp, metadata.permissions());
    }
    validate_policy_file(temp, is_config)?;
    fs::rename(temp, path)
        .map_err(|error| Error::Config(format!("replace {}: {error}", path.display())))
}

fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config");
    path.with_file_name(format!(".{name}.{}.tmp", std::process::id()))
}

struct FileLock {
    path: PathBuf,
}

impl FileLock {
    fn acquire(target: &Path) -> Result<Self> {
        let path = target.with_extension("lock");
        for _ in 0..50 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => {
                    return Err(Error::Config(format!("lock {}: {error}", path.display())))
                }
            }
        }
        Err(Error::Config(format!(
            "configuration file {} is locked by another policy edit",
            target.display()
        )))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_file(contents: &str) -> PathBuf {
        let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-policy-{}-{}.toml",
            std::process::id(),
            nonce
        ));
        fs::write(&path, contents).unwrap();
        path
    }

    const ACCOUNTS: &str = r#"
[[accounts]]
name = "work"
host = "imap.work.example"
username = "alice@work.example"
auth_reference = "work-credentials"
"#;

    #[test]
    fn sets_and_creates_a_mailbox_override() {
        let path = temp_file(ACCOUNTS);
        set_mailbox_policy(
            &path,
            false,
            "work",
            "INBOX",
            MailboxPolicyEdit {
                download_recent_days: Some(7),
                download_on_demand: Some(false),
                content_retention_days: Some(90),
                storage_limit_bytes: Some(4096),
            },
        )
        .unwrap();
        let accounts = load_accounts_file(&path).unwrap();
        let mailbox = &accounts[0].mailbox_policies[0];
        assert_eq!(mailbox.name, "INBOX");
        assert_eq!(mailbox.download_recent_days, Some(7));
        assert_eq!(mailbox.download_on_demand, Some(false));
        assert_eq!(mailbox.content_retention_days, Some(90));
        assert_eq!(mailbox.storage_limit_bytes, Some(4096));

        set_mailbox_policy(
            &path,
            false,
            "work",
            "inbox",
            MailboxPolicyEdit {
                download_recent_days: Some(3),
                ..Default::default()
            },
        )
        .unwrap();
        let accounts = load_accounts_file(&path).unwrap();
        assert_eq!(accounts[0].mailbox_policies.len(), 1);
        assert_eq!(
            accounts[0].mailbox_policies[0].download_recent_days,
            Some(3)
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn unsets_a_mailbox_override() {
        let path = temp_file(ACCOUNTS);
        set_mailbox_policy(
            &path,
            false,
            "work",
            "INBOX",
            MailboxPolicyEdit {
                download_recent_days: Some(7),
                ..Default::default()
            },
        )
        .unwrap();
        unset_mailbox_policy(&path, false, "work", "INBOX").unwrap();
        let accounts = load_accounts_file(&path).unwrap();
        assert!(accounts[0].mailbox_policies.is_empty());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_edit_leaves_the_file_unchanged() {
        let path = temp_file(ACCOUNTS);
        let before = fs::read_to_string(&path).unwrap();
        let error = set_mailbox_policy(
            &path,
            false,
            "missing",
            "INBOX",
            MailboxPolicyEdit {
                download_recent_days: Some(7),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("not configured"));
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn concurrent_readers_see_a_complete_file() {
        let path = temp_file(ACCOUNTS);
        set_mailbox_policy(
            &path,
            false,
            "work",
            "INBOX",
            MailboxPolicyEdit {
                download_recent_days: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let readers = (0..4)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        let accounts = load_accounts_file(&path).unwrap();
                        let days = accounts[0].mailbox_policies[0].download_recent_days;
                        assert!(days == Some(1) || days == Some(2));
                    }
                })
            })
            .collect::<Vec<_>>();
        for index in 0..100 {
            set_mailbox_policy(
                &path,
                false,
                "work",
                "INBOX",
                MailboxPolicyEdit {
                    download_recent_days: Some(if index % 2 == 0 { 2 } else { 1 }),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        for reader in readers {
            reader.join().unwrap();
        }
        fs::remove_file(path).unwrap();
    }
}
