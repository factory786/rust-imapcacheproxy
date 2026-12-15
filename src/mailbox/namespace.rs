use crate::error::{Error, Result};

pub const NAMESPACE_SEPARATOR: char = '/';

/// Build an account-scoped local mailbox name.
pub fn local_mailbox_name(account: &str, mailbox: &str) -> Result<String> {
    validate_account_name(account)?;
    if mailbox.trim().is_empty() {
        return Err(Error::InvalidData(
            "mailbox name must not be empty".to_string(),
        ));
    }
    if mailbox.starts_with(NAMESPACE_SEPARATOR) || mailbox.contains('\0') {
        return Err(Error::InvalidData(
            "mailbox name must not start with '/' or contain NUL".to_string(),
        ));
    }
    Ok(format!("{account}{NAMESPACE_SEPARATOR}{mailbox}"))
}

/// Split an account-scoped local mailbox name.
pub fn split_local_mailbox_name(name: &str) -> Result<(&str, &str)> {
    let (account, mailbox) = name
        .split_once(NAMESPACE_SEPARATOR)
        .ok_or_else(|| Error::InvalidData(format!("mailbox name {name} is not account-scoped")))?;
    validate_account_name(account)?;
    if mailbox.is_empty() {
        return Err(Error::InvalidData(
            "mailbox name must not be empty".to_string(),
        ));
    }
    Ok((account, mailbox))
}

fn validate_account_name(account: &str) -> Result<()> {
    if account.trim().is_empty() {
        return Err(Error::InvalidData(
            "account name must not be empty".to_string(),
        ));
    }
    if account.chars().any(|character| {
        character.is_whitespace() || character == NAMESPACE_SEPARATOR || character.is_control()
    }) {
        return Err(Error::InvalidData(
            "account name must not contain whitespace, '/' or control characters".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_scoped_names_do_not_collide() {
        let work = local_mailbox_name("work", "INBOX").unwrap();
        let personal = local_mailbox_name("personal", "INBOX").unwrap();
        assert_eq!(work, "work/INBOX");
        assert_eq!(personal, "personal/INBOX");
        assert_ne!(work, personal);
        assert_eq!(split_local_mailbox_name(&work).unwrap(), ("work", "INBOX"));
    }

    #[test]
    fn invalid_names_are_rejected() {
        assert!(local_mailbox_name("", "INBOX").is_err());
        assert!(local_mailbox_name("work/archive", "INBOX").is_err());
        assert!(local_mailbox_name("work", "").is_err());
        assert!(local_mailbox_name("work", "/INBOX").is_err());
        assert!(split_local_mailbox_name("INBOX").is_err());
        assert!(split_local_mailbox_name("work/").is_err());
    }
}
