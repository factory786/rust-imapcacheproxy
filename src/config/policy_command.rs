//! Typed policy option names used by the command-line policy editor.

use std::fmt;

use crate::error::{Error, Result};

use super::settings::{AccountConfig, MailboxPolicyConfig};

/// One policy field that `policy set` and `policy unset` can address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyOption {
    ConnectionLimit,
    InteractiveReserveConnections,
    HeadersRecentDays,
    DownloadRecentDays,
    DownloadOnDemand,
    InteractivePriority,
    InteractiveMaxWaitSeconds,
    InteractiveMaxBytes,
    ContentRetentionDays,
    StorageLimitBytes,
    SecretMemoryTtlSeconds,
}

impl PolicyOption {
    pub fn parse(input: &str) -> Result<Self> {
        let normalized = input.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "connection_limit" => Ok(Self::ConnectionLimit),
            "interactive_reserve_connections" => Ok(Self::InteractiveReserveConnections),
            "headers_recent_days" => Ok(Self::HeadersRecentDays),
            "download_recent_days" => Ok(Self::DownloadRecentDays),
            "download_on_demand" => Ok(Self::DownloadOnDemand),
            "interactive_priority" => Ok(Self::InteractivePriority),
            "interactive_max_wait_seconds" => Ok(Self::InteractiveMaxWaitSeconds),
            "interactive_max_bytes" => Ok(Self::InteractiveMaxBytes),
            "content_retention_days" => Ok(Self::ContentRetentionDays),
            "storage_limit_bytes" => Ok(Self::StorageLimitBytes),
            "secret_memory_ttl_seconds" | "secret_ttl" | "secret_ttl_seconds" | "ttl" | "sttl" => {
                Ok(Self::SecretMemoryTtlSeconds)
            }
            _ => Err(Error::Config(format!(
                "unknown policy option {input}; expected connection-limit, \
                 interactive-reserve-connections, headers-recent-days, \
                 download-recent-days, download-on-demand, interactive-priority, \
                 interactive-max-wait-seconds, interactive-max-bytes, \
                 content-retention-days, storage-limit-bytes, or secret-ttl"
            ))),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ConnectionLimit => "connection-limit",
            Self::InteractiveReserveConnections => "interactive-reserve-connections",
            Self::HeadersRecentDays => "headers-recent-days",
            Self::DownloadRecentDays => "download-recent-days",
            Self::DownloadOnDemand => "download-on-demand",
            Self::InteractivePriority => "interactive-priority",
            Self::InteractiveMaxWaitSeconds => "interactive-max-wait-seconds",
            Self::InteractiveMaxBytes => "interactive-max-bytes",
            Self::ContentRetentionDays => "content-retention-days",
            Self::StorageLimitBytes => "storage-limit-bytes",
            Self::SecretMemoryTtlSeconds => "secret-ttl",
        }
    }

    pub fn config_key(self) -> &'static str {
        match self {
            Self::ConnectionLimit => "connection_limit",
            Self::InteractiveReserveConnections => "interactive_reserve_connections",
            Self::HeadersRecentDays => "headers_recent_days",
            Self::DownloadRecentDays => "download_recent_days",
            Self::DownloadOnDemand => "download_on_demand",
            Self::InteractivePriority => "interactive_priority",
            Self::InteractiveMaxWaitSeconds => "interactive_max_wait_seconds",
            Self::InteractiveMaxBytes => "interactive_max_bytes",
            Self::ContentRetentionDays => "content_retention_days",
            Self::StorageLimitBytes => "storage_limit_bytes",
            Self::SecretMemoryTtlSeconds => "secret_memory_ttl_seconds",
        }
    }

    pub fn parse_value(self, input: &str) -> Result<PolicyValue> {
        let input = input.trim();
        if input.is_empty() {
            return Err(Error::Config(format!(
                "policy option {} requires a value",
                self.name()
            )));
        }
        match self {
            Self::ConnectionLimit | Self::InteractiveReserveConnections => input
                .parse::<u16>()
                .map(PolicyValue::U16)
                .map_err(|_| self.invalid_value(input, "an integer from 0 to 65535")),
            Self::DownloadOnDemand | Self::InteractivePriority => parse_bool(input)
                .map(PolicyValue::Bool)
                .ok_or_else(|| self.invalid_value(input, "true or false")),
            Self::HeadersRecentDays
            | Self::DownloadRecentDays
            | Self::InteractiveMaxWaitSeconds
            | Self::InteractiveMaxBytes
            | Self::ContentRetentionDays
            | Self::StorageLimitBytes
            | Self::SecretMemoryTtlSeconds => input
                .parse::<u64>()
                .map(PolicyValue::U64)
                .map_err(|_| self.invalid_value(input, "a non-negative integer")),
        }
    }

    fn invalid_value(self, input: &str, expected: &str) -> Error {
        Error::Config(format!(
            "invalid value {input} for policy option {}; expected {expected}",
            self.name()
        ))
    }

    pub fn allowed_for_global(self) -> bool {
        !matches!(self, Self::ConnectionLimit)
    }

    pub fn allowed_for_account(self) -> bool {
        !matches!(self, Self::StorageLimitBytes | Self::SecretMemoryTtlSeconds)
    }

    pub fn allowed_for_mailbox(self) -> bool {
        !matches!(
            self,
            Self::ConnectionLimit
                | Self::InteractiveReserveConnections
                | Self::SecretMemoryTtlSeconds
        )
    }

    /// Configuration-file key and whether it belongs under `[sync_policy]`.
    pub fn global_config_key(self) -> Option<(&'static str, bool)> {
        if !self.allowed_for_global() {
            return None;
        }
        Some((
            self.config_key(),
            !matches!(
                self,
                Self::ContentRetentionDays | Self::StorageLimitBytes | Self::SecretMemoryTtlSeconds
            ),
        ))
    }
}

