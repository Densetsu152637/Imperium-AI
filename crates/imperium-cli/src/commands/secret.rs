//! `imperium secret`: store and delete secrets in the OS keychain.

use clap::Subcommand;

use std::io::{IsTerminal, Read};

use anyhow::Context;
use imperium_config::{Paths, SecretName, SecretStore};

#[derive(Debug, Subcommand)]
pub(crate) enum SecretCommand {
    /// Store a secret. The value is read from standard input, or prompted for without echo.
    Set { name: SecretName },
    /// Remove a secret.
    Delete { name: SecretName },
}

/// Runs one `imperium secret` subcommand.
pub(crate) fn run(command: SecretCommand) -> anyhow::Result<()> {
    match command {
        SecretCommand::Set { name } => set_secret(&name),
        SecretCommand::Delete { name } => delete_secret(&name),
    }
}

pub(crate) fn open_secrets() -> anyhow::Result<imperium_config::AutoSecrets> {
    Ok(imperium_config::AutoSecrets::open(&Paths::from_env()?)?)
}

/// Says so when secrets went to the encrypted file because the OS has no keychain.
pub(crate) fn warn_if_weaker(secrets: &imperium_config::AutoSecrets) {
    if let Some(notice) = secrets.notice() {
        eprintln!("warning: {notice}");
    }
    if secrets.backend() == imperium_config::SecretBackend::EncryptedFile {
        eprintln!("warning: {}", secrets.fallback_warning());
    }
}

/// Fails, naming the secret and never a value, when the daemon keeps secrets as Docker secrets
/// (`secrets.store = "directory"`, or the daemon's record says so): `imperium secret` follows the
/// daemon's store, which nothing writes, and never falls back to the keychain or the encrypted
/// file.
pub(crate) fn refuse_on_read_only_store(name: &SecretName) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let configured = imperium_config::load(&paths, None, std::env::vars())
        .ok()
        .and_then(|config| config.settings().ok())
        .is_some_and(|settings| settings.secrets.store == imperium_config::SecretsStore::Directory);
    if configured || imperium_config::directory_backend_recorded(&paths) {
        return Err(imperium_config::SecretError::ReadOnly(name.to_string()).into());
    }
    Ok(())
}

/// Stores a secret. `name` was parsed, which refuses Imperium's own names (`imperium.…`,
/// `api.openai-token`), so this command cannot overwrite them.
fn set_secret(name: &SecretName) -> anyhow::Result<()> {
    // Before the value is read: on a server nothing is stored, so none is asked for.
    refuse_on_read_only_store(name)?;
    let value = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("Value for {name}: "))
            .context("could not read the value")?
    } else {
        let mut value = String::new();
        std::io::stdin()
            .read_to_string(&mut value)
            .context("could not read the value from standard input")?;
        value.trim_end_matches(['\r', '\n']).to_string()
    };
    let secrets = open_secrets()?;
    secrets.store(name, &value)?;
    println!("stored {name}");
    warn_if_weaker(&secrets);
    Ok(())
}

fn delete_secret(name: &SecretName) -> anyhow::Result<()> {
    refuse_on_read_only_store(name)?;
    if open_secrets()?.delete(name)? {
        println!("deleted {name}");
    } else {
        println!("{name} was not stored");
    }
    Ok(())
}
