//! `imperium server`: facts about this machine's server daemon.

use clap::Subcommand;

use anyhow::bail;

use crate::{rpc::REMOTE, server};

#[derive(Debug, Subcommand)]
pub(crate) enum ServerCommand {
    /// Show where this machine's server daemon listens: the socket folder, and whether its
    /// endpoint file is there. Reads this machine's files only (so not with --remote); starts
    /// nothing.
    Info,
}

/// Runs one `imperium server` subcommand.
pub(crate) fn run(command: ServerCommand) -> anyhow::Result<()> {
    match command {
        ServerCommand::Info => {
            if REMOTE.get().and_then(Option::as_deref).is_some() {
                bail!(
                    "`imperium server info` reads this machine's files only; it does not take --remote"
                );
            }
            server::info()
        }
    }
}