/// Scope selected by `policy show` positional arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyShowTarget {
    All,
    Account(String),
    Mailbox {
        account: String,
        mailbox: String,
    },
    Option {
        account: String,
        mailbox: String,
        option: PolicyOption,
    },
}

/// Parse `policy show [ACCOUNT [MAILBOX [OPTION]]]`.
pub fn parse_show_arguments(arguments: &[String]) -> Result<PolicyShowTarget> {
    match arguments {
        [] => Ok(PolicyShowTarget::All),
        [account] => Ok(PolicyShowTarget::Account(account.clone())),
        [account, mailbox] => Ok(PolicyShowTarget::Mailbox {
            account: account.clone(),
            mailbox: mailbox.clone(),
        }),
        [account, mailbox, option] => Ok(PolicyShowTarget::Option {
            account: account.clone(),
            mailbox: mailbox.clone(),
            option: PolicyOption::parse(option)?,
        }),
        _ => Err(Error::Config(
            "policy show accepts at most ACCOUNT MAILBOX OPTION".to_string(),
        )),
    }
}

/// A typed value for one policy option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyValue {
    U16(u16),
    U64(u64),
    Bool(bool),
}

impl PolicyValue {
    pub fn as_u16(self) -> Result<u16> {
        match self {
            Self::U16(value) => Ok(value),
            _ => Err(Error::Config("policy value is not a u16".to_string())),
        }
    }

    pub fn as_u64(self) -> Result<u64> {
        match self {
            Self::U64(value) => Ok(value),
            _ => Err(Error::Config("policy value is not a u64".to_string())),
        }
    }

    pub fn as_bool(self) -> Result<bool> {
        match self {
            Self::Bool(value) => Ok(value),
            _ => Err(Error::Config("policy value is not a boolean".to_string())),
        }
    }
}

impl fmt::Display for PolicyValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::U16(value) => value.fmt(formatter),
            Self::U64(value) => value.fmt(formatter),
            Self::Bool(value) => value.fmt(formatter),
        }
    }
}

/// Scope addressed by one policy command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyTarget {
    Global,
    Account { account: String },
    Mailbox { account: String, mailbox: String },
}

