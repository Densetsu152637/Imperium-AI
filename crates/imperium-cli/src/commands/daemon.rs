//! `imperium daemon`: start, stop and inspect the daemon.

use clap::Subcommand;

use imperium_protocol::methods::{Shutdown, ShutdownParams};

use crate::rpc::{block_on, connect_existing};
use crate::{autostart, lifetime, remote};

#[derive(Debug, Subcommand)]
pub(crate) enum DaemonCommand {
    /// Start imperium-core when you log in (enable, disable, or status).
    Autostart {
        #[arg(value_parser = ["enable", "disable", "status"])]
        action: String,
    },
    /// Start imperium-core in the background.
    Start,
    /// Stop the running imperium-core gracefully.
    Stop,
    /// Show what keeps the running imperium-core up: the programs using it, and its own work.
    Status,
    /// Print the running daemon's endpoint as JSON (used by `imperium remote connect`).
    Endpoint,
}

/// Runs one `imperium daemon` subcommand.
pub(crate) fn run(command: DaemonCommand) -> anyhow::Result<()> {
    match command {
        DaemonCommand::Start => remote::start_daemon(),
        DaemonCommand::Stop => stop_daemon(),
        DaemonCommand::Status => lifetime::status(),
        DaemonCommand::Endpoint => remote::print_endpoint(),
        DaemonCommand::Autostart { action } => match action.as_str() {
            "enable" => autostart::enable(),
            "disable" => autostart::disable(),
            _ => autostart::status(),
        },
    }
}

fn stop_daemon() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, url) = connect_existing().await?;
        let stopped = client.call::<Shutdown>(ShutdownParams {}).await?;
        println!("imperium-core (pid {}) at {url} is stopping", stopped.pid);
        Ok(())
    })
}
