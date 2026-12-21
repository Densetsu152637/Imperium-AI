//! `imperium harness`: list, check and test Ratio harnesses.

use clap::Subcommand;

use crate::harness;

#[derive(Debug, Subcommand)]
pub(crate) enum HarnessCommand {
    /// The packages (built-in, your folders, the ones Imperium ships) and harness profiles,
    /// with which one each name runs.
    List {
        /// Print the daemon's answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Compile a profile, a package or a .ratio file and print what it is, or why it does not
    /// compile.
    Check {
        /// A profile, a package (`consul`, `user:consul`, `std:default`) or a .ratio file.
        name: String,
    },
    /// Run a package's test blocks against Ratio's scripted testing host (no model is called).
    Test {
        /// A package or a .ratio file.
        name: String,
    },
}

/// Runs one `imperium harness` subcommand.
pub(crate) fn run(command: HarnessCommand) -> anyhow::Result<()> {
    match command {
        HarnessCommand::List { json } => harness::list(json),
        HarnessCommand::Check { name } => harness::check(&name),
        HarnessCommand::Test { name } => harness::test(&name),
    }
}