/// Parse the positional arguments of `policy set`.
///
/// `-g OPTION VALUE`, `ACCOUNT -a OPTION VALUE`, or
/// `ACCOUNT MAILBOX OPTION VALUE`.
pub fn parse_set_arguments(
    global: bool,
    all_mailboxes: bool,
    arguments: &[String],
) -> Result<(PolicyTarget, PolicyOption, PolicyValue)> {
    let (target, option, value) = match (global, all_mailboxes) {
        (true, true) => {
            return Err(Error::Config(
                "-g and -a cannot be used together".to_string(),
            ))
        }
        (true, false) => {
            require_argument_count(arguments, 2, "-g OPTION VALUE")?;
            (PolicyTarget::Global, &arguments[0], &arguments[1])
        }
        (false, true) => {
            require_argument_count(arguments, 3, "ACCOUNT -a OPTION VALUE")?;
            (
                PolicyTarget::Account {
                    account: arguments[0].clone(),
                },
                &arguments[1],
                &arguments[2],
            )
        }
        (false, false) => {
            require_argument_count(arguments, 4, "ACCOUNT MAILBOX OPTION VALUE")?;
            (
                PolicyTarget::Mailbox {
                    account: arguments[0].clone(),
                    mailbox: arguments[1].clone(),
                },
                &arguments[2],
                &arguments[3],
            )
        }
    };
    let option = PolicyOption::parse(option)?;
    ensure_allowed(&target, option)?;
    let value = option.parse_value(value)?;
    Ok((target, option, value))
}

/// Parse the positional arguments of `policy unset`.
///
/// `-g OPTION`, `ACCOUNT -a OPTION`, or `ACCOUNT MAILBOX OPTION`.
pub fn parse_unset_arguments(
    global: bool,
    all_mailboxes: bool,
    arguments: &[String],
) -> Result<(PolicyTarget, PolicyOption)> {
    let (target, option) = match (global, all_mailboxes) {
        (true, true) => {
            return Err(Error::Config(
                "-g and -a cannot be used together".to_string(),
            ))
        }
        (true, false) => {
            require_argument_count(arguments, 1, "-g OPTION")?;
            (PolicyTarget::Global, &arguments[0])
        }
        (false, true) => {
            require_argument_count(arguments, 2, "ACCOUNT -a OPTION")?;
            (
                PolicyTarget::Account {
                    account: arguments[0].clone(),
                },
                &arguments[1],
            )
        }
        (false, false) => {
            require_argument_count(arguments, 3, "ACCOUNT MAILBOX OPTION")?;
            (
                PolicyTarget::Mailbox {
                    account: arguments[0].clone(),
                    mailbox: arguments[1].clone(),
                },
                &arguments[2],
            )
        }
    };
    let option = PolicyOption::parse(option)?;
    ensure_allowed(&target, option)?;
    Ok((target, option))
}

fn require_argument_count(arguments: &[String], expected: usize, usage: &str) -> Result<()> {
    if arguments.len() != expected {
        return Err(Error::Config(format!(
            "expected `policy {}` but received {} argument(s)",
            usage,
            arguments.len()
        )));
    }
    Ok(())
}

fn ensure_allowed(target: &PolicyTarget, option: PolicyOption) -> Result<()> {
    let allowed = match target {
        PolicyTarget::Global => option.allowed_for_global(),
        PolicyTarget::Account { .. } => option.allowed_for_account(),
        PolicyTarget::Mailbox { .. } => option.allowed_for_mailbox(),
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::Config(format!(
            "policy option {} is not valid at {} scope",
            option.name(),
            target.scope_name()
        )))
    }
}

impl PolicyTarget {
    pub fn scope_name(&self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Account { .. } => "account",
            Self::Mailbox { .. } => "mailbox",
        }
    }
}

