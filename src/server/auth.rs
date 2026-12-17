use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::error::{Error, Result};
use crate::mailbox::AccountId;

/// Verifies local client credentials and returns the accounts they may access.
pub trait LocalAuthenticator: Send + Sync {
    fn authenticate(&self, username: &str, password: &str) -> Option<Vec<AccountId>>;
}

/// In-memory authenticator used by tests and embedders.
#[derive(Debug, Default)]
pub struct StaticAuthenticator {
    users: HashMap<String, (String, Vec<AccountId>)>,
}

impl StaticAuthenticator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_user(
        &mut self,
        username: impl Into<String>,
        password: impl Into<String>,
        accounts: Vec<AccountId>,
    ) -> Result<()> {
        let username = username.into();
        let password = password.into();
        if username.trim().is_empty() {
            return Err(Error::Config(
                "local username must not be empty".to_string(),
            ));
        }
        if password.is_empty() {
            return Err(Error::Config(
                "local password must not be empty".to_string(),
            ));
        }
        self.users.insert(username, (password, accounts));
        Ok(())
    }
}

impl LocalAuthenticator for StaticAuthenticator {
    fn authenticate(&self, username: &str, password: &str) -> Option<Vec<AccountId>> {
        let (expected, accounts) = self.users.get(username)?;
        constant_time_eq(expected.as_bytes(), password.as_bytes()).then(|| accounts.clone())
    }
}

/// Local authenticator configured through environment variables.
///
/// `IMAPCACHEPROXY_LOCAL_USER` defaults to `local`. The password must be
/// supplied through `IMAPCACHEPROXY_LOCAL_PASSWORD`; the server refuses to
/// start without it rather than accepting an empty password.
#[derive(Debug)]
pub struct EnvPasswordAuthenticator {
    username: String,
    password: String,
    accounts: Arc<RwLock<Vec<AccountId>>>,
}

impl EnvPasswordAuthenticator {
    pub fn from_env(username: impl Into<String>, accounts: Vec<AccountId>) -> Result<Self> {
        let username = username.into();
        let password = std::env::var("IMAPCACHEPROXY_LOCAL_PASSWORD").map_err(|_| {
            Error::Config(
                "IMAPCACHEPROXY_LOCAL_PASSWORD is required for the local IMAP listener".to_string(),
            )
        })?;
        if username.trim().is_empty() {
            return Err(Error::Config(
                "IMAPCACHEPROXY_LOCAL_USER must not be empty".to_string(),
            ));
        }
        if password.is_empty() {
            return Err(Error::Config(
                "IMAPCACHEPROXY_LOCAL_PASSWORD must not be empty".to_string(),
            ));
        }
        Self::new(username, password, accounts)
    }

    /// Construct an authenticator without reading environment variables.
    pub fn new(
        username: impl Into<String>,
        password: impl Into<String>,
        accounts: Vec<AccountId>,
    ) -> Result<Self> {
        let username = username.into();
        let password = password.into();
        if username.trim().is_empty() {
            return Err(Error::Config(
                "local username must not be empty".to_string(),
            ));
        }
        if password.is_empty() {
            return Err(Error::Config(
                "local password must not be empty".to_string(),
            ));
        }
        Ok(Self {
            username,
            password,
            accounts: Arc::new(RwLock::new(accounts)),
        })
    }

    /// Replace the account set without restarting the listener.
    pub fn update_accounts(&self, accounts: Vec<AccountId>) {
        let mut current = self
            .accounts
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *current = accounts;
    }
}

impl LocalAuthenticator for EnvPasswordAuthenticator {
    fn authenticate(&self, username: &str, password: &str) -> Option<Vec<AccountId>> {
        if username != self.username {
            return None;
        }
        constant_time_eq(self.password.as_bytes(), password.as_bytes()).then(|| {
            self.accounts
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        })
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_authenticator_returns_only_allowed_accounts() {
        let mut authenticator = StaticAuthenticator::new();
        authenticator
            .add_user("alice", "secret", vec![AccountId::new(1)])
            .unwrap();

        assert_eq!(
            authenticator.authenticate("alice", "secret"),
            Some(vec![AccountId::new(1)])
        );
        assert_eq!(authenticator.authenticate("alice", "wrong"), None);
        assert_eq!(authenticator.authenticate("bob", "secret"), None);
    }

    #[test]
    fn empty_credentials_are_rejected() {
        let mut authenticator = StaticAuthenticator::new();
        assert!(authenticator.add_user("", "secret", Vec::new()).is_err());
        assert!(authenticator.add_user("alice", "", Vec::new()).is_err());
    }
}
