//! Remote projects over SSH: `imperium remote connect <host>` finds (or starts) `imperium-core` on
//! the host, forwards its loopback port through SSH, and records the forwarded endpoint so
//! `imperium --remote <name> ...` talks to the remote daemon, which owns the host's files,
//! processes, models, and GPUs. Keys stay in the user's SSH agent; nothing is stored but the
//! remote daemon's per-launch token, in a file only the user can read.
//!
//! Remotes over TLS: `imperium remote add <name> wss://host:port --pin sha256/...` records a
//! server's remote TLS listener (docs/02-architecture.md#remote-tls-listener). The record in
//! `<data>/remotes/<name>.json` holds the address and the pin, never the token: that is the
//! secret `remote.<name>.token` in this machine's secret store, read from standard input when
//! the remote is added and from the store each time `imperium --remote <name>` connects. The
//! pin is given, never learned: nothing here trusts a certificate on first use.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use imperium_client::SpkiPin;
use imperium_config::{Paths, SecretName, SecretStore};
use imperium_protocol::discovery::DaemonEndpoint;

/// Where forwarded remote endpoints are recorded.
pub fn endpoint_file(paths: &Paths, name: &str) -> PathBuf {
    paths
        .data_dir()
        .join("remotes")
        .join(format!("{name}.json"))
}