/// Apply one typed option to an account policy.
pub fn apply_to_account(
    account: &mut AccountConfig,
    option: PolicyOption,
    value: PolicyValue,
) -> Result<()> {
    if !option.allowed_for_account() {
        return Err(Error::Config(format!(
            "policy option {} is not valid at account scope",
            option.name()
        )));
    }
    match option {
        PolicyOption::ConnectionLimit => account.connection_limit = value.as_u16()?,
        PolicyOption::InteractiveReserveConnections => {
            account.sync_policy.interactive_reserve_connections = Some(value.as_u16()?)
        }
        PolicyOption::HeadersRecentDays => {
            account.sync_policy.headers_recent_days = Some(value.as_u64()?)
        }
        PolicyOption::DownloadRecentDays => {
            account.sync_policy.download_recent_days = Some(value.as_u64()?)
        }
        PolicyOption::DownloadOnDemand => {
            account.sync_policy.download_on_demand = Some(value.as_bool()?)
        }
        PolicyOption::InteractivePriority => {
            account.sync_policy.interactive_priority = Some(value.as_bool()?)
        }
        PolicyOption::InteractiveMaxWaitSeconds => {
            account.sync_policy.interactive_max_wait_seconds = Some(value.as_u64()?)
        }
        PolicyOption::InteractiveMaxBytes => {
            account.sync_policy.interactive_max_bytes = Some(value.as_u64()?)
        }
        PolicyOption::ContentRetentionDays => {
            account.retention.content_retention_days = Some(value.as_u64()?)
        }
        PolicyOption::StorageLimitBytes | PolicyOption::SecretMemoryTtlSeconds => {
            unreachable!("rejected above")
        }
    }
    Ok(())
}

/// Remove one account override so the field inherits from global policy.
pub fn unset_from_account(account: &mut AccountConfig, option: PolicyOption) -> Result<()> {
    if !option.allowed_for_account() {
        return Err(Error::Config(format!(
            "policy option {} is not valid at account scope",
            option.name()
        )));
    }
    match option {
        PolicyOption::ConnectionLimit => account.connection_limit = 1,
        PolicyOption::InteractiveReserveConnections => {
            account.sync_policy.interactive_reserve_connections = None
        }
        PolicyOption::HeadersRecentDays => account.sync_policy.headers_recent_days = None,
        PolicyOption::DownloadRecentDays => account.sync_policy.download_recent_days = None,
        PolicyOption::DownloadOnDemand => account.sync_policy.download_on_demand = None,
        PolicyOption::InteractivePriority => account.sync_policy.interactive_priority = None,
        PolicyOption::InteractiveMaxWaitSeconds => {
            account.sync_policy.interactive_max_wait_seconds = None
        }
        PolicyOption::InteractiveMaxBytes => account.sync_policy.interactive_max_bytes = None,
        PolicyOption::ContentRetentionDays => account.retention.content_retention_days = None,
        PolicyOption::StorageLimitBytes | PolicyOption::SecretMemoryTtlSeconds => {
            unreachable!("rejected above")
        }
    }
    Ok(())
}

/// Apply one typed option to a mailbox override.
pub fn apply_to_mailbox(
    mailbox: &mut MailboxPolicyConfig,
    option: PolicyOption,
    value: PolicyValue,
) -> Result<()> {
    if !option.allowed_for_mailbox() {
        return Err(Error::Config(format!(
            "policy option {} is not valid at mailbox scope",
            option.name()
        )));
    }
    match option {
        PolicyOption::HeadersRecentDays => mailbox.headers_recent_days = Some(value.as_u64()?),
        PolicyOption::DownloadRecentDays => mailbox.download_recent_days = Some(value.as_u64()?),
        PolicyOption::DownloadOnDemand => mailbox.download_on_demand = Some(value.as_bool()?),
        PolicyOption::InteractivePriority => mailbox.interactive_priority = Some(value.as_bool()?),
        PolicyOption::InteractiveMaxWaitSeconds => {
            mailbox.interactive_max_wait_seconds = Some(value.as_u64()?)
        }
        PolicyOption::InteractiveMaxBytes => mailbox.interactive_max_bytes = Some(value.as_u64()?),
        PolicyOption::ContentRetentionDays => {
            mailbox.content_retention_days = Some(value.as_u64()?)
        }
        PolicyOption::StorageLimitBytes => mailbox.storage_limit_bytes = Some(value.as_u64()?),
        PolicyOption::ConnectionLimit
        | PolicyOption::InteractiveReserveConnections
        | PolicyOption::SecretMemoryTtlSeconds => unreachable!("rejected above"),
    }
    Ok(())
}

