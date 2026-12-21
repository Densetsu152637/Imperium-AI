//! `imperium workspaces`: where environments keep their working folders.

use clap::Subcommand;

use std::path::PathBuf;

use crate::workspaces;

#[derive(Debug, Subcommand)]
pub(crate) enum WorkspacesCommand {
    /// Show where the working folders are, and each environment's.
    Where,
    /// Move the working folders to another folder (it must be empty or new, and outside the
    /// current one) and make it `workspaces.root`. An empty path goes back to the default.
    Move { path: PathBuf },
}

/// Runs one `imperium workspaces` subcommand.
pub(crate) fn run(command: WorkspacesCommand) -> anyhow::Result<()> {
    match command {
        WorkspacesCommand::Where => workspaces::show(),
        WorkspacesCommand::Move { path } => workspaces::move_to(&path),
    }
}
