//! `imperium agents`: the named agents defined by Markdown files.

use clap::Subcommand;

use crate::agents;

#[derive(Debug, Subcommand)]
pub(crate) enum AgentsCommand {
    /// List the named agents from your agents folder and from plugins: name, source and what
    /// each is for. A project's own agent files load per session, for a trusted project only.
    List,
}

/// Runs one `imperium agents` subcommand.
pub(crate) fn run(command: AgentsCommand) -> anyhow::Result<()> {
    match command {
        AgentsCommand::List => agents::list(),
    }
}
