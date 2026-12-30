mod accounts_file;
mod file;
mod policy;
mod policy_edit;
mod settings;

pub use accounts_file::load_accounts_file;
pub use file::load_config_file;
pub(crate) use file::load_config_file_with_paths;
pub use policy::{EffectiveMailboxPolicy, PolicyRegistry};
pub use policy_edit::{
    set_mailbox_policy, unset_mailbox_policy, validate_policy_file, MailboxPolicyEdit,
};
pub use settings::{
    AccountConfig, AccountLifecycle, AccountRetentionConfig, AuthPromptMode, Config,
    GlobalSyncPolicyConfig, LocalDestinationMovePolicy, MailboxPolicyConfig, RetentionConfig,
    SecurityMode, SmtpConfig, SyncPolicyConfig, SyncToken, UpstreamConfig,
    DEFAULT_DOWNLOAD_WINDOW_DAYS, DEFAULT_HEADER_WINDOW_DAYS, DEFAULT_INTERACTIVE_MAX_WAIT_SECONDS,
    DEFAULT_INTERACTIVE_RESERVE_CONNECTIONS, DEFAULT_MAX_CONCURRENT_FETCHES,
    DEFAULT_MAX_FETCH_BYTES, DEFAULT_RPC_MAX_FRAME_BYTES, DEFAULT_SMTP_MAX_ATTEMPTS,
    DEFAULT_SMTP_PORT, DEFAULT_SMTP_RETRY_SECONDS, DEFAULT_SYNC_MAX_LITERAL_BYTES,
};
