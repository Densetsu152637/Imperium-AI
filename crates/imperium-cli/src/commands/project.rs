//! `imperium project`: project agents.

use clap::Subcommand;

use std::path::PathBuf;

use crate::project;

#[derive(Debug, Subcommand)]
pub(crate) enum ProjectCommand {
    /// List projects with a running agent.
    List,
    /// Send a message to a project's agent.
    Tell {
        text: String,
        /// Project folder; defaults to the current directory.
        #[arg(long)]
        project: Option<PathBuf>,
    },
}

/// Runs one `imperium project` subcommand.
pub(crate) fn run(command: ProjectCommand) -> anyhow::Result<()> {
    match command {
        ProjectCommand::List => project::list(),
        ProjectCommand::Tell { text, project } => project::tell(text, project),
    }
}
