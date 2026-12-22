//! Remotes over TLS: `imperium remote add <name> wss://host:port --pin sha256/...` records a
//! server's remote TLS listener (docs/02-architecture.md#remote-tls-listener). The record in
//! `<data>/remotes/<name>.json` holds the address and the pin, never the token: that is the
//! secret `remote.<name>.token` in this machine's secret store, read from standard input when
//! the remote is added and from the store each time `imperium --remote <name>` connects. The
//! pin is given, never learned: nothing here trusts a certificate on first use.

use anyhow::{Context, bail};
use imperium_client::launch::attach_to;
use imperium_client::{ClientError, SpkiPin};
use imperium_config::{Paths, SecretName, SecretStore};
use imperium_protocol::discovery::{DaemonEndpoint, RemoteRecord};
use imperium_protocol::methods::{LeaseKind, Peer};

use super::{endpoint_file, write_private_with};
use crate::cli::BUILD_VERSION;
use crate::commands::secret::open_secrets;
use crate::rpc::lease_label;
use imperium_cli::client::Client;
use imperium_cli::client::launch::LeaseRequest;

/// The longest remote name `add` takes.
const MAX_NAME_LEN: usize = 48;

/// Whether `name` can name a TLS remote: it becomes a file name and part of a secret's name, so
/// it is lower case letters, digits, `-` and `_`, starting with a letter or digit.
fn valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME_LEN
        && name
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
}

/// The secret that holds a TLS remote's token in this machine's secret store.
fn token_secret(name: &str) -> anyhow::Result<SecretName> {
    format!("remote.{name}.token")
        .parse()
        .map_err(|_| anyhow::anyhow!("{name:?} cannot name a secret"))
}

/// A listener's address as it is recorded: `wss://host[:port]/rpc`. Only `wss` is taken, with no
/// user name (a password in an address would be written to the record and to logs), no query or
/// fragment, and the path the listener serves; a bare address gets it.
fn normalize_url(url: &str) -> anyhow::Result<String> {
    let rest = url
        .get(..6)
        .filter(|scheme| scheme.eq_ignore_ascii_case("wss://"))
        .map(|_| &url[6..])
        .with_context(|| {
            "a remote's address starts with wss:// (the TLS listener; there is no plain-text remote)"
        })?;
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    if !matches!(path, "" | "/" | "/rpc") {
        bail!("the listener serves only /rpc, so the address has no other path");
    }
    if authority.is_empty()
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '@' | '?' | '#' | '\\'))
    {
        bail!("the address is wss://host[:port][/rpc], with no user name, query or fragment");
    }
    let bracketed = authority.starts_with('[');
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let (host, after) = inner
            .split_once(']')
            .context("an IPv6 address in an address is written [::1]")?;
        let port = match after {
            "" => None,
            other => Some(
                other
                    .strip_prefix(':')
                    .context("only a port may follow an IPv6 address")?,
            ),
        };
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if host.is_empty() || (!bracketed && host.contains(':')) {
        bail!("the address has no host, or an IPv6 host without brackets");
    }
    if let Some(port) = port
        && port.parse::<u16>().map_or(true, |number| number == 0)
    {
        bail!("the address's port is not a port number");
    }
    Ok(format!("wss://{authority}/rpc"))
}

/// A token as it may be sent in a header: not empty, visible ASCII only (what the server
/// requires of its own). The message never includes it.
fn check_token(token: &str) -> anyhow::Result<()> {
    if token.is_empty() {
        bail!("the token is empty: give the server's remote token on standard input");
    }
    if !token.bytes().all(|byte| byte.is_ascii_graphic()) {
        bail!("the token has a space or a character that is not visible ASCII");
    }
    Ok(())
}

fn is_tls(record: &RemoteRecord) -> bool {
    record
        .endpoint
        .url
        .get(..6)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("wss://"))
}

