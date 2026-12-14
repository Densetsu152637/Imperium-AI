//! `imperium server info`: where this machine's server daemon keeps its socket, and where its
//! remote TLS listener listens with the pin clients are given.
//!
//! Reads the configuration and looks at local files only (it never speaks to the daemon or
//! starts it; it only checks that the socket still accepts a connection, to tell a running daemon
//! from the files one left), so it works from inside a container with `docker compose exec`.

use imperium_config::{Paths, SOCKET_FILE};
use imperium_protocol::discovery::read_endpoint;

/// What `info` prints, built apart from the printing so a test can read it.
fn describe(paths: &Paths, settings: &imperium_config::Settings) -> Vec<String> {
    let folder = paths.socket_dir_for(settings.daemon.socket_dir.as_deref());
    let socket = folder.join(SOCKET_FILE);
    let mut lines = vec![
        format!("server mode: {}", yes_no(settings.daemon.server)),
        format!("socket folder: {}", folder.display()),
        format!(
            "socket: {} ({})",
            socket.display(),
            if settings.daemon.socket {
                if socket.exists() {
                    "present"
                } else {
                    "not there"
                }
            } else {
                "daemon.socket is off"
            }
        ),
    ];
    if settings.daemon.socket_dir.is_some() && cfg!(windows) {
        lines.push(
            "daemon.socket_dir is unused on Windows: the daemon listens on a named pipe".into(),
        );
    } else if settings.daemon.socket_dir.is_some() {
        let file = Paths::socket_dir_endpoint_file(&folder);
        let state = match read_endpoint(&file) {
            Ok(endpoint) if answers(&socket) => format!("written by process {}", endpoint.pid),
            Ok(endpoint) => format!(
                "stale: written by process {}, but nothing answers on the socket",
                endpoint.pid
            ),
            Err(_) => "not there (the daemon is not running)".to_string(),
        };
        lines.push(format!("endpoint file: {} ({state})", file.display()));
        lines.push(format!(
            "from another machine: imperium remote connect <host> --socket --server-dir <the host folder mounted at {}>",
            folder.display()
        ));
    }
    lines.extend(describe_remote_tls(paths, settings));
    lines
}

/// The remote TLS listener's lines: off, or the address and pin the daemon recorded when it
/// started the listener.
fn describe_remote_tls(paths: &Paths, settings: &imperium_config::Settings) -> Vec<String> {
    let Some(listen) = settings.remote.tls.listen.as_deref() else {
        return vec!["remote TLS listener: off (remote.tls.listen is unset)".into()];
    };
    let mut lines = vec![format!("remote TLS listener: remote.tls.listen = {listen}")];
    let file = imperium_config::RemoteTlsInfo::file(paths.data_dir());
    match std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<imperium_config::RemoteTlsInfo>(&bytes).ok())
    {
        Some(info) => {
            lines.push(format!(
                "remote TLS address: {} (recorded by process {} when it started the listener)",
                info.address, info.pid
            ));
            lines.push(format!("remote TLS pin: {}", info.pin));
            lines.push(format!(
                "from another machine: imperium remote add <name> wss://<host>:<port> --pin {}",
                info.pin
            ));
        }
        None => lines.push(
            "remote TLS address and pin: not recorded (the listener has not started; the daemon's log says why)"
                .into(),
        ),
    }
    lines
}

/// Whether something accepts connections on the socket (a daemon that died leaves its files).
#[cfg(unix)]
fn answers(socket: &std::path::Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}

#[cfg(not(unix))]
fn answers(_socket: &std::path::Path) -> bool {
    false
}

fn yes_no(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

pub fn info() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let settings = imperium_config::load(&paths, None, std::env::vars())?.settings()?;
    for line in describe(&paths, &settings) {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_remote_listener_is_described_off_or_with_its_recorded_pin() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let mut settings = imperium_config::load(&paths, None, Vec::<(String, String)>::new())
            .unwrap()
            .settings()
            .unwrap();
        let text = describe(&paths, &settings).join(
            "
",
        );
        assert!(text.contains("remote TLS listener: off"), "{text}");

        settings.remote.tls.listen = Some("127.0.0.1:7443".into());
        let text = describe(&paths, &settings).join(
            "
",
        );
        assert!(text.contains("not recorded"), "{text}");

        let file = imperium_config::RemoteTlsInfo::file(paths.data_dir());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let info = imperium_config::RemoteTlsInfo {
            address: "127.0.0.1:7443".into(),
            pin: "sha256/AAAA".into(),
            pid: 9,
        };
        std::fs::write(&file, serde_json::to_vec(&info).unwrap()).unwrap();
        let text = describe(&paths, &settings).join(
            "
",
        );
        assert!(
            text.contains("remote TLS address: 127.0.0.1:7443"),
            "{text}"
        );
        assert!(text.contains("remote TLS pin: sha256/AAAA"), "{text}");
    }

    #[test]
    fn the_default_folder_is_named_and_a_chosen_one_adds_its_endpoint_file() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let mut settings = imperium_config::load(&paths, None, Vec::<(String, String)>::new())
            .unwrap()
            .settings()
            .unwrap();
        let text = describe(&paths, &settings).join("\n");
        assert!(
            text.contains(&paths.daemon_socket_dir().display().to_string()),
            "{text}"
        );
        assert!(!text.contains("endpoint file"), "{text}");

        let folder = home.path().join("run");
        settings.daemon.socket_dir = Some(folder.clone());
        let text = describe(&paths, &settings).join("\n");
        assert!(
            text.contains(&format!("socket folder: {}", folder.display())),
            "{text}"
        );
        #[cfg(unix)]
        {
            assert!(text.contains("endpoint.json"), "{text}");
            assert!(text.contains("not running"), "{text}");

            // Files left by a daemon that died are called stale, not running.
            std::fs::create_dir_all(&folder).unwrap();
            let endpoint = imperium_protocol::discovery::DaemonEndpoint {
                url: String::new(),
                token: "t".into(),
                pid: 42,
                socket: Some(SOCKET_FILE.into()),
                protocol: imperium_protocol::PROTOCOL_VERSION,
                pin: None,
            };
            std::fs::write(
                Paths::socket_dir_endpoint_file(&folder),
                serde_json::to_vec(&endpoint).unwrap(),
            )
            .unwrap();
            let text = describe(&paths, &settings).join(
                "
",
            );
            assert!(text.contains("stale"), "{text}");

            // With something listening it is written by that process.
            let _listener =
                std::os::unix::net::UnixListener::bind(folder.join(SOCKET_FILE)).unwrap();
            let text = describe(&paths, &settings).join(
                "
",
            );
            assert!(text.contains("written by process 42"), "{text}");
        }
        #[cfg(windows)]
        assert!(text.contains("unused on Windows"), "{text}");
    }
}
