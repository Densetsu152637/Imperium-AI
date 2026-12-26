//! Desktop server profiles contain only connection metadata. TLS credentials are provisioned
//! separately through the configured native secret store.

use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::PathBuf;

use imperium_client::SpkiPin;
use imperium_config::{AutoSecrets, Paths, SecretName, SecretStore, ssh_server::SshServerFolder};
use serde::{Deserialize, Serialize};

const LIMIT: u64 = 16 * 1024;
const RECORD_ERROR: &str = "Could not read the saved server profile.";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerProfile {
    pub(super) name: String,
    pub(super) target: Target,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Target {
    Tls { url: String, pin: String },
    Ssh { destination: String, folder: String },
}

impl ServerProfile {
    fn validate(&mut self) -> Result<(), &'static str> {
        check_name(&self.name)?;
        match &mut self.target {
            Target::Tls { url, pin } => {
                *url = tls_url(url)?;
                pin.parse::<SpkiPin>()
                    .map_err(|_| "Enter a SHA-256 server key pin from imperium server info.")?;
            }
            Target::Ssh {
                destination,
                folder,
            } => {
                if !cfg!(unix) {
                    return Err(
                        "SSH server sockets require a Unix desktop. Use pinned TLS on Windows.",
                    );
                }
                if destination.is_empty()
                    || destination.len() > 255
                    || !destination.chars().all(|c| {
                        c.is_ascii_alphanumeric()
                            || matches!(c, '@' | '.' | '-' | '_' | ':' | '[' | ']')
                    })
                {
                    return Err("Enter an OpenSSH host alias or a user@host destination.");
                }
                SshServerFolder::parse(folder)?;
            }
        }
        Ok(())
    }
}

fn check_name(name: &str) -> Result<(), &'static str> {
    let alphanumeric = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    if name.len() <= 40
        && name.starts_with(alphanumeric)
        && name
            .chars()
            .all(|c| alphanumeric(c) || matches!(c, '-' | '_'))
    {
        Ok(())
    } else {
        Err(
            "Use a name of up to 40 lowercase letters, digits, hyphens or underscores, starting with a letter or digit.",
        )
    }
}

fn tls_url(input: &str) -> Result<String, &'static str> {
    const INVALID: &str = "Enter a wss:// server address, with no credentials, query or fragment.";
    if input.len() > 2048 || input.chars().any(char::is_control) {
        return Err(INVALID);
    }
    let mut url = reqwest::Url::parse(input).map_err(|_| INVALID)?;
    if url.scheme() != "wss"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/" | "/rpc")
    {
        return Err(INVALID);
    }
    url.set_path("/rpc");
    Ok(url.into())
}

fn dir() -> Result<PathBuf, &'static str> {
    Ok(Paths::from_env()
        .map_err(|_| RECORD_ERROR)?
        .config_dir()
        .join("desktop")
        .join("servers"))
}

fn file(name: &str) -> Result<PathBuf, &'static str> {
    check_name(name)?;
    Ok(dir()?.join(format!("server-{name}.json")))
}

pub(super) fn load(name: &str) -> Result<ServerProfile, &'static str> {
    let path = file(name)?;
    if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(RECORD_ERROR);
    }
    let file = File::open(path).map_err(|_| RECORD_ERROR)?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(RECORD_ERROR);
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| RECORD_ERROR)?;
    if bytes.len() as u64 > LIMIT {
        return Err(RECORD_ERROR);
    }
    let mut profile: ServerProfile = serde_json::from_slice(&bytes).map_err(|_| RECORD_ERROR)?;
    if profile.name != name {
        return Err(RECORD_ERROR);
    }
    profile.validate()?;
    Ok(profile)
}

pub(super) fn list() -> Result<Vec<ServerProfile>, &'static str> {
    let entries = match fs::read_dir(dir()?) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(RECORD_ERROR),
    };
    let mut profiles: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name
                .to_str()?
                .strip_prefix("server-")?
                .strip_suffix(".json")?;
            load(name).ok()
        })
        .collect();
    profiles.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(profiles)
}

pub(super) fn add(mut profile: ServerProfile) -> Result<(), &'static str> {
    profile.validate()?;
    let path = file(&profile.name)?;
    let write_error = "Could not save the server profile.";
    let bytes = serde_json::to_vec_pretty(&profile).map_err(|_| write_error)?;
    fs::create_dir_all(dir()?).map_err(|_| write_error)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut record = options.open(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            "A server with that name is already saved."
        } else {
            write_error
        }
    })?;
    if record
        .write_all(&bytes)
        .and_then(|()| record.sync_all())
        .is_err()
    {
        drop(record);
        let _ = fs::remove_file(path);
        return Err(write_error);
    }
    Ok(())
}

pub(super) fn remove(name: &str) -> Result<(), &'static str> {
    fs::remove_file(file(name)?).map_err(|_| "Could not remove the server profile.")
}

pub(super) fn tls_token(name: &str) -> Result<String, &'static str> {
    let paths = Paths::from_env().map_err(|_| "Could not locate the native secret store.")?;
    let secrets =
        AutoSecrets::open(&paths).map_err(|_| "Could not open the native secret store.")?;
    credential(&secrets, name)
}

fn credential(secrets: &dyn SecretStore, name: &str) -> Result<String, &'static str> {
    check_name(name)?;
    let secret: SecretName = format!("remote.desktop.{name}.token")
        .parse()
        .map_err(|_| "The server name cannot name a secret.")?;
    secrets
        .load(&secret)
        .map_err(|_| "Could not load the server credential.")?
        .filter(|token| usable_token(token))
        .ok_or("Store the server credential with imperium secret set, then retry.")
}

pub(super) fn usable_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 4096 && token.bytes().all(|byte| byte.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_native_secret_does_not_become_part_of_serialized_profile_metadata() {
        let secrets = imperium_config::MemorySecrets::default();
        let name: SecretName = "remote.desktop.example.token".parse().unwrap();
        let sentinel = "native-test-bearer-63-10";
        secrets.store(&name, sentinel).unwrap();
        let mut profile = ServerProfile {
            name: "example".into(),
            target: Target::Tls {
                url: "wss://example.test/".into(),
                pin: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            },
        };
        profile.validate().unwrap();
        assert_eq!(credential(&secrets, &profile.name).unwrap(), sentinel);
        let saved = serde_json::to_string_pretty(&profile).unwrap();
        assert!(saved.contains("wss://example.test/rpc"));
        assert!(!saved.contains(sentinel));
        assert!(!saved.contains("\"token\""));
    }

    #[test]
    fn records_cannot_accept_credential_fields_or_addresses() {
        const PIN: &str = "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        let unknown_field = serde_json::json!({
            "name": "example",
            "target": {"kind": "tls", "url": "wss://example.test/", "pin": PIN, "token": "synthetic-token"}
        });
        assert!(serde_json::from_value::<ServerProfile>(unknown_field).is_err());
        for input in [
            "ws://example.test/rpc",
            "wss://me:synthetic-token@example.test/rpc",
            "wss://example.test?token=synthetic-token",
        ] {
            assert!(tls_url(input).is_err());
        }
        assert_eq!(
            tls_url("wss://example.test").unwrap(),
            "wss://example.test/rpc"
        );
    }
}
