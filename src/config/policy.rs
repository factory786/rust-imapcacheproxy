//! Effective per-mailbox download and retention policy.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::error::{Error, Result};
use crate::mailbox::AccountId;

use super::settings::{AccountConfig, LocalDestinationMovePolicy};

/// Default proactive body-download window.
pub const DEFAULT_DOWNLOAD_WINDOW_DAYS: u64 = 90;

/// Effective policy applied to one mailbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveMailboxPolicy {
    /// Proactive complete-body window. `None` means all messages.
    pub download_window: Option<Duration>,
    /// Whether a cache miss may fetch content from upstream.
    pub download_on_demand: bool,
    /// Age-based content retention. `None` disables retention.
    pub content_retention: Option<Duration>,
    /// Per-mailbox complete-content byte limit. `None` disables it.
    pub storage_limit_bytes: Option<u64>,
    /// Policy for moving messages to a local-only mailbox.
    pub local_move_policy: LocalDestinationMovePolicy,
}

impl Default for EffectiveMailboxPolicy {
    fn default() -> Self {
        Self {
            download_window: Some(Duration::from_secs(
                DEFAULT_DOWNLOAD_WINDOW_DAYS.saturating_mul(86_400),
            )),
            download_on_demand: true,
            content_retention: None,
            storage_limit_bytes: None,
            local_move_policy: LocalDestinationMovePolicy::Reject,
        }
    }
}

impl EffectiveMailboxPolicy {
    pub fn should_download_proactively(&self, internal_date: Option<i64>, now: i64) -> bool {
        let Some(window) = self.download_window else {
            return true;
        };
        internal_date
            .map(|date| date >= now.saturating_sub(window.as_secs() as i64))
            .unwrap_or(true)
    }

    pub fn download_window_days(&self) -> Option<u64> {
        self.download_window.map(|window| window.as_secs() / 86_400)
    }

    pub fn content_retention_days(&self) -> Option<u64> {
        self.content_retention
            .map(|retention| retention.as_secs() / 86_400)
    }
}

/// Resolved policies for configured accounts and mailbox overrides.
#[derive(Debug, Clone, Default)]
pub struct PolicyRegistry {
    global_retention: Option<Duration>,
    accounts: HashMap<AccountId, EffectiveMailboxPolicy>,
    mailboxes: HashMap<(AccountId, String), EffectiveMailboxPolicy>,
}

impl PolicyRegistry {
    /// Build a registry from account configuration and persisted account IDs.
    ///
    /// Config entries without a matching persisted account are skipped.
    pub fn from_account_configs(
        accounts: &[AccountConfig],
        account_ids: &[(String, AccountId)],
        global_retention: Option<Duration>,
    ) -> Result<Self> {
        let ids: HashMap<&str, AccountId> = account_ids
            .iter()
            .map(|(name, id)| (name.as_str(), *id))
            .collect();
        let mut registry = Self {
            global_retention,
            ..Self::default()
        };

        for account in accounts {
            let Some(account_id) = ids.get(account.name.as_str()).copied() else {
                continue;
            };
            let account_policy = effective_account_policy(account, global_retention);
            registry.accounts.insert(account_id, account_policy);

            let mut seen = HashSet::new();
            for mailbox in &account.mailbox_policies {
                let key = normalize_mailbox_name(&mailbox.name);
                if !seen.insert(key.clone()) {
                    return Err(Error::Config(format!(
                        "duplicate mailbox policy for {} in account {}",
                        mailbox.name, account.name
                    )));
                }
                let policy = effective_mailbox_policy(account_policy, mailbox);
                registry.mailboxes.insert((account_id, key), policy);
            }
        }
        Ok(registry)
    }

    pub fn policy_for(&self, account: AccountId, mailbox: &str) -> EffectiveMailboxPolicy {
        let key = (account, normalize_mailbox_name(mailbox));
        self.mailboxes
            .get(&key)
            .copied()
            .or_else(|| self.accounts.get(&account).copied())
            .unwrap_or_else(|| self.base_policy())
    }

    pub fn account_policy(&self, account: AccountId) -> EffectiveMailboxPolicy {
        self.accounts
            .get(&account)
            .copied()
            .unwrap_or_else(|| self.base_policy())
    }

    pub fn configured_mailboxes(
        &self,
        account: AccountId,
    ) -> Vec<(String, EffectiveMailboxPolicy)> {
        let mut policies: Vec<(String, EffectiveMailboxPolicy)> = self
            .mailboxes
            .iter()
            .filter(|((id, _), _)| *id == account)
            .map(|((_, name), policy)| (name.clone(), *policy))
            .collect();
        policies.sort_by(|left, right| left.0.cmp(&right.0));
        policies
    }

    pub fn has_limits(&self) -> bool {
        self.global_retention.is_some()
            || self
                .accounts
                .values()
                .chain(self.mailboxes.values())
                .any(|policy| {
                    policy.content_retention.is_some() || policy.storage_limit_bytes.is_some()
                })
    }

    pub fn global_policy(&self) -> EffectiveMailboxPolicy {
        self.base_policy()
    }

