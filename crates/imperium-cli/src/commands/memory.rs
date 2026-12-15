//! `imperium memory`: the global memories.

use clap::Subcommand;

use crate::memory;

#[derive(Debug, Subcommand)]
pub(crate) enum MemoryCommand {
    /// List your global memories.
    List,
    /// Find memories relevant to a query.
    Search { query: String },
    /// Show one memory.
    Show { name: String },
    /// Delete a memory.
    Forget {
        name: String,
        /// Only global is listed here; environment memory is the environment's Memory.md file.
        #[arg(long)]
        scope: Option<String>,
    },
}

/// Runs one `imperium memory` subcommand.
pub(crate) fn run(command: MemoryCommand) -> anyhow::Result<()> {
    match command {
        MemoryCommand::List => memory::list(),
        MemoryCommand::Search { query } => memory::search(&query),
        MemoryCommand::Show { name } => memory::show(&name),
        MemoryCommand::Forget { name, scope } => memory::forget(&name, scope),
    }
}
