//! Operator GUI frontends for account and authentication management.

mod native;
mod operator;
mod web;

use anyhow::{bail, Result};

use crate::cli::{AuthPromptArgs, GuiArgs};

pub use operator::{
    AddAccountRequest, AuthRow, Operator, RevokeRequest, Snapshot, StartAuthRequest,
};

/// Which GUI view to open first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuiPage {
    Accounts,
    Auth,
}

impl GuiPage {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Accounts => "accounts",
            Self::Auth => "auth",
        }
    }
}

/// Open a one-shot native authentication prompt for one account.
pub async fn run_prompt(args: &AuthPromptArgs) -> Result<()> {
    native::run_prompt(&args.name, &args.config)
}

/// Run the requested GUI mode.
pub async fn run(page: GuiPage, args: &GuiArgs) -> Result<()> {
    if args.native {
        return native::run(page, args);
    }
    if !args.listen.ip().is_loopback() {
        bail!("the web GUI may only bind to a loopback address");
    }
    web::run(page, args).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{AccountCommand, Cli, Command};
    use clap::Parser;

    #[tokio::test]
    async fn rejects_non_loopback_web_listener() {
        let cli = Cli::try_parse_from([
            "imapcacheproxy",
            "account",
            "gui",
            "--listen",
            "0.0.0.0:9000",
        ])
        .unwrap();
        let Some(Command::Account {
            command: AccountCommand::Gui(args),
        }) = cli.command
        else {
            panic!("unexpected command");
        };
        assert!(run(GuiPage::Accounts, &args).await.is_err());
    }
}