/// Remove one mailbox override. Returns whether the mailbox override is now empty.
pub fn unset_from_mailbox(mailbox: &mut MailboxPolicyConfig, option: PolicyOption) -> Result<bool> {
    if !option.allowed_for_mailbox() {
        return Err(Error::Config(format!(
            "policy option {} is not valid at mailbox scope",
            option.name()
        )));
    }
    match option {
        PolicyOption::HeadersRecentDays => mailbox.headers_recent_days = None,
        PolicyOption::DownloadRecentDays => mailbox.download_recent_days = None,
        PolicyOption::DownloadOnDemand => mailbox.download_on_demand = None,
        PolicyOption::InteractivePriority => mailbox.interactive_priority = None,
        PolicyOption::InteractiveMaxWaitSeconds => mailbox.interactive_max_wait_seconds = None,
        PolicyOption::InteractiveMaxBytes => mailbox.interactive_max_bytes = None,
        PolicyOption::ContentRetentionDays => mailbox.content_retention_days = None,
        PolicyOption::StorageLimitBytes => mailbox.storage_limit_bytes = None,
        PolicyOption::ConnectionLimit
        | PolicyOption::InteractiveReserveConnections
        | PolicyOption::SecretMemoryTtlSeconds => unreachable!("rejected above"),
    }
    Ok(mailbox_is_empty(mailbox))
}

fn mailbox_is_empty(mailbox: &MailboxPolicyConfig) -> bool {
    mailbox.headers_recent_days.is_none()
        && mailbox.download_recent_days.is_none()
        && mailbox.download_on_demand.is_none()
        && mailbox.interactive_priority.is_none()
        && mailbox.interactive_max_wait_seconds.is_none()
        && mailbox.interactive_max_bytes.is_none()
        && mailbox.content_retention_days.is_none()
        && mailbox.storage_limit_bytes.is_none()
}

