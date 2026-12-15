//! `imperium sandbox`: run one command in a throwaway copy of a folder.

use clap::Subcommand;

use crate::sandbox;

#[derive(Debug, Subcommand)]
pub(crate) enum SandboxCommand {
    /// Runs a program in a throwaway sandbox: a copy of the workspace, no network, a clean
    /// environment, caps and a timeout. The copy is deleted afterwards; the exit code is the
    /// program's, 124 on a timeout, 125 when the sandbox could not be made, 99 when a cap or the
    /// disk cap stopped it (as `imperium limit` reports a cap). bubblewrap is taken from
    /// /usr/bin or /usr/local/bin before `PATH`; `IMPERIUM_SANDBOX_BWRAP` names it outright.
    Exec(Box<sandbox::ExecArgs>),
    /// Which sandbox backend this machine has, and why not when it has none.
    Status {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Runs one `imperium sandbox` subcommand.
pub(crate) fn run(command: SandboxCommand) -> anyhow::Result<()> {
    match command {
        SandboxCommand::Exec(args) => std::process::exit(sandbox::exec(*args)?),
        SandboxCommand::Status { json } => sandbox::status(json),
    }
}
