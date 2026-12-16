//! `imperium schedule`: scheduled tasks the daemon runs.

use clap::Subcommand;

use crate::schedule;

#[derive(Debug, Subcommand)]
pub(crate) enum ScheduleCommand {
    /// List schedules with their next and last runs.
    List,
    /// Run a schedule now.
    Run { id: String },
}

/// Runs one `imperium schedule` subcommand.
pub(crate) fn run(command: ScheduleCommand) -> anyhow::Result<()> {
    match command {
        ScheduleCommand::List => schedule::list(),
        ScheduleCommand::Run { id } => schedule::run(id),
    }
}