/// Records a TLS remote: the token into `secrets`, then the address and pin into
/// `<data>/remotes/<name>.json`. Never replaces a record (`remove` it first), never learns a pin,
/// and never writes the token anywhere but the secret store.
pub fn add_with(
    paths: &Paths,
    secrets: &dyn SecretStore,
    name: &str,
    url: &str,
    pin: Option<&str>,
    token: &str,
) -> anyhow::Result<RemoteRecord> {
    if !valid_name(name) {
        bail!(
            "a remote's name is lower case letters, digits, - and _ (up to {MAX_NAME_LEN}), starting with a letter or digit"
        );
    }
    let url = normalize_url(url)?;
    let pin = pin
        .map(|pin| {
            pin.parse::<SpkiPin>()
                .map(|pin| pin.to_string())
                .map_err(|error| anyhow::anyhow!("--pin: {error}"))
        })
        .transpose()?;
    check_token(token)?;
    let file = endpoint_file(paths, name)?;
    if file.exists() {
        bail!(
            "a remote named {name} is already recorded ({}); remove it first with `imperium remote remove {name}`",
            file.display()
        );
    }
    let secret = token_secret(name)?;
    let record = RemoteRecord {
        endpoint: DaemonEndpoint {
            url,
            // The token is the secret, not part of the record.
            token: String::new(),
            pid: 0,
            protocol: imperium_protocol::PROTOCOL_VERSION,
            socket: None,
        },
        pin,
    };
    // The record first, and only if none exists (one atomic step), so a racing writer's record
    // and token are never replaced.
    write_private_with(&file, &serde_json::to_string_pretty(&record)?, true).with_context(
        || {
            format!(
                "could not record the remote in {} (is one already there?)",
                file.display()
            )
        },
    )?;
    if let Err(error) = secrets.store(&secret, token) {
        let _ = std::fs::remove_file(&file);
        return Err(error.into());
    }
    Ok(record)
}

/// The recorded TLS remote `name`, without its token; `None` when there is no such record or it
/// is an SSH forward.
pub fn tls_record(paths: &Paths, name: &str) -> anyhow::Result<Option<RemoteRecord>> {
    let file = endpoint_file(paths, name)?;
    match imperium_protocol::discovery::read_remote(&file) {
        Ok(record) if is_tls(&record) => Ok(Some(record)),
        Ok(_) | Err(imperium_protocol::discovery::EndpointError::NotRunning(_)) => Ok(None),
        Err(error) => Err(anyhow::anyhow!("{error}")),
    }
}

/// `record` with the token of remote `name` from `secrets`: the endpoint to connect with. The
/// error names the secret, never a value.
pub fn with_token(
    mut record: RemoteRecord,
    name: &str,
    secrets: &dyn SecretStore,
) -> anyhow::Result<RemoteRecord> {
    let secret = token_secret(name)?;
    record.endpoint.token = secrets.load(&secret)?.with_context(|| {
        format!(
            "no token is stored for the remote {name} (the secret {secret} is missing); remove the remote and add it again"
        )
    })?;
    Ok(record)
}

/// The pin `record` names, parsed. A recorded pin that does not parse is an error, never a fall
/// back to the platform's roots.
pub fn recorded_pin(record: &RemoteRecord) -> anyhow::Result<Option<SpkiPin>> {
    record
        .pin
        .as_deref()
        .map(str::parse::<SpkiPin>)
        .transpose()
        .map_err(|error| anyhow::anyhow!("the recorded pin: {error}"))
}

/// Forgets a TLS remote: its record, then its token. An SSH forward is not one of these.
pub fn remove_with(paths: &Paths, secrets: &dyn SecretStore, name: &str) -> anyhow::Result<()> {
    if tls_record(paths, name)?.is_none() {
        bail!(
            "there is no TLS remote named {name} (an SSH forward ends when `imperium remote connect` does)"
        );
    }
    std::fs::remove_file(endpoint_file(paths, name)?)
        .with_context(|| format!("could not remove the record of {name}"))?;
    let secret = token_secret(name)?;
    secrets.delete(&secret).with_context(|| {
        format!(
            "the record of {name} is gone, but its token (the secret {secret}) could not be removed"
        )
    })?;
    Ok(())
}

