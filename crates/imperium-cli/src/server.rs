//! `imperium server info`: where this machine's server daemon keeps its socket.
//!
//! Reads the configuration and looks at local files only (it never connects to the daemon or
//! starts it), so it works from inside a container with `docker compose exec`.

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
    if settings.daemon.socket_dir.is_some() {
        let file = Paths::socket_dir_endpoint_file(&folder);
        let state = match read_endpoint(&file) {
            Ok(endpoint) => format!("written by process {}", endpoint.pid),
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
        assert!(text.contains("endpoint.json"), "{text}");
        assert!(text.contains("not running"), "{text}");
    }
}
