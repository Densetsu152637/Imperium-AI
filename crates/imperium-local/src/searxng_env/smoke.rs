//! Starting a new install to check that it works.

use super::layout::{Serve, launcher_path, run_dir, venv_dir, venv_python};
use super::plan::LocalSettings;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::net::TcpStream;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

/// What a smoke test starts and checks.
#[derive(Debug, Clone)]
pub struct SmokeCheck {
    pub data_dir: PathBuf,
    pub commit: String,
    pub serve: Serve,
    pub engines: Vec<String>,
    /// The environment of the child (the install allowlist).
    pub env: Vec<(String, String)>,
}

/// Starts the new install under one server and checks that it works, sending no query.
pub trait Smoke {
    fn run(&self, check: &SmokeCheck) -> Result<(), String>;
}

/// The real [`Smoke`]: starts the launcher on a free loopback port with the generated settings,
/// waits for `/healthz`, reads `/config` and checks that exactly the chosen engines are enabled
/// and no plugin is loaded, then stops the whole process tree and removes its folder.
#[derive(Debug)]
pub struct ProcessSmoke {
    pub timeout: Duration,
}

impl Default for ProcessSmoke {
    fn default() -> Self {
        ProcessSmoke {
            timeout: Duration::from_secs(90),
        }
    }
}

/// Random hex from the standard library's randomly keyed hasher: for the smoke test's own
/// short-lived token and secret only (the daemon draws its launch secrets from the OS).
pub(super) fn random_hex(bytes: usize) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    while out.len() < bytes * 2 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(out.len() as u64);
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out.truncate(bytes * 2);
    out
}

pub(super) fn free_port() -> Result<u16, String> {
    let listener =
        std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
    Ok(listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port())
}

/// A `GET` to the instance on `port` by raw HTTP/1.1, with the token when given.
pub(super) fn http_get(
    port: u16,
    path: &str,
    token: Option<&str>,
) -> Result<(u16, String), String> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))
        .map_err(|error| error.to_string())?;
    let limit = Some(Duration::from_secs(10));
    let _ = stream.set_read_timeout(limit);
    let _ = stream.set_write_timeout(limit);
    let header = token
        .map(|token| format!("X-Imperium-Search-Token: {token}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n{header}\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no HTTP answer")?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or("no HTTP status")?;
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    Ok((
        status,
        if chunked {
            dechunk(body)
        } else {
            body.to_string()
        },
    ))
}

pub(super) fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size_line, after)) = rest.split_once("\r\n") {
        let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("0").trim(), 16)
            .unwrap_or(0);
        if size == 0 || after.len() < size {
            break;
        }
        out.push_str(&after[..size]);
        rest = after[size..].trim_start_matches("\r\n");
    }
    out
}

pub(super) fn kill_tree(child: &mut std::process::Child) {
    let pid = child.id().to_string();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", pid.as_str(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
    #[cfg(not(windows))]
    {
        // The child leads its own process group (see `spawn`): signal the whole group.
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub(super) fn log_tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(12);
    crate::vllm_env::redact(&lines[from..].join("\n"))
}

impl ProcessSmoke {
    fn spawn(
        check: &SmokeCheck,
        dir: &Path,
        port: u16,
        token: &str,
    ) -> Result<std::process::Child, String> {
        let log =
            std::fs::File::create(dir.join("smoke.log")).map_err(|error| error.to_string())?;
        let errors = log.try_clone().map_err(|error| error.to_string())?;
        let python = venv_python(&venv_dir(&check.data_dir, &check.commit));
        let mut command = Command::new(python);
        command
            .arg("-I")
            .arg(launcher_path(&check.data_dir, &check.commit))
            .args(["--serve", check.serve.name()])
            .arg("--port")
            .arg(port.to_string())
            .arg("--imperium-launch")
            .arg(random_hex(8))
            .current_dir(dir)
            .env_clear()
            .envs(
                check
                    .env
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str())),
            )
            .env("SEARXNG_SETTINGS_PATH", dir.join("settings.yml"))
            .env("SEARXNG_SECRET", random_hex(32))
            .env("IMPERIUM_SEARCH_TOKEN", token)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(errors));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window, and its own process group.
            command.creation_flags(0x0800_0000 | 0x0000_0200);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command
            .spawn()
            .map_err(|error| format!("could not start: {error}"))
    }

    fn check(&self, check: &SmokeCheck, dir: &Path, port: u16, token: &str) -> Result<(), String> {
        let mut child = Self::spawn(check, dir, port, token)?;
        let outcome = self.probe(check, dir, port, token, &mut child);
        kill_tree(&mut child);
        outcome
    }

    fn probe(
        &self,
        check: &SmokeCheck,
        dir: &Path,
        port: u16,
        token: &str,
        child: &mut std::process::Child,
    ) -> Result<(), String> {
        let started = Instant::now();
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!(
                    "exited with {status} before it answered: {}",
                    log_tail(&dir.join("smoke.log"))
                ));
            }
            if matches!(http_get(port, "/healthz", None), Ok((200, _))) {
                break;
            }
            if started.elapsed() > self.timeout {
                return Err(format!(
                    "did not answer /healthz within {:?}: {}",
                    self.timeout,
                    log_tail(&dir.join("smoke.log"))
                ));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let (status, body) = http_get(port, "/config", Some(token))?;
        if status != 200 {
            return Err(format!("/config answered {status}"));
        }
        let config: serde_json::Value =
            serde_json::from_str(&body).map_err(|error| format!("/config is not JSON: {error}"))?;
        let names_where = |key: &str, only_enabled: bool| -> BTreeSet<String> {
            config[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|item| !only_enabled || item["enabled"].as_bool().unwrap_or(true))
                .filter_map(|item| item["name"].as_str().map(str::to_string))
                .collect()
        };
        let plugins = names_where("plugins", true);
        if !plugins.is_empty() {
            return Err(format!(
                "plugins are loaded ({}), and none may be",
                plugins.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        let enabled = names_where("engines", true);
        let wanted: BTreeSet<String> = check.engines.iter().cloned().collect();
        if enabled != wanted {
            return Err(format!(
                "the enabled engines are [{}], not the chosen [{}]",
                enabled.into_iter().collect::<Vec<_>>().join(", "),
                wanted.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        Ok(())
    }
}

impl Smoke for ProcessSmoke {
    fn run(&self, check: &SmokeCheck) -> Result<(), String> {
        let port = free_port()?;
        let token = random_hex(32);
        let dir = run_dir(&check.data_dir).join(format!("smoke-{}", random_hex(4)));
        std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        let settings = LocalSettings {
            engines: check.engines.clone(),
            ..LocalSettings::defaults(port)
        };
        let outcome = settings
            .yaml()
            .and_then(|text| {
                std::fs::write(dir.join("settings.yml"), text).map_err(|e| e.to_string())
            })
            .and_then(|()| self.check(check, &dir, port, &token));
        let _ = std::fs::remove_dir_all(&dir);
        outcome
    }
}

// ---- the install -----------------------------------------------------------------------------