/// The remote daemon's port, from its `ws://127.0.0.1:<port>/rpc` URL.
fn port_of(url: &str) -> Option<u16> {
    url.strip_prefix("ws://127.0.0.1:")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

/// `connect` writes (and later deletes) `remotes/<name>.json`: it must not take the name of a TLS
/// remote, whose record and token are the user's to remove.
fn refuse_tls_name(paths: &Paths, name: &str) -> anyhow::Result<()> {
    if tls_record(paths, name)?.is_some() {
        bail!(
            "{name} is a TLS remote; choose another --name, or `imperium remote remove {name}` first"
        );
    }
    Ok(())
}

/// `ssh` arguments that forward `local` on this machine to `remote` on the host's loopback.
pub fn forward_args(destination: &str, local: u16, remote: u16) -> Vec<String> {
    vec![
        "-N".into(),
        "-o".into(),
        "ExitOnForwardFailure=yes".into(),
        "-o".into(),
        "ServerAliveInterval=30".into(),
        "-L".into(),
        format!("127.0.0.1:{local}:127.0.0.1:{remote}"),
        // A destination that starts with `-` is a host name, never an option.
        "--".into(),
        destination.into(),
    ]
}

/// `ssh` arguments that forward the Unix socket `local` on this machine to the daemon's socket
/// `remote` on the host. OpenSSH creates `local` itself: the mask keeps it to this user, and the
/// unlink option replaces one left by an earlier forward that died.
pub fn socket_forward_args(
    destination: &str,
    local: &std::path::Path,
    remote: &str,
) -> Vec<String> {
    vec![
        "-N".into(),
        "-o".into(),
        "ExitOnForwardFailure=yes".into(),
        "-o".into(),
        "ServerAliveInterval=30".into(),
        "-o".into(),
        "StreamLocalBindMask=0177".into(),
        "-o".into(),
        "StreamLocalBindUnlink=yes".into(),
        "-L".into(),
        format!("{}:{remote}", local.display()),
        // A destination that starts with `-` is a host name, never an option.
        "--".into(),
        destination.into(),
    ]
}

fn ssh_output(destination: &str, remote_command: &str) -> anyhow::Result<std::process::Output> {
    Command::new("ssh")
        .args(["-o", "BatchMode=yes", "--", destination, remote_command])
        .stdin(Stdio::null())
        .output()
        .context("could not run ssh")
}

/// The host's daemon endpoint, starting the daemon there if it is not running.
fn remote_endpoint(destination: &str) -> anyhow::Result<DaemonEndpoint> {
    let mut output = ssh_output(destination, "imperium daemon endpoint")?;
    if !output.status.success() {
        let started = ssh_output(destination, "imperium daemon start")?;
        if !started.status.success() {
            bail!(
                "imperium is not installed on {destination}, or its daemon would not start: {}",
                String::from_utf8_lossy(&started.stderr).trim()
            );
        }
        output = ssh_output(destination, "imperium daemon endpoint")?;
    }
    if !output.status.success() {
        bail!(
            "could not read the daemon endpoint on {destination}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout).context("the remote endpoint was not valid JSON")
}

/// The host folder of a server's socket (`--server-dir`), as it is put inside single quotes in
/// the command run over SSH. It must be absolute and hold no character that could end the
/// quoting or start another line: a quote of either kind, a control character (a newline among
/// them) or a NUL. Returns it without a trailing slash.
fn server_dir_arg(dir: &str) -> anyhow::Result<String> {
    if !dir.starts_with('/') {
        bail!("--server-dir must be an absolute folder on the host (starting with /), not {dir:?}");
    }
    if dir
        .chars()
        .any(|character| matches!(character, '\'' | '"' | ':') || character.is_control())
    {
        bail!(
            "--server-dir must not contain a quote, a colon, a newline or another control \
             character"
        );
    }
    Ok(dir.trim_end_matches('/').to_string())
}

/// The command that prints a server's `endpoint.json` on the host: `cat`, so the host needs no
/// `imperium`. `dir` is a result of [`server_dir_arg`], passed as one quoted argument.
fn endpoint_read_command(dir: &str) -> String {
    format!("cat -- '{dir}/{}'", imperium_config::SOCKET_DIR_ENDPOINT)
}

/// A server's endpoint, read from `<dir>/endpoint.json` on the host. Nothing is started there: a
/// missing file means the stack is not running (or `dir` is not its socket folder).
fn server_endpoint(destination: &str, dir: &str) -> anyhow::Result<DaemonEndpoint> {
    let output = ssh_output(destination, &endpoint_read_command(dir))?;
    if !output.status.success() {
        bail!(
            "could not read {dir}/{} on {destination}: {}. Start the server stack there, and check \
             that {dir} is the host folder mounted as its socket folder.",
            imperium_config::SOCKET_DIR_ENDPOINT,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let endpoint: DaemonEndpoint = serde_json::from_slice(&output.stdout)
        .context("the server's endpoint.json was not valid JSON")?;
    if endpoint.socket.is_none() {
        bail!(
            "{destination}'s endpoint.json names no socket; its daemon runs without daemon.socket"
        );
    }
    Ok(endpoint)
}

fn free_port() -> anyhow::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

fn write_private(path: &std::path::Path, text: &str) -> anyhow::Result<()> {
    write_private_with(path, text, false)
}

/// Like [`write_private`], but with `exclusive` it fails when the file already exists (the
/// check and the create are one step, so nothing is replaced in between).
fn write_private_with(path: &std::path::Path, text: &str, exclusive: bool) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if exclusive {
        options.create_new(true);
    } else {
        options.create(true).truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    let result = options.open(path)?.write_all(text.as_bytes());
    if exclusive && result.is_err() {
        // If exclusive is true and writing failed, delete the file to avoid leaving a partial or empty file
        let _ = std::fs::remove_file(path);
    }
    result?;
    Ok(())
}

/// Connects to `destination` and keeps the SSH forward open until it ends or Ctrl+C.
pub fn connect(
    destination: &str,
    name: Option<String>,
    local_port: Option<u16>,
    over_socket: bool,
    server_dir: Option<String>,
) -> anyhow::Result<()> {
    let name = name.unwrap_or_else(|| destination.replace(['@', ':', '/', '\\'], "_"));
    // A server in a container: its folder is on the host, `imperium` need not be (it never is
    // started there), and the socket is the folder's `daemon.sock`.
    let server_dir = server_dir.as_deref().map(server_dir_arg).transpose()?;
    if server_dir.is_some() && !over_socket {
        bail!("--server-dir forwards the server's socket; add --socket");
    }
    let paths = Paths::from_env()?;
    refuse_tls_name(&paths, &name)?;
    let remote = match &server_dir {
        Some(dir) => server_endpoint(destination, dir)?,
        None => remote_endpoint(destination)?,
    };
    let file = endpoint_file(&paths, &name);
    let (forwarded, args) = if over_socket {
        let remote_socket = match (&server_dir, remote.socket.clone()) {
            (Some(dir), _) => format!("{dir}/{}", imperium_config::SOCKET_FILE),
            (None, Some(socket)) if socket.starts_with('/') => socket,
            (None, Some(_)) => bail!(
                "{destination} listens on a Windows named pipe, which SSH cannot forward; \
                 connect without --socket"
            ),
            (None, None) => bail!(
                "{destination} has no local socket; set daemon.socket = true there and restart its daemon, \
                 or check its log for why the socket could not open"
            ),
        };
        if cfg!(windows) {
            bail!("--socket needs a Unix machine on this side; connect without it");
        }
        let local = file.with_extension("sock");
        let args = socket_forward_args(destination, &local, &remote_socket);
        // No URL: the client reaches the daemon through the forwarded socket alone.
        let forwarded = DaemonEndpoint {
            url: String::new(),
            socket: Some(local.display().to_string()),
            ..remote
        };
        (forwarded, args)
    } else {
        let remote_port = port_of(&remote.url)
            .with_context(|| format!("unexpected remote daemon URL {}", remote.url))?;
        let local = match local_port {
            Some(port) => port,
            None => free_port()?,
        };
        let forwarded = DaemonEndpoint {
            url: format!("ws://127.0.0.1:{local}/rpc"),
            // The remote's socket path means nothing on this machine.
            socket: None,
            ..remote
        };
        (forwarded, forward_args(destination, local, remote_port))
    };
    write_private(&file, &serde_json::to_string_pretty(&forwarded)?)?;
    let mut tunnel = Command::new("ssh")
        .args(args)
        .spawn()
        .context("could not start the SSH forward")?;
    println!(
        "connected to imperium-core on {destination} (protocol {}); use `imperium --remote {name} ...`. \
         Press Ctrl+C to disconnect.",
        forwarded.protocol
    );
    let status = tunnel.wait();
    let _ = std::fs::remove_file(&file);
    if over_socket {
        let _ = std::fs::remove_file(file.with_extension("sock"));
    }
    let status = status.context("the SSH forward failed")?;
    if !status.success() {
        bail!("the SSH forward to {destination} ended: {status}");
    }
    Ok(())
}

/// `imperium daemon endpoint`: prints this machine's daemon endpoint as JSON (used over SSH).
pub fn print_endpoint() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let endpoint = imperium_protocol::discovery::read_endpoint(&paths.daemon_endpoint_file())
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    println!("{}", serde_json::to_string(&endpoint)?);
    Ok(())
}

/// `imperium daemon start`: starts `imperium-core` in the background and waits for it to listen.
pub fn start_daemon() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let endpoint_file = paths.daemon_endpoint_file();
    if endpoint_file.is_file() {
        println!("imperium-core is already running");
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let daemon = exe.with_file_name(format!("imperium-core{}", std::env::consts::EXE_SUFFIX));
    Command::new(&daemon)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("could not start {}", daemon.display()))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if endpoint_file.is_file() {
            println!("imperium-core started");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    bail!("imperium-core did not start within 15 s")
}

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

fn is_tls(endpoint: &DaemonEndpoint) -> bool {
    endpoint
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
) -> anyhow::Result<DaemonEndpoint> {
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
    let file = endpoint_file(paths, name);
    if file.exists() {
        bail!(
            "a remote named {name} is already recorded ({}); remove it first with `imperium remote remove {name}`",
            file.display()
        );
    }
    let secret = token_secret(name)?;
    let endpoint = DaemonEndpoint {
        url,
        // The token is the secret, not part of the record.
        token: String::new(),
        pid: 0,
        protocol: imperium_protocol::PROTOCOL_VERSION,
        socket: None,
        pin,
    };
    // The record first, and only if none exists (one atomic step), so a racing writer's record
    // and token are never replaced.
    write_private_with(&file, &serde_json::to_string_pretty(&endpoint)?, true).with_context(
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
    Ok(endpoint)
}

/// The recorded TLS remote `name`, without its token; `None` when there is no such record or it
/// is an SSH forward.
pub fn tls_record(paths: &Paths, name: &str) -> anyhow::Result<Option<DaemonEndpoint>> {
    let file = endpoint_file(paths, name);
    match imperium_protocol::discovery::read_endpoint(&file) {
        Ok(endpoint) if is_tls(&endpoint) => Ok(Some(endpoint)),
        Ok(_) | Err(imperium_protocol::discovery::EndpointError::NotRunning(_)) => Ok(None),
        Err(error) => Err(anyhow::anyhow!("{error}")),
    }
}

/// `record` with the token of remote `name` from `secrets`: the endpoint to connect with. The
/// error names the secret, never a value.
pub fn with_token(
    mut record: DaemonEndpoint,
    name: &str,
    secrets: &dyn SecretStore,
) -> anyhow::Result<DaemonEndpoint> {
    let secret = token_secret(name)?;
    record.token = secrets.load(&secret)?.with_context(|| {
        format!(
            "no token is stored for the remote {name} (the secret {secret} is missing); remove the remote and add it again"
        )
    })?;
    Ok(record)
}

/// Forgets a TLS remote: its record, then its token. An SSH forward is not one of these.
pub fn remove_with(paths: &Paths, secrets: &dyn SecretStore, name: &str) -> anyhow::Result<()> {
    if tls_record(paths, name)?.is_none() {
        bail!(
            "there is no TLS remote named {name} (an SSH forward ends when `imperium remote connect` does)"
        );
    }
    std::fs::remove_file(endpoint_file(paths, name))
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
        let Ok(endpoint) = imperium_protocol::discovery::read_endpoint(&path) else {
            continue;
        };
        let line = if is_tls(&endpoint) {
            format!(
                "{name}\ttls\t{}\t{}",
                endpoint.url,
                endpoint.pin.as_deref().map_or_else(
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
    crate::refuse_on_read_only_store(&secret)?;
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
    let secrets = crate::open_secrets()?;
    let endpoint = add_with(&paths, &secrets, name, url, pin, &token)?;
    println!("added the remote {name}: {}", endpoint.url);
    match &endpoint.pin {
        Some(pin) => println!("it is trusted only if its key is {pin}"),
        None => println!(
            "no pin was given, so its certificate must be one this machine's certificate roots trust (a self-signed listener needs --pin; `imperium server info` on the server prints it)"
        ),
    }
    println!("use `imperium --remote {name} ...`");
    crate::warn_if_weaker(&secrets);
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
    remove_with(&paths, &crate::open_secrets()?, name)?;
    println!("removed the remote {name}");
    Ok(())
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
        let endpoint = add_with(
            &paths,
            &secrets,
            "box",
            "wss://box.example:7443",
            Some(&pin),
            TOKEN,
        )
        .unwrap();
        assert_eq!(endpoint.url, "wss://box.example:7443/rpc");
        // The token is a secret of this machine, and nowhere else.
        let secret: SecretName = "remote.box.token".parse().unwrap();
        assert_eq!(secrets.load(&secret).unwrap().as_deref(), Some(TOKEN));
        let record = std::fs::read_to_string(endpoint_file(&paths, "box")).unwrap();
        assert!(!record.contains(TOKEN), "{record}");
        assert!(record.contains(&pin));
        let lines = list_lines(&paths).join("\n");
        assert!(!lines.contains(TOKEN));
        assert!(
            lines.contains("box\ttls\twss://box.example:7443/rpc\tpinned sha256/"),
            "{lines}"
        );
        assert!(format!("{endpoint:?}").contains("pin"));
        assert!(
            refuse_tls_name(&paths, "box").is_err(),
            "connect must not take a TLS name"
        );

        // The token joins the record only in memory, when connecting, and Debug hides it.
        let record = tls_record(&paths, "box").unwrap().unwrap();
        let full = with_token(record, "box", &secrets).unwrap();
        assert_eq!(full.token, TOKEN);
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
        assert!(!endpoint_file(&paths, "two").exists());

        remove_with(&paths, &secrets, "box").unwrap();
        assert!(secrets.load(&secret).unwrap().is_none());
        assert!(!endpoint_file(&paths, "box").exists());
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
            pin: None,
        };
        write_private(
            &endpoint_file(&paths, "fwd"),
            &serde_json::to_string(&forward).unwrap(),
        )
        .unwrap();
        assert!(tls_record(&paths, "fwd").unwrap().is_none());
        assert!(refuse_tls_name(&paths, "fwd").is_ok());
        assert!(tls_record(&paths, "missing").unwrap().is_none());
        assert!(remove_with(&paths, &MemorySecrets::new(), "fwd").is_err());
        assert!(
            endpoint_file(&paths, "fwd").exists(),
            "an SSH forward is left alone"
        );
        assert_eq!(
            list_lines(&paths),
            ["fwd\tssh\tws://127.0.0.1:5000/rpc\tSSH host key"]
        );
        // A missing token is an error that names the secret, never a value.
        let record = DaemonEndpoint {
            url: "wss://h:1/rpc".into(),
            token: String::new(),
            ..forward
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
        let endpoint = with_token(record, "box", &secrets).unwrap();
        let (mut client, _) = attach_to(endpoint, me(), None).await.unwrap();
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
        let error = attach_to(with_token(record, "wrong", &secrets).unwrap(), me(), None)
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
        let error = attach_to(with_token(record, "bare", &secrets).unwrap(), me(), None)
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
        let error = attach_to(
            with_token(record, "badtoken", &secrets).unwrap(),
            me(),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, ClientError::Connect(_)), "{error:?}");
        assert!(!format!("{error} {error:?}").contains(TOKEN));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn forwards_target_the_remote_loopback() {
        assert_eq!(port_of("ws://127.0.0.1:52011/rpc"), Some(52011));
        assert_eq!(port_of("ws://example.com:1/rpc"), None);
        let args = forward_args("gpu-box", 40000, 52011).join(" ");
        assert_eq!(
            args,
            "-N -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 -L 127.0.0.1:40000:127.0.0.1:52011 -- gpu-box"
        );
    }

    #[test]
    fn a_server_folder_is_read_with_cat_as_one_quoted_argument() {
        let dir = server_dir_arg("/srv/imperium/run").unwrap();
        assert_eq!(
            endpoint_read_command(&dir),
            "cat -- '/srv/imperium/run/endpoint.json'"
        );
        // A trailing slash does not double up; spaces stay inside the quotes.
        let dir = server_dir_arg("/srv/my stack/run/").unwrap();
        assert_eq!(
            endpoint_read_command(&dir),
            "cat -- '/srv/my stack/run/endpoint.json'"
        );
    }

    #[test]
    fn a_relative_server_folder_or_one_that_could_break_the_quoting_is_refused() {
        for bad in [
            "run",
            "./run",
            "",
            "~/run",
            "/srv/it's",
            "/srv/\"run\"",
            "/srv/a:b",
            "/srv/run\nrm -rf x",
            "/srv/run\rx",
            "/srv/run\0x",
            "/srv/run\t",
        ] {
            assert!(server_dir_arg(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn a_server_socket_forward_matches_the_host_socket_forward() {
        let dir = server_dir_arg("/srv/imperium/run").unwrap();
        let socket = format!("{dir}/{}", imperium_config::SOCKET_FILE);
        let server = socket_forward_args(
            "gpu-box",
            std::path::Path::new("/home/me/remotes/gpu-box.sock"),
            &socket,
        );
        let host = socket_forward_args(
            "gpu-box",
            std::path::Path::new("/home/me/remotes/gpu-box.sock"),
            "/srv/imperium/run/daemon.sock",
        );
        assert_eq!(server, host);
        assert!(server.contains(&"StreamLocalBindMask=0177".to_string()));
        assert_eq!(
            server.last().map(String::as_str),
            Some("gpu-box"),
            "the destination ends the arguments"
        );
    }

    #[test]
    fn socket_forwards_stay_private_and_replace_a_dead_one() {
        let args = socket_forward_args(
            "gpu-box",
            std::path::Path::new("/home/me/remotes/gpu-box.sock"),
            "/home/me/.local/share/imperium/ipc/daemon.sock",
        )
        .join(" ");
        assert_eq!(
            args,
            "-N -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 \
             -o StreamLocalBindMask=0177 -o StreamLocalBindUnlink=yes \
             -L /home/me/remotes/gpu-box.sock:/home/me/.local/share/imperium/ipc/daemon.sock -- gpu-box"
        );
    }

    #[test]
    fn exclusive_write_error_leaves_existing_file_unchanged() {
        let temp_dir =
            std::env::temp_dir().join(format!("imperium_test_exclusive_{}", std::process::id()));
        std::fs::create_dir_all(&temp_dir).unwrap();

        let test_file = temp_dir.join("test_file.txt");

        // Create an initial file with some content
        fs::write(&test_file, "original content").unwrap();

        // Try to write with exclusive=true to a file that already exists
        // This should fail and not modify the existing file
        let result = write_private_with(&test_file, "new content", true);

        // The operation should fail
        assert!(result.is_err());

        // The existing file should still have its original content
        let content = fs::read_to_string(&test_file).unwrap();
        assert_eq!(content, "original content");

        // Clean up
        std::fs::remove_dir_all(&temp_dir).unwrap();
    }
}
