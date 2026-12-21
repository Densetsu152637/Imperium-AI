//! `imperium limits`: resource caps on every process Imperium starts.

use clap::Subcommand;

use crate::limits;

#[derive(Debug, Subcommand)]
pub(crate) enum LimitsCommand {
    /// How the caps are enforced here (`cgroup`, `rlimit + poll`, `job` or `poll`), the caps in
    /// force, and any cap that was raised since the last start.
    Status {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Runs one `imperium limits` subcommand.
pub(crate) fn run(command: LimitsCommand) -> anyhow::Result<()> {
    match command {
        LimitsCommand::Status { json } => limits::status(json),
    }
}
