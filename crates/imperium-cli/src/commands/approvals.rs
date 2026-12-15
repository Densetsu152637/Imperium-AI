//! `imperium approvals`: requests from unattended work waiting for a yes or no.

use clap::Subcommand;

use crate::approvals;

#[derive(Debug, Subcommand)]
pub(crate) enum ApprovalsCommand {
    /// List pending requests.
    List,
    /// Approve a request.
    Approve { id: u64 },
    /// Decline a request.
    Deny { id: u64 },
}

/// Runs one `imperium approvals` subcommand.
pub(crate) fn run(command: ApprovalsCommand) -> anyhow::Result<()> {
    match command {
        ApprovalsCommand::List => approvals::list(),
        ApprovalsCommand::Approve { id } => approvals::respond(id, true),
        ApprovalsCommand::Deny { id } => approvals::respond(id, false),
    }
}
