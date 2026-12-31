mod accounts_file;
mod config_command;
mod config_edit;
mod file;
mod policy;
mod policy_command;
mod policy_edit;
mod settings;

pub use accounts_file::load_accounts_file;
pub use config_command::{ConfigOption, ConfigValue};
pub use config_edit::{set_global_config, unset_global_config};
pub use file::load_config_file;
pub(crate) use file::load_config_file_with_paths;
pub use policy::{EffectiveMailboxPolicy, PolicyRegistry};
pub use policy_command::{
    apply_to_account, apply_to_mailbox, parse_set_arguments, parse_show_arguments,
    parse_unset_arguments, unset_from_account, unset_from_mailbox, PolicyOption, PolicyShowTarget,
    PolicyTarget, PolicyValue,
};
pub use policy_edit::{
    set_global_policy, set_mailbox_policy, unset_global_policy, unset_mailbox_policy,
    validate_policy_file, MailboxPolicyEdit,
};
pub use settings::{normalize_smtp_address, parse_smtp_mailbox, validate_smtp_identities};
pub use settings::{
    AccountConfig, AccountLifecycle, AccountRetentionConfig, AuthPromptMode, Config,
    GlobalSyncPolicyConfig, LocalDestinationMovePolicy, MailboxPolicyConfig, RetentionConfig,
    SecurityMode, SmtpConfig, SmtpFallbackConfig, SmtpListenerConfig, SyncPolicyConfig, SyncToken,
    UpstreamConfig, DEFAULT_DOWNLOAD_WINDOW_DAYS, DEFAULT_HEADER_WINDOW_DAYS,
    DEFAULT_INTERACTIVE_MAX_WAIT_SECONDS, DEFAULT_INTERACTIVE_RESERVE_CONNECTIONS,
    DEFAULT_MAX_CONCURRENT_FETCHES, DEFAULT_MAX_FETCH_BYTES, DEFAULT_RPC_MAX_FRAME_BYTES,
    DEFAULT_SMTP_LISTENER_MAX_MESSAGE_BYTES, DEFAULT_SMTP_LISTENER_MAX_RECIPIENTS,
    DEFAULT_SMTP_LISTENER_RATE_LIMIT, DEFAULT_SMTP_MAX_ATTEMPTS, DEFAULT_SMTP_PORT,
    DEFAULT_SMTP_RETRY_SECONDS, DEFAULT_SYNC_MAX_LITERAL_BYTES,
};
