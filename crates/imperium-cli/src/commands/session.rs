//! `imperium session`: manage sessions and prepare approvals.

use clap::Subcommand;

use std::path::PathBuf;

use crate::{env, session};

#[derive(Debug, Subcommand)]
pub(crate) enum SessionCommand {
    /// Review and approve a one-use permission envelope on the local daemon.
    PrepareEnvelope {
        /// Absolute directory the approved session may use.
        #[arg(long, value_name = "DIR")]
        project_dir: PathBuf,
        /// JSON file containing the permission envelope.
        #[arg(long, value_name = "FILE")]
        file: PathBuf,
    },
    /// List running sessions (with --archived, the archived ones).
    List {
        /// Show archived sessions instead.
        #[arg(long)]
        archived: bool,
    },
    /// Archive a session: it stops, keeps its history, and does not resume after a restart.
    Archive { session_id: String },
    /// Resume an archived session.
    Unarchive { session_id: String },
    /// Export a session's transcript (messages, tool calls, subagents, files), also an
    /// archived session's: Markdown or JSON, to a file or standard output.
    Export {
        session_id: String,
        /// `md` (default) or `json`.
        #[arg(long, value_name = "FORMAT", default_value = "md")]
        format: String,
        /// Leave out each subagent's own log (their tasks and reports stay).
        #[arg(long)]
        no_subagents: bool,
        /// Write to this file instead of standard output.
        #[arg(short = 'o', long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Stop and forget a session so it does not continue after a restart.
    Delete {
        session_id: String,
        /// Also remove the session's git worktrees (their branches are kept).
        #[arg(long)]
        remove_worktrees: bool,
    },
}

/// Runs one `imperium session` subcommand.
pub(crate) fn run(command: SessionCommand) -> anyhow::Result<()> {
    match command {
        SessionCommand::PrepareEnvelope { project_dir, file } => {
            session::prepare_envelope::run(&project_dir, &file)
        }
        SessionCommand::List { archived } => session::list(archived),
        SessionCommand::Archive { session_id } => session::set_archived(session_id, true),
        SessionCommand::Unarchive { session_id } => session::set_archived(session_id, false),
        SessionCommand::Export {
            session_id,
            format,
            no_subagents,
            output,
        } => session::export(session_id, &format, no_subagents, output),
        SessionCommand::Delete {
            session_id,
            remove_worktrees,
        } => env::delete_session(session_id, remove_worktrees),
    }
}
