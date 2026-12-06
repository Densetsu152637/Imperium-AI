//! `imperium server info`: where this machine's server daemon keeps its socket.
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
