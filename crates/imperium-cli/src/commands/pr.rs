//! `imperium pr`: pull requests bound to sessions.

use clap::Subcommand;

use crate::rpc::{block_on, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum PrCommand {
    /// Show the pull request bound to a session, or to each running session when none is named.
    Status {
        /// The session's id (see `imperium session list`).
        session: Option<String>,
    },
    /// Show or turn off GitHub's auto-merge for a session's pull request. It cannot be turned on
    /// from the command line: only the desktop app does that.
    Automerge {
        #[command(subcommand)]
        command: PrAutomergeCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum PrAutomergeCommand {
    /// Show whether auto-merge is on for a session's pull request.
    Status {
        /// The session's id (see `imperium session list`).
        session: String,
    },
    /// Turn auto-merge off for a session's pull request.
    Off {
        /// The session's id (see `imperium session list`).
        session: String,
    },
}

/// Runs one `imperium pr` subcommand.
pub(crate) fn run(command: PrCommand) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let text = match command {
            PrCommand::Status { session } => {
                imperium_cli::pr::status(&mut client, session.as_deref()).await?
            }
            PrCommand::Automerge {
                command: PrAutomergeCommand::Status { session },
            } => imperium_cli::pr::automerge_status(&mut client, &session).await?,
            PrCommand::Automerge {
                command: PrAutomergeCommand::Off { session },
            } => imperium_cli::pr::automerge_off(&mut client, &session).await?,
        };
        print!("{text}");
        Ok(())
    })
}
