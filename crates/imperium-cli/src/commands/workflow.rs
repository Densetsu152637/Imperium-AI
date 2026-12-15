//! `imperium workflow`: workflow packs and context retrieval.

use clap::Subcommand;

use std::path::PathBuf;

use crate::workflow;

#[derive(Debug, Subcommand)]
pub(crate) enum WorkflowCommand {
    /// Show the load manifest an agent in a role would get for a task.
    Resolve {
        /// The task or message.
        task: String,
        /// root, manager, leaf, or a role the pack's manifest defines.
        #[arg(long, default_value = "root")]
        role: String,
        /// Project folder; defaults to the current directory.
        #[arg(long)]
        project: Option<PathBuf>,
        /// Workflow folders to use instead of workflow.packs.
        #[arg(long = "pack")]
        packs: Vec<PathBuf>,
    },
}

/// Runs one `imperium workflow` subcommand.
pub(crate) fn run(command: WorkflowCommand) -> anyhow::Result<()> {
    match command {
        WorkflowCommand::Resolve {
            task,
            role,
            project,
            packs,
        } => workflow::resolve(&role, &task, project, packs),
    }
}
