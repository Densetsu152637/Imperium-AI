//! `imperium mods`: install and update UI mods.

use clap::Subcommand;

use crate::mods;

#[derive(Debug, Subcommand)]
pub(crate) enum ModsCommand {
    /// Install a mod from a git URL or a folder. Shows the permissions it requests and its
    /// content hash and asks before installing; nothing in the mod runs. Mods appear in the
    /// desktop app (Settings → Mods).
    Install {
        /// A git URL (`https://`, `ssh://`, `git@host:path`, `file://`) or a folder.
        source: String,
        /// The folder inside the source that holds the mod (its `mod.json`).
        #[arg(long)]
        path: Option<String>,
        /// A branch, tag, or commit (git only).
        #[arg(long)]
        revision: Option<String>,
        /// Install only if the mod's content has this SHA-256 (as shown by a previous run).
        #[arg(long)]
        sha256: Option<String>,
        /// Approve without asking (for scripts).
        #[arg(short, long)]
        yes: bool,
    },
    /// Update an installed mod from the source it was installed from. Shows how its requested
    /// permissions differ from what you approved, and asks again if it wants more.
    Update {
        /// The mod's id.
        id: String,
        /// Update only if the new content has this SHA-256 (as shown by a previous run).
        #[arg(long)]
        sha256: Option<String>,
        /// Approve new permissions without asking (for scripts).
        #[arg(short, long)]
        yes: bool,
    },
}

/// Runs one `imperium mods` subcommand.
pub(crate) fn run(command: ModsCommand) -> anyhow::Result<()> {
    match command {
        ModsCommand::Install {
            source,
            path,
            revision,
            sha256,
            yes,
        } => mods::install(source, path, revision, sha256, yes),
        ModsCommand::Update { id, sha256, yes } => mods::update(id, sha256, yes),
    }
}