    fn base_policy(&self) -> EffectiveMailboxPolicy {
        EffectiveMailboxPolicy {
            content_retention: self.global_retention,
            ..EffectiveMailboxPolicy::default()
        }
    }
}

fn effective_account_policy(
    account: &AccountConfig,
    global_retention: Option<Duration>,
) -> EffectiveMailboxPolicy {
    let download_window = match account.sync_policy.download_recent_days {
        Some(0) => None,
        Some(days) => Some(Duration::from_secs(days.saturating_mul(86_400))),
        None => Some(Duration::from_secs(
            DEFAULT_DOWNLOAD_WINDOW_DAYS.saturating_mul(86_400),
        )),
    };
    let content_retention = match account.retention.content_retention_days {
        Some(0) => None,
        Some(days) => Some(Duration::from_secs(days.saturating_mul(86_400))),
        None => global_retention,
    };
    EffectiveMailboxPolicy {
        download_window,
        download_on_demand: account.sync_policy.download_on_demand,
        content_retention,
        storage_limit_bytes: None,
        local_move_policy: account.local_move_policy,
    }
}

fn effective_mailbox_policy(
    account: EffectiveMailboxPolicy,
    mailbox: &super::settings::MailboxPolicyConfig,
) -> EffectiveMailboxPolicy {
    let download_window = match mailbox.download_recent_days {
        Some(0) => None,
        Some(days) => Some(Duration::from_secs(days.saturating_mul(86_400))),
        None => account.download_window,
    };
    let content_retention = match mailbox.content_retention_days {
        Some(0) => None,
        Some(days) => Some(Duration::from_secs(days.saturating_mul(86_400))),
        None => account.content_retention,
    };
    EffectiveMailboxPolicy {
        download_window,
        download_on_demand: mailbox
            .download_on_demand
            .unwrap_or(account.download_on_demand),
        content_retention,
        storage_limit_bytes: mailbox.storage_limit_bytes.filter(|limit| *limit > 0),
        local_move_policy: account.local_move_policy,
    }
}

fn normalize_mailbox_name(name: &str) -> String {
    if name.eq_ignore_ascii_case("INBOX") {
        "INBOX".to_string()
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{SecurityMode, SyncPolicyConfig, UpstreamConfig};

    fn account(name: &str) -> AccountConfig {
        AccountConfig {
            name: name.to_string(),
            upstream: UpstreamConfig {
                host: "imap.example.test".to_string(),
                port: 993,
                security: SecurityMode::Tls,
                username: "alice".to_string(),
            },
            auth_reference: "WORK_PASSWORD".to_string(),
            ..AccountConfig::default()
        }
    }

    #[test]
    fn mailbox_overrides_inherit_and_disable_retention() {
        let mut account = account("work");
        account.sync_policy = SyncPolicyConfig {
            download_recent_days: Some(30),
            download_on_demand: true,
        };
        account.retention.content_retention_days = Some(90);
        account.mailbox_policies = vec![crate::config::MailboxPolicyConfig {
            name: "Archive".to_string(),
            download_recent_days: Some(365),
            download_on_demand: Some(false),
            content_retention_days: Some(0),
            storage_limit_bytes: None,
        }];
        let registry = PolicyRegistry::from_account_configs(
            &[account],
            &[("work".to_string(), AccountId::new(1))],
            Some(Duration::from_secs(30 * 86_400)),
        )
        .unwrap();

        let inbox = registry.policy_for(AccountId::new(1), "inbox");
        assert_eq!(
            inbox.download_window,
            Some(Duration::from_secs(30 * 86_400))
        );
        assert!(inbox.download_on_demand);
        assert_eq!(
            inbox.content_retention,
            Some(Duration::from_secs(90 * 86_400))
        );

        let archive = registry.policy_for(AccountId::new(1), "Archive");
        assert_eq!(
            archive.download_window,
            Some(Duration::from_secs(365 * 86_400))
        );
        assert!(!archive.download_on_demand);
        assert_eq!(archive.content_retention, None);
    }

    #[test]
    fn zero_download_window_means_all_messages() {
        let mut account = account("work");
        account.sync_policy.download_recent_days = Some(0);
        let registry = PolicyRegistry::from_account_configs(
            &[account],
            &[("work".to_string(), AccountId::new(1))],
            None,
        )
        .unwrap();
        let policy = registry.policy_for(AccountId::new(1), "INBOX");
        assert_eq!(policy.download_window, None);
        assert!(policy.should_download_proactively(Some(1), 1_000_000));
    }

    #[test]
    fn duplicate_mailbox_overrides_are_rejected() {
        let mut account = account("work");
        account.mailbox_policies = vec![
            crate::config::MailboxPolicyConfig {
                name: "INBOX".to_string(),
                ..Default::default()
            },
            crate::config::MailboxPolicyConfig {
                name: "inbox".to_string(),
                ..Default::default()
            },
        ];
        assert!(PolicyRegistry::from_account_configs(
            &[account],
            &[("work".to_string(), AccountId::new(1))],
            None,
        )
        .is_err());
    }
}
