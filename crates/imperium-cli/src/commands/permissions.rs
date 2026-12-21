//! `imperium permissions`: convert saved permission rules.

use clap::Subcommand;

use crate::permissions;

#[derive(Debug, Subcommand)]
pub(crate) enum PermissionsCommand {
    /// Show how your saved permission rules convert to Claude Code's allow, ask and deny lists,
    /// which allow rules are held for review, what each repository's files add, and every change
    /// to what runs unasked. Reads your configuration and writes nothing.
    Migrate {
        /// Print the report without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
}

/// Runs one `imperium permissions` subcommand.
pub(crate) fn run(command: PermissionsCommand) -> anyhow::Result<()> {
    match command {
        PermissionsCommand::Migrate { dry_run } => permissions::migrate(dry_run),
    }
}
