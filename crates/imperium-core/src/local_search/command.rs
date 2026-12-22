//! What the search server is started with, and what its last words mean.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use imperium_local::searxng_env::{self, Managed};
use imperium_tools::{CapClass, CapScope, Ended, RunSpec};

/// What notices and the resource monitor call the server.
const LABEL: &str = "local search";
/// The option that marks the server's command line with its launch id.
pub(super) const LAUNCH_OPTION: &str = "--imperium-launch";

/// The program and arguments that run `installed` on `port`: the install's own Python in isolated
/// mode, and Imperium's launcher by its absolute path.
pub(super) fn command_line(
    data_dir: &Path,
    installed: &Managed,
    port: u16,
    launch_id: &str,
) -> (PathBuf, Vec<OsString>) {
    let commit = &installed.commit;
    let python = searxng_env::venv_python(&searxng_env::venv_dir(data_dir, commit));
    let args = vec![
        "-I".into(),
        searxng_env::launcher_path(data_dir, commit).into_os_string(),
        "--serve".into(),
        installed.serve.name().into(),
        "--port".into(),
        port.to_string().into(),
        LAUNCH_OPTION.into(),
        launch_id.into(),
    ];
    (python, args)
}

/// The variables of `vars` the server gets: the ones an install gets, without uv's.
pub(super) fn child_env(vars: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut env = searxng_env::install_env(vars, Path::new(""), Path::new(""));
    env.retain(|(name, _)| !name.starts_with("UV_"));
    env
}

/// What the server runs as: a unit of the `search` class, in no session, with only the
/// environment set on it.
pub(super) fn run_spec(scope: &CapScope) -> RunSpec<'_> {
    RunSpec::new(CapClass::Search, LABEL, scope, None).with_clean_env(true)
}

/// A port that is free now, on loopback.
pub(super) fn free_port() -> Result<u16, String> {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .map_err(|error| format!("no free port: {error}"))
}

pub(super) fn random_hex(bytes: usize) -> Result<String, String> {
    let mut random = vec![0u8; bytes];
    getrandom::fill(&mut random).map_err(|error| format!("no random bytes: {error}"))?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether a server's last words say its port was taken: the error's number (Linux, macOS,
/// Windows) or its usual text. Windows says 10013, access denied, when the other program holds the
/// port for itself alone or runs as another user.
pub(super) fn says_address_in_use(log: &str) -> bool {
    let log = log.to_ascii_lowercase();
    [
        "address already in use",
        "error 98)",
        "errno 98]",
        "error 48)",
        "errno 48]",
        "error 10048",
        "errno 10048",
        "error 10013",
        "errno 10013",
    ]
    .iter()
    .any(|sign| log.contains(sign))
}

pub(super) fn ended_text(ended: &Ended) -> String {
    match ended {
        Ended::Exited(Some(code)) => format!("it exited with code {code}"),
        Ended::Exited(None) => "it was ended by a signal".into(),
        Ended::Limited(_) => "it reached a resource cap and was stopped".into(),
        Ended::Stopped => "it was stopped".into(),
    }
}
