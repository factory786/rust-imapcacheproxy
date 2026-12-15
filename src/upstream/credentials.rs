//! Credential lookup for upstream accounts.
//!
//! Account records contain only an opaque reference. The secret is supplied at
//! runtime and is never persisted by this crate.

use secrecy::SecretString;

use crate::error::{Error, Result};
use crate::mailbox::AuthReference;

/// Resolves an account's credential reference to a password.
pub trait CredentialProvider: Send + Sync {
    fn password(&self, reference: &AuthReference) -> Result<SecretString>;
}

/// Read passwords from `IMAPCACHEPROXY_PASSWORD_<NORMALIZED_REFERENCE>`.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnvironmentCredentialProvider;

impl CredentialProvider for EnvironmentCredentialProvider {
    fn password(&self, reference: &AuthReference) -> Result<SecretString> {
        let key = environment_key(reference.as_str());
        std::env::var(&key)
            .map(SecretString::from)
            .map_err(|_| Error::Config(format!("credential environment variable {key} is not set")))
    }
}

/// Build the environment variable name for an authentication reference.
///
/// Non-alphanumeric characters become underscores and letters are uppercased,
/// so `work-credentials` maps to
/// `IMAPCACHEPROXY_PASSWORD_WORK_CREDENTIALS`.
pub fn environment_key(reference: &str) -> String {
    let mut key = String::from("IMAPCACHEPROXY_PASSWORD_");
    for character in reference.chars() {
        if character.is_ascii_alphanumeric() {
            key.push(character.to_ascii_uppercase());
        } else {
            key.push('_');
        }
    }
    key
}

#[cfg(test)]
pub(crate) struct StaticCredentialProvider {
    password: SecretString,
}

#[cfg(test)]
impl StaticCredentialProvider {
    pub(crate) fn new(password: impl Into<String>) -> Self {
        Self {
            password: SecretString::from(password.into()),
        }
    }
}

#[cfg(test)]
impl CredentialProvider for StaticCredentialProvider {
    fn password(&self, _reference: &AuthReference) -> Result<SecretString> {
        Ok(self.password.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_key_normalizes_reference() {
        assert_eq!(
            environment_key("work-credentials"),
            "IMAPCACHEPROXY_PASSWORD_WORK_CREDENTIALS"
        );
        assert_eq!(
            environment_key("Personal.Mail"),
            "IMAPCACHEPROXY_PASSWORD_PERSONAL_MAIL"
        );
    }

    #[test]
    fn missing_environment_variable_does_not_leak_secret() {
        let reference = AuthReference::new("missing-credential-test").unwrap();
        let error = EnvironmentCredentialProvider
            .password(&reference)
            .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("IMAPCACHEPROXY_PASSWORD_MISSING_CREDENTIAL_TEST"));
        assert!(!message.to_ascii_lowercase().contains("secret"));
    }

    #[test]
    fn reads_password_from_environment() {
        let reference_name = format!(
            "env-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let reference = AuthReference::new(&reference_name).unwrap();
        let key = environment_key(reference.as_str());
        std::env::set_var(&key, "test-secret");
        let secret = EnvironmentCredentialProvider.password(&reference).unwrap();
        std::env::remove_var(&key);
        use secrecy::ExposeSecret;
        assert_eq!(secret.expose_secret(), "test-secret");
    }
}
