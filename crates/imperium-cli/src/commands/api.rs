//! `imperium api`: the OpenAI-compatible API.

use clap::Subcommand;

use crate::api;

#[derive(Debug, Subcommand)]
pub(crate) enum ApiCommand {
    /// Show whether the API is on, where it listens, and the models it serves.
    Status,
    /// Turn the API on (the first time it also picks a port) and show how to use it.
    Enable,
    /// Turn the API off.
    Disable,
    /// Show the API token, or make a new one that replaces it.
    Token {
        #[command(subcommand)]
        command: Option<TokenCommand>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum TokenCommand {
    /// Replace the token; the old one stops working at once.
    Rotate,
}

/// Runs one `imperium api` subcommand.
pub(crate) fn run(command: ApiCommand) -> anyhow::Result<()> {
    match command {
        ApiCommand::Status => api::status(),
        ApiCommand::Enable => api::set_enabled(true),
        ApiCommand::Disable => api::set_enabled(false),
        ApiCommand::Token { command } => api::token(command.is_some()),
    }
}
