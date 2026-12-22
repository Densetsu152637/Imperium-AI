//! `imperium harness`: list, check and test Ratio harnesses, and replay a session's turn.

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
    /// Run a recorded harness turn of a session again from its tape and say whether it goes as it
    /// did (no model is called, no tool runs, and the session does not change).
    Replay {
        /// The session's id.
        session: String,
        /// Which of the session's harness turns, from 1. The newest ones are kept.
        turn: u32,
        /// Print the daemon's answer as JSON, with the turn's scheduling events.
        #[arg(long)]
        json: bool,
    },
}

/// Runs one `imperium harness` subcommand.
pub(crate) fn run(command: HarnessCommand) -> anyhow::Result<()> {
    match command {
        HarnessCommand::List { json } => harness::list(json),
        HarnessCommand::Check { name } => harness::check(&name),
        HarnessCommand::Test { name } => harness::test(&name),
        HarnessCommand::Replay {
            session,
            turn,
            json,
        } => harness::replay(session, turn, json),
    }
}
