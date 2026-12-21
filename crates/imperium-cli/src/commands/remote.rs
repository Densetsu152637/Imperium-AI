//! `imperium remote`: remote hosts, over SSH or a server's TLS listener.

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
    /// Record a server's TLS listener as a remote: `imperium --remote <name> ...` then connects to
    /// it directly. The remote token is read from standard input (or prompted for), never taken as
    /// an argument, and kept in this machine's secret store as `remote.<name>.token`.
    Add {
        /// Name used with --remote: lower case letters, digits, - and _.
        name: String,
        /// The listener's address, `wss://host:port` (`imperium server info` on the server prints
        /// it). There is no plain-text remote.
        url: String,
        /// The server certificate's pin, `sha256/<base64>`, as `imperium server info` prints it.
        /// Required for a self-signed certificate (the default one): the connection is then
        /// trusted only if the server's key matches. Without it, the certificate must be one this
        /// machine's certificate roots trust. A pin is never learned on first use.
        #[arg(long)]
        pin: Option<String>,
    },
    /// List the recorded remotes: name, kind, address and what is trusted. Never shows a token.
    List,
    /// Forget a TLS remote and its stored token.
    Remove {
        /// The remote's name.
        name: String,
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
        RemoteCommand::Add { name, url, pin } => remote::add(&name, &url, pin.as_deref()),
        RemoteCommand::List => remote::list(),
        RemoteCommand::Remove { name } => remote::remove(&name),
    }
}