/// One line for each recorded remote, sorted by name: name, kind, address and what is trusted.
/// A token is never in it.
pub fn list_lines(paths: &Paths) -> Vec<String> {
    let dir = paths.data_dir().join("remotes");
    let mut lines = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let Ok(record) = imperium_protocol::discovery::read_remote(&path) else {
            continue;
        };
        let endpoint = &record.endpoint;
        let line = if is_tls(&record) {
            format!(
                "{name}\ttls\t{}\t{}",
                endpoint.url,
                record.pin.as_deref().map_or_else(
                    || "platform roots (no pin)".to_string(),
                    |pin| format!("pinned {pin}")
                )
            )
        } else if endpoint.url.is_empty() {
            format!("{name}\tssh\tsocket forward\tSSH host key")
        } else {
            format!("{name}\tssh\t{}\tSSH host key", endpoint.url)
        };
        lines.push(line);
    }
    lines.sort();
    lines
}

/// `imperium remote add`: reads the token from standard input (or prompts for it without echo
/// at a terminal) and records the remote.
pub fn add(name: &str, url: &str, pin: Option<&str>) -> anyhow::Result<()> {
    use std::io::{IsTerminal, Read};
    let paths = Paths::from_env()?;
    let secret = token_secret(name)?;
    // Before the token is read: on a server whose secrets are Docker secrets nothing is stored.
    crate::commands::secret::refuse_on_read_only_store(&secret)?;
    let token = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("Remote token for {name}: "))
            .context("could not read the token")?
    } else {
        let mut token = String::new();
        std::io::stdin()
            .read_to_string(&mut token)
            .context("could not read the token from standard input")?;
        token.trim_end_matches(['\r', '\n']).to_string()
    };
    let secrets = open_secrets()?;
    let record = add_with(&paths, &secrets, name, url, pin, &token)?;
    println!("added the remote {name}: {}", record.endpoint.url);
    match &record.pin {
        Some(pin) => println!("it is trusted only if its key is {pin}"),
        None => println!(
            "no pin was given, so its certificate must be one this machine's certificate roots trust (a self-signed listener needs --pin; `imperium server info` on the server prints it)"
        ),
    }
    println!("use `imperium --remote {name} ...`");
    crate::commands::secret::warn_if_weaker(&secrets);
    Ok(())
}

/// `imperium remote list`.
pub fn list() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let lines = list_lines(&paths);
    if lines.is_empty() {
        println!("no remotes are recorded");
    }
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

/// `imperium remote remove`.
pub fn remove(name: &str) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    remove_with(&paths, &open_secrets()?, name)?;
    println!("removed the remote {name}");
    Ok(())
}