fn parse_bool(input: &str) -> Option<bool> {
    match input.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn parses_all_three_set_scopes() {
        let (target, option, value) =
            parse_set_arguments(true, false, &args(&["headers_recent_days", "30"])).unwrap();
        assert_eq!(target, PolicyTarget::Global);
        assert_eq!(option, PolicyOption::HeadersRecentDays);
        assert_eq!(value, PolicyValue::U64(30));

        let (target, option, value) =
            parse_set_arguments(false, true, &args(&["work", "download-on-demand", "no"])).unwrap();
        assert_eq!(
            target,
            PolicyTarget::Account {
                account: "work".to_string()
            }
        );
        assert_eq!(option, PolicyOption::DownloadOnDemand);
        assert_eq!(value, PolicyValue::Bool(false));

        let (target, option, value) = parse_set_arguments(
            false,
            false,
            &args(&["work", "INBOX/Archive", "storage_limit_bytes", "4096"]),
        )
        .unwrap();
        assert_eq!(
            target,
            PolicyTarget::Mailbox {
                account: "work".to_string(),
                mailbox: "INBOX/Archive".to_string()
            }
        );
        assert_eq!(option, PolicyOption::StorageLimitBytes);
        assert_eq!(value, PolicyValue::U64(4096));
    }

    #[test]
    fn parses_policy_show_scopes() {
        assert_eq!(parse_show_arguments(&[]).unwrap(), PolicyShowTarget::All);
        assert_eq!(
            parse_show_arguments(&args(&["work"])).unwrap(),
            PolicyShowTarget::Account("work".to_string())
        );
        assert_eq!(
            parse_show_arguments(&args(&["work", "INBOX"])).unwrap(),
            PolicyShowTarget::Mailbox {
                account: "work".to_string(),
                mailbox: "INBOX".to_string(),
            }
        );
        assert_eq!(
            parse_show_arguments(&args(&["work", "INBOX", "headers-recent-days"])).unwrap(),
            PolicyShowTarget::Option {
                account: "work".to_string(),
                mailbox: "INBOX".to_string(),
                option: PolicyOption::HeadersRecentDays,
            }
        );
        assert!(parse_show_arguments(&args(&["work", "INBOX", "unknown"])).is_err());
        assert!(
            parse_show_arguments(&args(&["work", "INBOX", "headers-recent-days", "x"])).is_err()
        );
    }

    #[test]
    fn parses_secret_ttl_aliases_at_global_scope_only() {
        for alias in [
            "secret-ttl",
            "secret_ttl",
            "sttl",
            "ttl",
            "secret_memory_ttl_seconds",
            "secret-memory-ttl-seconds",
        ] {
            let (target, option, value) =
                parse_set_arguments(true, false, &args(&[alias, "3600"])).unwrap();
            assert_eq!(target, PolicyTarget::Global);
            assert_eq!(option, PolicyOption::SecretMemoryTtlSeconds);
            assert_eq!(value, PolicyValue::U64(3600));
        }
        assert_eq!(
            PolicyOption::SecretMemoryTtlSeconds.global_config_key(),
            Some(("secret_memory_ttl_seconds", false))
        );
        assert_eq!(
            PolicyOption::HeadersRecentDays.name(),
            "headers-recent-days"
        );
        assert_eq!(
            PolicyOption::HeadersRecentDays.global_config_key(),
            Some(("headers_recent_days", true))
        );
        let error =
            parse_set_arguments(false, true, &args(&["work", "secret-ttl", "60"])).unwrap_err();
        assert!(error.to_string().contains("not valid at account scope"));
    }

    #[test]
    fn rejects_scope_mismatches() {
        let error =
            parse_set_arguments(true, false, &args(&["connection_limit", "2"])).unwrap_err();
        assert!(error.to_string().contains("not valid at global scope"));

        let error = parse_set_arguments(false, true, &args(&["work", "storage_limit_bytes", "2"]))
            .unwrap_err();
        assert!(error.to_string().contains("not valid at account scope"));

        let error = parse_set_arguments(
            false,
            false,
            &args(&["work", "INBOX", "connection_limit", "2"]),
        )
        .unwrap_err();
        assert!(error.to_string().contains("not valid at mailbox scope"));
    }

    #[test]
    fn rejects_wrong_argument_counts() {
        let error = parse_set_arguments(true, false, &args(&["headers_recent_days"])).unwrap_err();
        assert!(error.to_string().contains("-g OPTION VALUE"));
    }

    #[test]
    fn applies_and_unsets_account_options() {
        let mut account = AccountConfig {
            connection_limit: 1,
            ..AccountConfig::default()
        };
        apply_to_account(
            &mut account,
            PolicyOption::ConnectionLimit,
            PolicyValue::U16(4),
        )
        .unwrap();
        apply_to_account(
            &mut account,
            PolicyOption::DownloadRecentDays,
            PolicyValue::U64(14),
        )
        .unwrap();
        assert_eq!(account.connection_limit, 4);
        assert_eq!(account.sync_policy.download_recent_days, Some(14));

        unset_from_account(&mut account, PolicyOption::ConnectionLimit).unwrap();
        unset_from_account(&mut account, PolicyOption::DownloadRecentDays).unwrap();
        assert_eq!(account.connection_limit, 1);
        assert_eq!(account.sync_policy.download_recent_days, None);
    }

    #[test]
    fn removes_empty_mailbox_override() {
        let mut mailbox = MailboxPolicyConfig {
            name: "INBOX".to_string(),
            ..MailboxPolicyConfig::default()
        };
        apply_to_mailbox(
            &mut mailbox,
            PolicyOption::ContentRetentionDays,
            PolicyValue::U64(90),
        )
        .unwrap();
        assert_eq!(mailbox.content_retention_days, Some(90));
        assert!(unset_from_mailbox(&mut mailbox, PolicyOption::ContentRetentionDays).unwrap());
    }
}
