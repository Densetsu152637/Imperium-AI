//! `imperium remote`: remote hosts over SSH.

use clap::Subcommand;

use crate::remote;

#[derive(Debug, Subcommand)]
pub(crate) enum RemoteCommand {
    /// Forward a host's imperium-core over SSH (starting it there if needed) until Ctrl+C.
    Connect {
        /// An SSH destination: user@host, or a Host from ~/.ssh/config.
        destination: String,
        /// Name used with --remote; defaults to the destination.
        #[arg(long)]
        name: Option<String>,
        /// Local port for the forward; a free one by default.
        #[arg(long)]
        local_port: Option<u16>,
        /// Forward the daemon's local socket (needs `daemon.socket` on the host and a Unix
        /// machine here) instead of its TCP port.
        #[arg(long)]
        socket: bool,
        /// The host folder a server's socket is mounted in (an absolute path): reads its
        /// `endpoint.json` with `cat` and forwards its `daemon.sock`. Nothing is started on the
        /// host and `imperium` need not be installed there. Needs --socket.
        #[arg(long, requires = "socket")]
        server_dir: Option<String>,
    },
}

/// Runs one `imperium remote` subcommand.
pub(crate) fn run(command: RemoteCommand) -> anyhow::Result<()> {
    match command {
        RemoteCommand::Connect {
            destination,
            name,
            local_port,
            socket,
            server_dir,
        } => remote::connect(&destination, name, local_port, socket, server_dir),
    }
}