/// Connects to the recorded TLS remote `name`, or `None` when there is no such record (a name that
/// is an SSH forward, or none). Its token comes from this machine's secret store, and the server
/// is verified against the recorded pin (or the platform's roots) before anything is sent.
/// Nothing is started, retried or downgraded.
pub async fn connect_tls(
    paths: &Paths,
    name: &str,
    kind: LeaseKind,
    spawned_by_daemon: bool,
) -> anyhow::Result<Option<(Client, String)>> {
    let Some(record) = tls_record(paths, name)? else {
        return Ok(None);
    };
    let record = with_token(record, name, &open_secrets()?)?;
    let pin = recorded_pin(&record)?;
    let endpoint = record.endpoint;
    let me = Peer {
        name: "imperium-cli".into(),
        version: BUILD_VERSION.into(),
    };
    // The remote daemon is on another machine, where this process id means nothing.
    let lease = (!spawned_by_daemon).then(|| LeaseRequest {
        kind,
        label: lease_label(),
        pid: None,
    });
    let url = endpoint.url.clone();
    match attach_to(endpoint, pin, me, lease).await {
        Ok((client, endpoint)) => Ok(Some((client, endpoint.url))),
        Err(error @ ClientError::Tls(_)) => Err(anyhow::Error::new(error)
            .context(format!("the remote {name} ({url}) was not trusted"))),
        Err(error @ ClientError::Connect(_)) => Err(anyhow::Error::new(error).context(format!(
            "could not reach the remote {name} at {url}: the server may be down, the address wrong, or the token refused"
        ))),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tls_tests {
    use std::sync::Arc;

    use imperium_client::launch::attach_to;
    use imperium_client::{ClientError, TlsFailure};
    use imperium_config::{
        Config, DirectorySecrets, Layer, MemorySecrets, Paths, SecretName, SecretStore, Source,
    };
    use imperium_core::DaemonState;
    use imperium_core::remote_tls::{self, RemoteTls};
    use imperium_protocol::methods::{Peer, Ping, PingParams};

    use super::*;
    use crate::remote::{refuse_tls_name, write_private};

    /// Visible ASCII, 64 characters: what the server takes as a token.
    const TOKEN: &str = "sentinel0123456789abcdef0123456789abcdef0123456789abcdefABCDEFGH";

    fn me() -> Peer {
        Peer {
            name: "test".into(),
            version: "0".into(),
        }
    }

    /// A daemon whose remote TLS listener is up on an ephemeral loopback port, with `TOKEN`.
    async fn listening(home: &std::path::Path) -> (Arc<DaemonState>, RemoteTls) {
        let secrets = home.join("secrets");
        std::fs::create_dir_all(&secrets).unwrap();
        let file = secrets.join("imperium-remote-token");
        std::fs::write(&file, TOKEN).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let mut settings = Config::from_layers([
            Layer::defaults(),
            Layer::new(
                Source::User("test".into()),
                "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n[remote.tls]\nlisten = \"127.0.0.1:0\"\n"
                    .parse()
                    .unwrap(),
            ),
        ])
        .settings()
        .unwrap();
        settings.secrets.store = imperium_config::SecretsStore::Directory;
        settings.secrets.directory = secrets.clone();
        let daemon = DaemonState::with_secrets(
            Paths::under(home),
            settings,
            None,
            Arc::new(DirectorySecrets::new(secrets)),
        );
        let listener = remote_tls::start(&daemon)
            .await
            .unwrap()
            .expect("listen is set");
        (daemon, listener)
    }

    fn url(listener: &RemoteTls) -> String {
        format!("wss://{}", listener.address())
    }

    #[test]
    fn names_and_addresses_are_checked_before_anything_is_stored() {
        for good in ["box", "gpu-1", "a_b", "0x"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", "Box", "-x", "a b", "a/b", "a.b", "..", &"x".repeat(49)] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert_eq!(normalize_url("wss://h:7443").unwrap(), "wss://h:7443/rpc");
        assert_eq!(normalize_url("WSS://h/").unwrap(), "wss://h/rpc");
        assert_eq!(normalize_url("wss://h:1/rpc").unwrap(), "wss://h:1/rpc");
        assert_eq!(normalize_url("wss://[::1]:9").unwrap(), "wss://[::1]:9/rpc");
        for bad in [
            "ws://h:1",
            "http://h:1",
            "h:1",
            "wss://",
            "wss://u:p@h:1",
            "wss://h:0",
            "wss://h:x",
            "wss://h:1/other",
            "wss://h:1/rpc?x=1",
            "wss://h:1#f",
            "wss://::1",
            "wss://h :1",
        ] {
            assert!(normalize_url(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_remote_is_recorded_without_its_token_and_listed_and_removed() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let secrets = MemorySecrets::new();
        let pin = format!("sha256/{}=", "A".repeat(43));
        let record = add_with(
            &paths,
            &secrets,
            "box",
            "wss://box.example:7443",
            Some(&pin),
            TOKEN,
        )
        .unwrap();
        assert_eq!(record.endpoint.url, "wss://box.example:7443/rpc");
        // The token is a secret of this machine, and nowhere else.
        let secret: SecretName = "remote.box.token".parse().unwrap();
        assert_eq!(secrets.load(&secret).unwrap().as_deref(), Some(TOKEN));
        let record = std::fs::read_to_string(endpoint_file(&paths, "box").unwrap()).unwrap();
        assert!(!record.contains(TOKEN), "{record}");
        assert!(record.contains(&pin));
        let lines = list_lines(&paths).join("\n");
        assert!(!lines.contains(TOKEN));
        assert!(
            lines.contains("box\ttls\twss://box.example:7443/rpc\tpinned sha256/"),
            "{lines}"
        );
        assert!(format!("{record:?}").contains("pin"));
        assert!(
            refuse_tls_name(&paths, "box").is_err(),
            "connect must not take a TLS name"
        );

        // The token joins the record only in memory, when connecting, and Debug hides it.
        let record = tls_record(&paths, "box").unwrap().unwrap();
        let full = with_token(record, "box", &secrets).unwrap();
        assert_eq!(full.endpoint.token, TOKEN);
        assert!(!format!("{full:?}").contains(TOKEN));

        // A second add does not replace it, and a bad one stores nothing.
        let error = add_with(
            &paths,
            &secrets,
            "box",
            "wss://other:1",
            None,
            "other-token",
        )
        .unwrap_err();
        assert!(error.to_string().contains("already recorded"), "{error:#}");
        assert_eq!(secrets.load(&secret).unwrap().as_deref(), Some(TOKEN));
        for (name, url, pin, token) in [
            ("two", "wss://h:1", Some("sha256/short"), TOKEN),
            ("two", "wss://h:1", None, ""),
            ("two", "wss://h:1", None, "has space"),
            ("two", "ws://h:1", None, TOKEN),
            ("Two", "wss://h:1", None, TOKEN),
        ] {
            let error = add_with(&paths, &secrets, name, url, pin, token).unwrap_err();
            assert!(!format!("{error:#}").contains(TOKEN));
        }
        assert!(
            secrets
                .load(&"remote.two.token".parse().unwrap())
                .unwrap()
                .is_none()
        );
        assert!(!endpoint_file(&paths, "two").unwrap().exists());

        remove_with(&paths, &secrets, "box").unwrap();
        assert!(secrets.load(&secret).unwrap().is_none());
        assert!(!endpoint_file(&paths, "box").unwrap().exists());
        assert!(list_lines(&paths).is_empty());
        assert!(remove_with(&paths, &secrets, "box").is_err());
    }

    #[test]
    fn an_ssh_forward_is_not_a_tls_remote() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let forward = DaemonEndpoint {
            url: "ws://127.0.0.1:5000/rpc".into(),
            token: "per-launch".into(),
            pid: 1,
            protocol: imperium_protocol::PROTOCOL_VERSION,
            socket: None,
        };
        write_private(
            &endpoint_file(&paths, "fwd").unwrap(),
            &serde_json::to_string(&forward).unwrap(),
        )
        .unwrap();
        assert!(tls_record(&paths, "fwd").unwrap().is_none());
        assert!(refuse_tls_name(&paths, "fwd").is_ok());
        assert!(tls_record(&paths, "missing").unwrap().is_none());
        assert!(remove_with(&paths, &MemorySecrets::new(), "fwd").is_err());
        assert!(
            endpoint_file(&paths, "fwd").unwrap().exists(),
            "an SSH forward is left alone"
        );
        assert_eq!(
            list_lines(&paths),
            ["fwd\tssh\tws://127.0.0.1:5000/rpc\tSSH host key"]
        );
        // A missing token is an error that names the secret, never a value.
        let record = RemoteRecord {
            endpoint: DaemonEndpoint {
                url: "wss://h:1/rpc".into(),
                token: String::new(),
                ..forward
            },
            pin: None,
        };
        let error = with_token(record, "box", &MemorySecrets::new()).unwrap_err();
        assert!(error.to_string().contains("remote.box.token"), "{error:#}");
    }

    #[tokio::test]
    async fn the_recorded_pin_and_token_connect_to_the_real_listener() {
        let home = tempfile::tempdir().unwrap();
        let (_daemon, listener) = listening(home.path()).await;
        let client_home = tempfile::tempdir().unwrap();
        let paths = Paths::under(client_home.path());
        let secrets = MemorySecrets::new();
        add_with(
            &paths,
            &secrets,
            "box",
            &url(&listener),
            Some(listener.pin()),
            TOKEN,
        )
        .unwrap();

        let record = tls_record(&paths, "box").unwrap().unwrap();
        let record = with_token(record, "box", &secrets).unwrap();
        let pin = recorded_pin(&record).unwrap();
        let (mut client, _) = attach_to(record.endpoint, pin, me(), None).await.unwrap();
        assert_eq!(client.daemon().daemon.name, "imperium-core");
        client.call::<Ping>(PingParams {}).await.unwrap();
    }

    #[tokio::test]
    async fn a_wrong_pin_or_no_pin_never_reaches_the_server_and_the_token_stays_out_of_errors() {
        let home = tempfile::tempdir().unwrap();
        let (_daemon, listener) = listening(home.path()).await;
        let other_home = tempfile::tempdir().unwrap();
        let (_other, other_listener) = listening(other_home.path()).await;
        assert_ne!(listener.pin(), other_listener.pin());
        let client_home = tempfile::tempdir().unwrap();
        let paths = Paths::under(client_home.path());
        let secrets = MemorySecrets::new();

        // A pin that is another server's.
        add_with(
            &paths,
            &secrets,
            "wrong",
            &url(&listener),
            Some(other_listener.pin()),
            TOKEN,
        )
        .unwrap();
        let record = tls_record(&paths, "wrong").unwrap().unwrap();
        let record = with_token(record, "wrong", &secrets).unwrap();
        let pin = recorded_pin(&record).unwrap();
        let error = attach_to(record.endpoint, pin, me(), None)
            .await
            .unwrap_err();
        assert!(
            matches!(error, ClientError::Tls(TlsFailure::PinMismatch)),
            "{error:?}"
        );
        assert!(!format!("{error} {error:?}").contains(TOKEN));

        // No pin: the self-signed certificate is not one the platform trusts.
        add_with(&paths, &secrets, "bare", &url(&listener), None, TOKEN).unwrap();
        let record = tls_record(&paths, "bare").unwrap().unwrap();
        let record = with_token(record, "bare", &secrets).unwrap();
        let pin = recorded_pin(&record).unwrap();
        let error = attach_to(record.endpoint, pin, me(), None)
            .await
            .unwrap_err();
        assert!(
            matches!(error, ClientError::Tls(TlsFailure::Handshake(_))),
            "{error:?}"
        );
        assert!(!format!("{error} {error:?}").contains(TOKEN));

        // The right pin and a wrong token: refused by the server, whose 401 text has no token.
        add_with(
            &paths,
            &secrets,
            "badtoken",
            &url(&listener),
            Some(listener.pin()),
            "x".repeat(40).as_str(),
        )
        .unwrap();
        let record = tls_record(&paths, "badtoken").unwrap().unwrap();
        let record = with_token(record, "badtoken", &secrets).unwrap();
        let pin = recorded_pin(&record).unwrap();
        let error = attach_to(record.endpoint, pin, me(), None)
            .await
            .unwrap_err();
        assert!(matches!(error, ClientError::Connect(_)), "{error:?}");
        assert!(!format!("{error} {error:?}").contains(TOKEN));
    }
}
