//! `imperium phone`: paired phones.

use clap::Subcommand;

use crate::phone;

#[derive(Debug, Subcommand)]
pub(crate) enum PhoneCommand {
    /// Show a one-time code for pairing a phone.
    Pair {
        /// Make a new key and certificate for the phone listener first (phone.allow_lan): every
        /// paired phone must pair again.
        #[arg(long)]
        new_certificate: bool,
    },
    /// List paired phones.
    Devices,
    /// Unpair a phone.
    Revoke { id: String },
}

/// Runs one `imperium phone` subcommand.
pub(crate) fn run(command: PhoneCommand) -> anyhow::Result<()> {
    match command {
        PhoneCommand::Pair { new_certificate } => phone::pair(new_certificate),
        PhoneCommand::Devices => phone::devices(),
        PhoneCommand::Revoke { id } => phone::revoke(id),
    }
}
