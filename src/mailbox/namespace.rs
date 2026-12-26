use crate::error::{Error, Result};

pub const NAMESPACE_SEPARATOR: char = '/';

/// Build an account-scoped local mailbox name.
///
/// Upstream hierarchy delimiters are translated to [`NAMESPACE_SEPARATOR`].
/// Literal separators and `%` in remote names are percent-encoded so the
/// translation is reversible when the upstream delimiter is not `/`.
pub fn local_mailbox_name(
    account: &str,
    remote_name: &str,
    delimiter: Option<&str>,
) -> Result<String> {
    validate_account_name(account)?;
    let segment = local_mailbox_segment(remote_name, delimiter)?;
    Ok(format!("{account}{NAMESPACE_SEPARATOR}{segment}"))
}

/// Translate an upstream mailbox name into the local account-relative segment.
pub fn local_mailbox_segment(remote_name: &str, delimiter: Option<&str>) -> Result<String> {
    validate_mailbox_name(remote_name)?;
    let delimiter = parse_delimiter(delimiter)?;
    if delimiter == Some(NAMESPACE_SEPARATOR) {
        return Ok(remote_name.to_string());
    }
    if delimiter.is_none()
        && !remote_name.contains('%')
        && !remote_name.contains(NAMESPACE_SEPARATOR)
    {
        return Ok(remote_name.to_string());
    }
    let mut segment = String::with_capacity(remote_name.len());
    for character in remote_name.chars() {
        if Some(character) == delimiter {
            segment.push(NAMESPACE_SEPARATOR);
        } else if character == NAMESPACE_SEPARATOR {
            segment.push_str("%2F");
        } else if character == '%' {
            segment.push_str("%25");
        } else {
            segment.push(character);
        }
    }
    Ok(segment)
}

/// Convert a local account-relative segment back to its upstream mailbox name.
pub fn remote_mailbox_name(segment: &str, delimiter: Option<&str>) -> Result<String> {
    if segment.is_empty() {
        return Err(Error::InvalidData(
            "mailbox name must not be empty".to_string(),
        ));
    }
    let delimiter = parse_delimiter(delimiter)?;
    if delimiter == Some(NAMESPACE_SEPARATOR) {
        return Ok(segment.to_string());
    }
    let mut remote_name = String::with_capacity(segment.len());
    let mut characters = segment.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            NAMESPACE_SEPARATOR => {
                let delimiter = delimiter.ok_or_else(|| {
                    Error::InvalidData(
                        "flat mailbox namespace must not contain hierarchy separators".to_string(),
                    )
                })?;
                remote_name.push(delimiter);
            }
            '%' => {
                let first = characters.next().ok_or_else(|| {
                    Error::InvalidData("incomplete mailbox escape sequence".to_string())
                })?;
                let second = characters.next().ok_or_else(|| {
                    Error::InvalidData("incomplete mailbox escape sequence".to_string())
                })?;
                match (first, second) {
                    ('2', 'F') => remote_name.push(NAMESPACE_SEPARATOR),
                    ('2', '5') => remote_name.push('%'),
                    _ => {
                        return Err(Error::InvalidData(
                            "invalid mailbox escape sequence".to_string(),
                        ));
                    }
                }
            }
            _ => remote_name.push(character),
        }
    }
    validate_mailbox_name(&remote_name)?;
    Ok(remote_name)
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

fn validate_mailbox_name(remote_name: &str) -> Result<()> {
    if remote_name.trim().is_empty()
        || remote_name
            .chars()
            .any(|character| matches!(character, '\0' | '\r' | '\n'))
    {
        return Err(Error::InvalidData(
            "mailbox name must not be empty or contain control characters".to_string(),
        ));
    }
    Ok(())
}

fn parse_delimiter(delimiter: Option<&str>) -> Result<Option<char>> {
    match delimiter {
        None => Ok(None),
        Some(value) => {
            let mut characters = value.chars();
            match (characters.next(), characters.next()) {
                (Some(character), None) if !matches!(character, '\0' | '\r' | '\n') => {
                    Ok(Some(character))
                }
                _ => Err(Error::InvalidData(
                    "hierarchy delimiter must be a single character".to_string(),
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_scoped_names_do_not_collide() {
        let work = local_mailbox_name("work", "INBOX", None).unwrap();
        let personal = local_mailbox_name("personal", "INBOX", None).unwrap();
        assert_eq!(work, "work/INBOX");
        assert_eq!(personal, "personal/INBOX");
        assert_ne!(work, personal);
        assert_eq!(split_local_mailbox_name(&work).unwrap(), ("work", "INBOX"));
    }

    #[test]
    fn upstream_delimiters_translate_to_local_separators() {
        assert_eq!(
            local_mailbox_name("work", "INBOX.Sub", Some(".")).unwrap(),
            "work/INBOX/Sub"
        );
        assert_eq!(
            local_mailbox_name("work", "INBOX/Sub", Some("/")).unwrap(),
            "work/INBOX/Sub"
        );
        assert_eq!(
            local_mailbox_name("work", "Sent Items", Some(".")).unwrap(),
            "work/Sent Items"
        );
    }

    #[test]
    fn literal_separators_and_percent_are_escaped() {
        let local = local_mailbox_name("work", "A/B", Some(".")).unwrap();
        assert_eq!(local, "work/A%2FB");
        assert_eq!(remote_mailbox_name("A%2FB", Some(".")).unwrap(), "A/B");

        let local = local_mailbox_name("work", "A%B", Some(".")).unwrap();
        assert_eq!(local, "work/A%25B");
        assert_eq!(remote_mailbox_name("A%25B", Some(".")).unwrap(), "A%B");

        let flat = local_mailbox_name("work", "INBOX/Sub", None).unwrap();
        assert_eq!(flat, "work/INBOX%2FSub");
        assert_eq!(
            remote_mailbox_name("INBOX%2FSub", None).unwrap(),
            "INBOX/Sub"
        );
    }

    #[test]
    fn upstream_and_local_names_round_trip() {
        for (remote, delimiter) in [
            ("INBOX", Some(".")),
            ("INBOX.Sub", Some(".")),
            ("A/B", Some(".")),
            ("100% done", Some(".")),
            ("Archive/2026", Some("/")),
            ("Flat/Name", None),
        ] {
            let segment = local_mailbox_segment(remote, delimiter).unwrap();
            assert_eq!(
                remote_mailbox_name(&segment, delimiter).unwrap(),
                remote,
                "{remote} with {delimiter:?}"
            );
        }
    }

    #[test]
    fn invalid_names_are_rejected() {
        assert!(local_mailbox_name("", "INBOX", None).is_err());
        assert!(local_mailbox_name("work/archive", "INBOX", None).is_err());
        assert!(local_mailbox_name("work", "", None).is_err());
        assert!(local_mailbox_name("work", "INBOX", Some("..")).is_err());
        assert!(split_local_mailbox_name("INBOX").is_err());
        assert!(split_local_mailbox_name("work/").is_err());
    }
}
