//! The managed local SearXNG: a pinned SearXNG commit, installed into its own `uv` virtual
//! environment under `<data dir>/runtimes/searxng`, only when the user asks for it, never by
//! itself. This module owns the install, the update beside the old install, the rollback, the
//! removal and the generated settings file; the supervisor that starts the instance is separate.
//!
//! Layout, under `<data dir>/runtimes/searxng`:
//!
//! - `<commit12>/`: one install. `src/` (the unpacked source), `venv/`, `requirements.lock`,
//!   `imperium_searxng.py` (Imperium's own launcher, embedded in the binary) and `managed.json`,
//!   which is written last, so an interrupted install leaves no record of a half-made one.
//! - `active.json`: the install in use and the one kept before it for rollback. At most these
//!   two are kept.
//!
//! What is installed is exactly what `runtimes/searxng.env` pins: the commit, the SHA-256 of
//! GitHub's archive of it, and the hashed wheels-only lock. A mismatch installs nothing. Every
//! command runs without a shell through a [`Runner`] with an environment allowlist
//! ([`install_env`]), so tests use a fake one; downloads go through a [`Fetch`] that only
//! reaches the hosts the install uses. Starting the new install to see that it works is a
//! [`Smoke`], so the real one ([`ProcessSmoke`]) is exercised by the `searxng-live` workflow.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use imperium_api::encoding::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::vllm_env::{RunResult, run_piped};

/// Imperium's launcher: the gate and the server entry points, written beside each install.
pub const LAUNCHER: &str = include_str!("../../../runtimes/searxng/imperium_searxng.py");
/// The hashed, wheels-only lock the install syncs from.
pub const LOCK: &str = include_str!("../../../runtimes/searxng/requirements.lock");
const PINS: &str = include_str!("../../../runtimes/searxng.env");
const ENGINES: &str = include_str!("../../../runtimes/searxng/engines.txt");
const ENGINES_EXTRA: &str = include_str!("../../../runtimes/searxng/engines-extra.txt");
const ENGINES_OPTIONAL: &str = include_str!("../../../runtimes/searxng/engines-optional.txt");
const ENGINES_REFUSED: &str = include_str!("../../../runtimes/searxng/engines-refused.txt");

/// Where the downloads come from, as the user is shown it.
pub const SOURCE: &str = "github.com/searxng/searxng";
/// SearXNG's licence, shown before the install.
pub const LICENCE: &str = "AGPL-3.0";
/// The API the source archive and uv are read from.
pub const GITHUB_API: &str = "https://api.github.com";
/// Hosts a download may be served from, redirects included.
pub const DOWNLOAD_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
const USER_AGENT: &str = concat!("imperium/", env!("CARGO_PKG_VERSION"));
/// The environment an install command gets: nothing else is inherited. Imperium sets
/// `UV_CACHE_DIR` and `UV_PYTHON_INSTALL_DIR` itself.
const ENV_ALLOW: &[&str] = &[
    "PATH",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

fn lookup(key: &str) -> Option<&'static str> {
    PINS.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
}

fn pinned(key: &str) -> &'static str {
    lookup(key).unwrap_or_else(|| panic!("runtimes/searxng.env sets {key}"))
}

/// The SearXNG commit installed, pinned in `runtimes/searxng.env`.
pub fn pinned_commit() -> &'static str {
    pinned("SEARXNG_COMMIT")
}

/// The SHA-256 GitHub's archive of [`pinned_commit`] must have.
pub fn pinned_archive_sha256() -> &'static str {
    pinned("SEARXNG_ARCHIVE_SHA256")
}

/// The Python the virtual environment is made with, such as `3.12`.
pub fn pinned_python() -> &'static str {
    pinned("SEARXNG_PYTHON")
}

/// The target name uv names its release assets with, for this machine.
pub fn uv_target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => Some("aarch64-pc-windows-msvc"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        _ => None,
    }
}

/// The pinned SHA-256 of the uv release asset for `target`.
pub fn uv_sha256(target: &str) -> Option<&'static str> {
    lookup(&format!("UV_SHA256_{}", target.replace('-', "_")))
}

/// Whether `commit` is a full lowercase 40-hex commit id.
pub fn valid_commit(commit: &str) -> bool {
    commit.len() == 40
        && commit
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The first twelve characters of `commit`: the folder an install lives in.
pub fn commit12(commit: &str) -> &str {
    &commit[..commit.len().min(12)]
}

fn valid_commit12(name: &str) -> bool {
    name.len() == 12 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The engines on by default: upstream's general-category defaults and the extras the user chose
/// (`runtimes/searxng/engines.txt` and `engines-extra.txt`).
pub fn default_engines() -> Vec<String> {
    let mut names = Vec::new();
    for line in ENGINES.lines().chain(ENGINES_EXTRA.lines()) {
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') && !names.iter().any(|name| name == line) {
            names.push(line.to_string());
        }
    }
    names
}

/// Engines that are off by default because their setup needs a setting the user must give (the
/// Wikimedia ones need a contact URL, which is sent to Wikimedia). `runtimes/searxng/engines-optional.txt`.
pub fn optional_engines() -> Vec<String> {
    ENGINES_OPTIONAL
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// The engines that handle a challenge page, which are never enabled
/// (`runtimes/searxng/engines-refused.txt`).
pub fn refused_engines() -> Vec<String> {
    ENGINES_REFUSED
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

// ---- layout and records ----------------------------------------------------------------------

/// The folder everything lives in.
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("runtimes").join("searxng")
}

/// The folder of the install of `commit`.
pub fn version_dir(data_dir: &Path, commit: &str) -> PathBuf {
    root(data_dir).join(commit12(commit))
}

/// The virtual environment of the install of `commit`.
pub fn venv_dir(data_dir: &Path, commit: &str) -> PathBuf {
    version_dir(data_dir, commit).join("venv")
}

/// The unpacked SearXNG source of the install of `commit`.
pub fn src_dir(data_dir: &Path, commit: &str) -> PathBuf {
    version_dir(data_dir, commit).join("src")
}

/// The launcher script of the install of `commit`, which both servers are started from.
pub fn launcher_path(data_dir: &Path, commit: &str) -> PathBuf {
    version_dir(data_dir, commit).join("imperium_searxng.py")
}

/// The Python of a virtual environment.
pub fn venv_python(venv: &Path) -> PathBuf {
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

/// Where the running instance keeps `settings.yml`, `instance.json` and `suspensions.json`.
pub fn run_dir(data_dir: &Path) -> PathBuf {
    root(data_dir).join("run")
}

fn active_path(data_dir: &Path) -> PathBuf {
    root(data_dir).join("active.json")
}

/// The server an install runs SearXNG under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Serve {
    Granian,
    Waitress,
}

impl Serve {
    /// The `--serve` value the launcher takes.
    pub fn name(self) -> &'static str {
        match self {
            Serve::Granian => "granian",
            Serve::Waitress => "waitress",
        }
    }
}

/// What an install recorded about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Managed {
    /// `native`: WSL2 mode is a separate stage.
    pub mode: String,
    pub commit: String,
    pub python: String,
    /// The server that passed the smoke test.
    pub serve: Serve,
    pub archive_sha256: String,
    pub launcher_sha256: String,
    pub lock_sha256: String,
    pub uv_version: String,
    /// Always `downloaded`: the pinned uv, never one found on the machine.
    pub uv_source: String,
}

/// The install in use and the one kept before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Active {
    pub commit: String,
    #[serde(default)]
    pub previous: Option<String>,
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn write_atomic(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, path)
}

/// The record of the install of `commit`, when it is complete and its launcher is there.
pub fn read_managed(data_dir: &Path, commit: &str) -> Option<Managed> {
    if !valid_commit(commit) {
        return None;
    }
    let record: Managed = read_json(&version_dir(data_dir, commit).join("managed.json"))?;
    (record.commit == commit && launcher_path(data_dir, commit).is_file()).then_some(record)
}

/// The install in use and the one before it; `None` before the first, or when the file is
/// unreadable or names something that is not a commit.
pub fn read_active(data_dir: &Path) -> Option<Active> {
    let active: Active = read_json(&active_path(data_dir))?;
    (valid_commit(&active.commit) && active.previous.as_deref().is_none_or(valid_commit))
        .then_some(active)
}

/// The install in use, when there is one and it is complete.
pub fn managed(data_dir: &Path) -> Option<Managed> {
    read_managed(data_dir, &read_active(data_dir)?.commit)
}

/// Every complete install, by commit.
pub fn installed(data_dir: &Path) -> Vec<Managed> {
    let mut found: Vec<Managed> = std::fs::read_dir(root(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| read_json::<Managed>(&entry.path().join("managed.json")))
        .filter(|record| read_managed(data_dir, &record.commit).is_some())
        .collect();
    found.sort_by(|a, b| a.commit.cmp(&b.commit));
    found
}

/// What the app and the CLI show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub installed: Option<Managed>,
    pub previous: Option<String>,
    /// The commit this Imperium installs.
    pub pinned: String,
    /// An install exists and is not the running Imperium's pin. An offline comparison.
    pub update_available: bool,
}

/// The state of the install, without any network.
pub fn status(data_dir: &Path) -> Status {
    let installed = managed(data_dir);
    let update_available = installed
        .as_ref()
        .is_some_and(|record| record.commit != pinned_commit());
    Status {
        previous: read_active(data_dir).and_then(|active| active.previous),
        installed,
        pinned: pinned_commit().to_string(),
        update_available,
    }
}

/// Switches to the complete install of `commit`, keeps the one used before as `previous`, and
/// deletes every other install (never more than two stay). Files of an install still in use
/// (on Windows) are left for a later try.
pub fn activate(data_dir: &Path, commit: &str) -> std::io::Result<()> {
    if read_managed(data_dir, commit).is_none() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} is not an installed SearXNG", commit12(commit)),
        ));
    }
    let previous = match read_active(data_dir) {
        Some(old) if old.commit != commit => Some(old.commit),
        Some(old) => old.previous,
        None => installed(data_dir)
            .into_iter()
            .map(|record| record.commit)
            .find(|other| other != commit),
    }
    .filter(|other| other != commit && read_managed(data_dir, other).is_some());
    let active = Active {
        commit: commit.to_string(),
        previous,
    };
    std::fs::create_dir_all(root(data_dir))?;
    let text = serde_json::to_string_pretty(&active).map_err(std::io::Error::other)?;
    write_atomic(&active_path(data_dir), text)?;
    prune(data_dir, &active);
    Ok(())
}

/// Deletes the install folders that are neither in use nor kept for rollback, and the leftovers
/// of installs that never finished.
fn prune(data_dir: &Path, active: &Active) {
    let keep: BTreeSet<&str> = std::iter::once(active.commit.as_str())
        .chain(active.previous.as_deref())
        .map(commit12)
        .collect();
    for entry in std::fs::read_dir(root(data_dir))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if valid_commit12(&name) && !keep.contains(name.as_str()) {
            match std::fs::remove_dir_all(entry.path()) {
                Ok(()) => tracing::info!(install = %name, "removed an old SearXNG install"),
                Err(error) => {
                    tracing::debug!(install = %name, %error, "old SearXNG install not removed yet");
                }
            }
        }
    }
}

/// Switches to an installed commit (`imperium search local use --commit`), from a full commit or
/// its first twelve or more characters. Downloads nothing.
pub fn use_commit(data_dir: &Path, wanted: &str) -> Result<Managed, String> {
    let wanted = wanted.trim();
    if wanted.len() < 12
        || !wanted
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(format!(
            "{wanted:?} is not a SearXNG commit: give at least its first twelve hex characters"
        ));
    }
    let all = installed(data_dir);
    let mut matching = all
        .iter()
        .filter(|record| record.commit.starts_with(wanted));
    let (Some(record), None) = (matching.next(), matching.next()) else {
        let known: Vec<&str> = all.iter().map(|record| commit12(&record.commit)).collect();
        return Err(format!(
            "{wanted} is not one installed SearXNG (installed: {})",
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        ));
    };
    activate(data_dir, &record.commit).map_err(|error| error.to_string())?;
    Ok(record.clone())
}

/// Removes every SearXNG install and its run folder. The instance must be stopped first. The
/// shared `uv` and its Python builds under `runtimes/uv` stay.
pub fn remove(data_dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(root(data_dir)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "could not remove {}: {error}",
            root(data_dir).display()
        )),
    }
}

// ---- the environment an install command gets -------------------------------------------------

fn allowed(name: &str) -> bool {
    ENV_ALLOW.iter().any(|allowed| {
        if cfg!(windows) {
            allowed.eq_ignore_ascii_case(name)
        } else {
            *allowed == name
        }
    })
}

/// The environment of the install commands built from `vars`: only the allowlist, plus the uv
/// cache and Python folders Imperium chooses. Every other `UV_*` and `PIP_*` (a mirror, an
/// index, a downloads list, a switch that turns hash checks off) is dropped.
pub fn install_env(
    vars: impl IntoIterator<Item = (String, String)>,
    uv_cache: &Path,
    uv_python: &Path,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> =
        vars.into_iter().filter(|(name, _)| allowed(name)).collect();
    env.push((
        "UV_CACHE_DIR".into(),
        uv_cache.to_string_lossy().into_owned(),
    ));
    env.push((
        "UV_PYTHON_INSTALL_DIR".into(),
        uv_python.to_string_lossy().into_owned(),
    ));
    env
}

/// The `UV_*` and `PIP_*` variable names in `names`, which the install drops. The prompt lists
/// them, never their values.
pub fn dropped_variables(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let dropped: BTreeSet<String> = names
        .into_iter()
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            upper.starts_with("UV_") || upper.starts_with("PIP_")
        })
        .collect();
    dropped.into_iter().collect()
}

// ---- running commands and fetching files -----------------------------------------------------

/// Runs a command without a shell, in exactly `env` and in the folder `dir`, handing its output
/// to `on_line`.
pub trait Runner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        dir: &Path,
        on_line: &mut dyn FnMut(&str),
    ) -> RunResult;
}

/// The real [`Runner`]. A command that runs longer than `timeout` is killed.
#[derive(Debug)]
pub struct SystemRunner {
    pub timeout: Duration,
}

impl Default for SystemRunner {
    fn default() -> Self {
        SystemRunner {
            timeout: Duration::from_secs(30 * 60),
        }
    }
}

impl Runner for SystemRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        dir: &Path,
        on_line: &mut dyn FnMut(&str),
    ) -> RunResult {
        let configure = |command: &mut Command| {
            command.current_dir(dir);
            command.env_clear();
            command.envs(
                env.iter()
                    .map(|(name, value)| (name.as_str(), value.as_str())),
            );
        };
        run_piped(program, args, &configure, self.timeout, on_line)
    }
}

/// Downloads a file.
pub trait Fetch {
    /// Saves `url` to `file`; `accept` is the `Accept` header.
    fn get(&self, url: &str, accept: &str, file: &Path) -> Result<(), String>;
}

/// Whether `url` is an `https` address on one of [`DOWNLOAD_HOSTS`].
pub fn download_host_ok(url: &str) -> bool {
    url.strip_prefix("https://").is_some_and(|rest| {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        DOWNLOAD_HOSTS.contains(&host)
    })
}

/// The real [`Fetch`]: GitHub's hosts only, redirects included. Call it from a thread that may
/// block (`spawn_blocking`), never from async code.
pub struct HttpFetch {
    client: reqwest::Client,
    handle: tokio::runtime::Handle,
}

impl HttpFetch {
    pub fn new(handle: tokio::runtime::Handle) -> Result<Self, String> {
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if download_host_ok(attempt.url().as_str()) {
                attempt.follow()
            } else {
                attempt.error("redirected to a host the install does not use")
            }
        });
        let client = reqwest::Client::builder()
            .redirect(policy)
            .timeout(Duration::from_secs(30 * 60))
            .build()
            .map_err(|error| error.to_string())?;
        Ok(HttpFetch { client, handle })
    }
}

impl Fetch for HttpFetch {
    fn get(&self, url: &str, accept: &str, file: &Path) -> Result<(), String> {
        self.handle.block_on(async {
            let response = self
                .client
                .get(url)
                .header("Accept", accept)
                .header("User-Agent", USER_AGENT)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|error| error.to_string())?;
            let mut out = std::fs::File::create(file).map_err(|error| error.to_string())?;
            let mut body = response.bytes_stream();
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(|error| error.to_string())?;
                out.write_all(&chunk).map_err(|error| error.to_string())?;
            }
            Ok(())
        })
    }
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn sha256_text(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

// ---- the plan and what the user is shown -----------------------------------------------------

/// A uv release asset for this machine and the digest it must have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UvAsset {
    pub name: String,
    pub sha256: String,
}

/// What the user approved: exactly the pinned commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub commit: String,
    pub archive_sha256: String,
    pub python: String,
    pub uv_version: String,
    /// `None` where uv publishes no build for this machine.
    pub uv_asset: Option<UvAsset>,
}

impl Plan {
    /// The plan for the pinned commit. `commit` is what the caller asked for, or what the user
    /// saw in the prompt: it must be the pin, so the approval is for exactly what is installed.
    pub fn new(commit: Option<&str>) -> Result<Self, String> {
        let pin = pinned_commit();
        if let Some(asked) = commit.map(str::trim).filter(|text| !text.is_empty())
            && asked != pin
        {
            return Err(format!(
                "this Imperium installs SearXNG {}, not {}: look at what it downloads again \
                 before approving",
                commit12(pin),
                commit12(asked)
            ));
        }
        let uv_version = pinned("UV_VERSION");
        let uv_asset = uv_target().and_then(|target| {
            let extension = if target.contains("windows") {
                "zip"
            } else {
                "tar.gz"
            };
            Some(UvAsset {
                name: format!("uv-{target}.{extension}"),
                sha256: uv_sha256(target)?.to_string(),
            })
        });
        Ok(Plan {
            commit: pin.to_string(),
            archive_sha256: pinned_archive_sha256().to_string(),
            python: pinned_python().to_string(),
            uv_version: uv_version.to_string(),
            uv_asset,
        })
    }
}

/// One download the prompt lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Download {
    pub what: String,
    pub from: String,
    /// An estimate until the install measures it.
    pub approx_mib: u64,
    pub sha256: Option<String>,
}

/// What the prompt shows before the install: every source, size and digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub commit: String,
    pub licence: String,
    pub source: String,
    pub downloads: Vec<Download>,
    pub disk_mib: u64,
    pub destination: String,
    /// `UV_*` and `PIP_*` variables the install ignores (names only).
    pub ignored_environment: Vec<String>,
}

/// The offer for `plan`. The pinned uv is always downloaded, so its resolved path is shown.
pub fn offer(plan: &Plan, data_dir: &Path, ignored: Vec<String>) -> Offer {
    let mut downloads = vec![
        Download {
            what: format!("SearXNG source at {}", commit12(&plan.commit)),
            from: format!(
                "api.github.com/repos/searxng/searxng (tarball of {})",
                plan.commit
            ),
            approx_mib: 10,
            sha256: Some(plan.archive_sha256.clone()),
        },
        Download {
            what: "Python packages (hash-locked wheels)".into(),
            from: "pypi.org, files.pythonhosted.org".into(),
            approx_mib: 60,
            sha256: None,
        },
        Download {
            what: format!(
                "Python {} (only when this machine has none; uv checks it)",
                plan.python
            ),
            from: "github.com/astral-sh/python-build-standalone".into(),
            approx_mib: 30,
            sha256: None,
        },
    ];
    downloads.insert(
        0,
        Download {
            what: format!(
                "uv {} (runs the install; unpacked to {})",
                plan.uv_version,
                uv_dir(data_dir, plan).display()
            ),
            from: "github.com/astral-sh/uv".into(),
            approx_mib: 20,
            sha256: plan.uv_asset.as_ref().map(|asset| asset.sha256.clone()),
        },
    );
    Offer {
        commit: plan.commit.clone(),
        licence: LICENCE.into(),
        source: SOURCE.into(),
        disk_mib: downloads
            .iter()
            .map(|download| download.approx_mib)
            .sum::<u64>()
            * 3,
        downloads,
        destination: root(data_dir).display().to_string(),
        ignored_environment: ignored,
    }
}

// ---- the generated settings ------------------------------------------------------------------

/// What `settings.yml` is generated from.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalSettings {
    /// The engines that are on: SearXNG's `keep_only` allowlist, each switched on.
    pub engines: Vec<String>,
    pub port: u16,
    /// 0 off, 1 moderate, 2 strict.
    pub safe_search: u8,
    pub timeout_s: f64,
}

impl LocalSettings {
    /// The defaults for an instance on `port`.
    pub fn defaults(port: u16) -> Self {
        LocalSettings {
            engines: default_engines(),
            port,
            safe_search: 0,
            timeout_s: 3.0,
        }
    }

    /// The file's text. It refuses an engine that handles a challenge page, an engine name that
    /// could break out of its line, and settings out of range. Nothing is written to it that
    /// could change where the instance listens or which URLs it fetches.
    pub fn yaml(&self) -> Result<String, String> {
        let refused = refused_engines();
        if self.engines.is_empty() {
            return Err("no engine is on".into());
        }
        for name in &self.engines {
            let plain = !name.is_empty()
                && name.len() <= 80
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '+'));
            if !plain {
                return Err(format!("{name:?} is not an engine name"));
            }
            if refused.contains(name) {
                return Err(format!(
                    "{name} solves a challenge page to get its results; Imperium never gets past \
                     bot protection, so it cannot be turned on"
                ));
            }
        }
        if self.safe_search > 2 {
            return Err("safe_search is 0 (off), 1 (moderate) or 2 (strict)".into());
        }
        if !(0.5..=30.0).contains(&self.timeout_s) {
            return Err("the timeout is between 0.5 and 30 seconds".into());
        }
        let quote = |name: &String| serde_json::to_string(name).unwrap_or_default();
        let keep: String = self
            .engines
            .iter()
            .map(|name| format!("      - {}\n", quote(name)))
            .collect();
        let on: String = self
            .engines
            .iter()
            .map(|name| format!("  - name: {}\n    disabled: false\n", quote(name)))
            .collect();
        Ok(format!(
            "# Generated by Imperium at every start; edits are overwritten.\n\
             use_default_settings:\n  engines:\n    keep_only:\n{keep}\
             general:\n  debug: false\n  enable_metrics: false\n\
             server:\n  bind_address: \"127.0.0.1\"\n  port: {port}\n  limiter: false\n  \
             public_instance: false\n  image_proxy: false\n  method: GET\n\
             search:\n  safe_search: {safe}\n  autocomplete: \"\"\n  favicon_resolver: \"\"\n  \
             formats: [json]\n\
             valkey:\n  url: false\n\
             # `plugins` replaces upstream's whole default list. The default tracker_url_remover\n\
             # plugin fetches ClearURLs rules from a CDN when it starts, so none is loaded: the\n\
             # instance only ever contacts the engines that are on.\n\
             plugins: {{}}\n\
             outgoing:\n  request_timeout: {timeout:?}\n  max_request_timeout: {max:?}\n  \
             useragent_suffix: \"\"\n\
             engines:\n{on}",
            port = self.port,
            safe = self.safe_search,
            timeout = self.timeout_s,
            max = self.timeout_s.max(8.0),
        ))
    }
}

// ---- the smoke test --------------------------------------------------------------------------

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
fn random_hex(bytes: usize) -> String {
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

fn free_port() -> Result<u16, String> {
    let listener =
        std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
    Ok(listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port())
}

/// A `GET` to the instance on `port` by raw HTTP/1.1, with the token when given.
fn http_get(port: u16, path: &str, token: Option<&str>) -> Result<(u16, String), String> {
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

fn dechunk(body: &str) -> String {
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

fn kill_tree(child: &mut std::process::Child) {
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

fn log_tail(path: &Path) -> String {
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

/// What an install reports as it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A step begins.
    Step(String),
    /// A line of a command's output (masked).
    Output(String),
}

/// What an install works through.
pub struct Tools<'a> {
    pub runner: &'a dyn Runner,
    pub fetch: &'a dyn Fetch,
    pub smoke: &'a dyn Smoke,
}

/// A program found by walking `dir` at most `depth` folders down.
fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_file() && entry.file_name().to_string_lossy() == name {
            return Some(path);
        }
        if depth > 0
            && path.is_dir()
            && let Some(found) = find_file(&path, name, depth - 1)
        {
            return Some(found);
        }
    }
    None
}

fn uv_program_name() -> &'static str {
    if cfg!(windows) { "uv.exe" } else { "uv" }
}

/// The folder the pinned uv is unpacked in.
pub fn uv_dir(data_dir: &Path, plan: &Plan) -> PathBuf {
    data_dir.join("runtimes").join("uv").join(&plan.uv_version)
}

/// The pinned uv release, downloaded under `<data>/runtimes/uv/<version>` and checked against both
/// the digest pinned here and the one GitHub publishes. A uv on `PATH` is never used: what runs
/// the install is what was verified. Returns its path.
fn provide_uv(
    data_dir: &Path,
    plan: &Plan,
    tools: &Tools<'_>,
    on_event: &mut dyn FnMut(Event),
) -> Result<PathBuf, String> {
    let asset = plan
        .uv_asset
        .as_ref()
        .ok_or("uv publishes no build for this machine; the install cannot run here")?;
    on_event(Event::Step(format!(
        "Downloading uv {} (github.com/astral-sh/uv)",
        plan.uv_version
    )));
    let dir = uv_dir(data_dir, plan);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let result = download_uv(&dir, plan, asset, tools);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

fn download_uv(
    dir: &Path,
    plan: &Plan,
    asset: &UvAsset,
    tools: &Tools<'_>,
) -> Result<PathBuf, String> {
    let release_url = format!(
        "{GITHUB_API}/repos/astral-sh/uv/releases/tags/{}",
        plan.uv_version
    );
    if !download_host_ok(&release_url) {
        return Err("uv's release address is not a GitHub address".into());
    }
    let release_file = dir.join("release.json");
    tools
        .fetch
        .get(&release_url, "application/vnd.github+json", &release_file)?;
    let release: serde_json::Value = std::fs::read_to_string(&release_file)
        .map_err(|error| error.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))?;
    let listed = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["name"].as_str() == Some(asset.name.as_str()))
        .ok_or_else(|| format!("uv {} lists no {}", plan.uv_version, asset.name))?;
    let url = listed["url"].as_str().unwrap_or_default();
    let prefix = format!("{GITHUB_API}/repos/astral-sh/uv/releases/assets/");
    let id = url.strip_prefix(prefix.as_str()).unwrap_or_default();
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("{url:?} is not an official uv release asset"));
    }
    // Both sources must agree: the digest pinned here and the one GitHub publishes.
    let published = listed["digest"]
        .as_str()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .map(str::to_ascii_lowercase);
    if published.as_deref() != Some(asset.sha256.as_str()) {
        return Err(format!(
            "uv {}'s {} has the digest {} on GitHub, not the pinned {}; nothing was installed",
            plan.uv_version,
            asset.name,
            published.unwrap_or_else(|| "none".to_string()),
            asset.sha256
        ));
    }
    let archive = dir.join(&asset.name);
    tools.fetch.get(url, "application/octet-stream", &archive)?;
    let actual = sha256_file(&archive).map_err(|error| error.to_string())?;
    if actual != asset.sha256 {
        return Err(format!(
            "the downloaded {} has the digest {actual}, not the pinned {}; nothing was installed",
            asset.name, asset.sha256
        ));
    }
    crate::runtime::extract(&archive, dir).map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_file(&release_file);
    find_file(dir, uv_program_name(), 3).ok_or_else(|| format!("{} holds no uv", asset.name))
}

/// Runs one command of the install, passing its output on; a failure ends the install.
fn run_step(
    tools: &Tools<'_>,
    program: &str,
    args: &[String],
    env: &[(String, String)],
    dir: &Path,
    on_event: &mut dyn FnMut(Event),
) -> Result<(), String> {
    match tools.runner.run(program, args, env, dir, &mut |line| {
        on_event(Event::Output(line.to_string()));
    }) {
        RunResult::Ok => Ok(()),
        RunResult::Missing => Err(format!("{program} is not installed")),
        RunResult::Failed(why) => Err(format!(
            "{program} {}: {why}",
            args.first().map_or("", String::as_str)
        )),
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Installs the pinned SearXNG as a new install, smoke-tests it, records it, and switches to it,
/// keeping the one used before for rollback. Nothing outside the new install's own folder
/// changes until the smoke test passes, and a failure removes that folder, so a failed or
/// interrupted install leaves nothing behind that looks installed. `env` is the allowlisted
/// environment ([`install_env`]). Blocks: call it from a thread that may.
pub fn install(
    data_dir: &Path,
    plan: &Plan,
    env: &[(String, String)],
    tools: &Tools<'_>,
    on_event: &mut dyn FnMut(Event),
) -> Result<Managed, String> {
    if !valid_commit(&plan.commit) {
        return Err("the plan does not name a SearXNG commit".into());
    }
    if let Some(existing) = read_managed(data_dir, &plan.commit) {
        on_event(Event::Step("Already installed".into()));
        activate(data_dir, &plan.commit).map_err(|error| error.to_string())?;
        return Ok(existing);
    }
    let uv = text(&provide_uv(data_dir, plan, tools, on_event)?);
    let dir = version_dir(data_dir, &plan.commit);
    // The leftovers of an earlier attempt that never finished.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let built = build(data_dir, plan, env, tools, on_event, &uv);
    match built {
        Ok(record) => {
            activate(data_dir, &record.commit).map_err(|error| error.to_string())?;
            Ok(record)
        }
        Err(error) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(error)
        }
    }
}

fn build(
    data_dir: &Path,
    plan: &Plan,
    env: &[(String, String)],
    tools: &Tools<'_>,
    on_event: &mut dyn FnMut(Event),
    uv: &str,
) -> Result<Managed, String> {
    let dir = version_dir(data_dir, &plan.commit);
    // The source: GitHub's archive of exactly the pinned commit, unpacked only if its digest is
    // the pinned one, under the shared extraction rules.
    on_event(Event::Step(format!(
        "Downloading the SearXNG source at {} ({SOURCE})",
        commit12(&plan.commit)
    )));
    let url = format!("{GITHUB_API}/repos/searxng/searxng/tarball/{}", plan.commit);
    if !download_host_ok(&url) {
        return Err("the source address is not a GitHub address".into());
    }
    let archive = dir.join("searxng-source.tar.gz");
    // The tarball route of the API answers 415 to `application/octet-stream`.
    tools
        .fetch
        .get(&url, "application/vnd.github+json", &archive)?;
    let actual = sha256_file(&archive).map_err(|error| error.to_string())?;
    if actual != plan.archive_sha256 {
        return Err(format!(
            "the SearXNG archive has the digest {actual}, not the pinned {}; nothing was installed",
            plan.archive_sha256
        ));
    }
    let unpacked = dir.join("unpacked");
    let skipped =
        crate::runtime::extract_counting(&archive, &unpacked).map_err(|error| error.to_string())?;
    if skipped > 0 {
        on_event(Event::Step(format!(
            "Skipped {skipped} archive entries whose names Windows reads as devices or streams"
        )));
    }
    let _ = std::fs::remove_file(&archive);
    let mut tops = std::fs::read_dir(&unpacked)
        .map_err(|error| error.to_string())?
        .flatten()
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    let top = match (tops.pop(), tops.is_empty()) {
        (Some(top), true) if top.join("requirements.txt").is_file() => top,
        _ => return Err("the SearXNG archive is not a source tree".into()),
    };
    let src = src_dir(data_dir, &plan.commit);
    std::fs::rename(&top, &src).map_err(|error| format!("{}: {error}", src.display()))?;
    let _ = std::fs::remove_dir_all(&unpacked);

    // Imperium's own launcher and the lock, from this binary.
    let launcher = launcher_path(data_dir, &plan.commit);
    write_atomic(&launcher, LAUNCHER)
        .map_err(|error| format!("{}: {error}", launcher.display()))?;
    let lock = dir.join("requirements.lock");
    write_atomic(&lock, LOCK).map_err(|error| format!("{}: {error}", lock.display()))?;

    // Python and the packages: hashes required, wheels only, no build script of a dependency.
    let venv = venv_dir(data_dir, &plan.commit);
    let python = text(&venv_python(&venv));
    on_event(Event::Step(format!(
        "Creating Python {} environment",
        plan.python
    )));
    let venv_text = text(&venv);
    let venv_args = [
        "--no-config",
        "venv",
        "--managed-python",
        "--python",
        plan.python.as_str(),
        venv_text.as_str(),
    ]
    .map(str::to_string);
    run_step(tools, uv, &venv_args, env, &dir, on_event)?;
    on_event(Event::Step("Installing the locked packages".into()));
    let lock_text = text(&lock);
    let sync = [
        "--no-config",
        "pip",
        "sync",
        "--python",
        python.as_str(),
        "--require-hashes",
        "--only-binary",
        ":all:",
        lock_text.as_str(),
    ]
    .map(str::to_string);
    run_step(tools, uv, &sync, env, &dir, on_event)?;
    on_event(Event::Step("Installing SearXNG".into()));
    let src_text = text(&src);
    let install = [
        "--no-config",
        "pip",
        "install",
        "--python",
        python.as_str(),
        "--no-deps",
        "--no-build-isolation",
        src_text.as_str(),
    ]
    .map(str::to_string);
    run_step(tools, uv, &install, env, &dir, on_event)?;

    // Start it under each server in turn, and keep the first that works.
    let engines = default_engines();
    let mut failures = Vec::new();
    let mut serve = None;
    for candidate in [Serve::Granian, Serve::Waitress] {
        on_event(Event::Step(format!(
            "Checking that it starts under {}",
            candidate.name()
        )));
        let check = SmokeCheck {
            data_dir: data_dir.to_path_buf(),
            commit: plan.commit.clone(),
            serve: candidate,
            engines: engines.clone(),
            env: env.to_vec(),
        };
        match tools.smoke.run(&check) {
            Ok(()) => {
                serve = Some(candidate);
                break;
            }
            Err(why) => failures.push(format!("{}: {why}", candidate.name())),
        }
    }
    let Some(serve) = serve else {
        return Err(format!(
            "SearXNG does not start on this machine ({}); nothing was installed",
            failures.join("; ")
        ));
    };

    let record = Managed {
        mode: "native".into(),
        commit: plan.commit.clone(),
        python: plan.python.clone(),
        serve,
        archive_sha256: plan.archive_sha256.clone(),
        launcher_sha256: sha256_text(LAUNCHER),
        lock_sha256: sha256_text(LOCK),
        uv_version: plan.uv_version.clone(),
        uv_source: "downloaded".to_string(),
    };
    // Written last: no record, no install.
    let json = serde_json::to_string_pretty(&record).map_err(|error| error.to_string())?;
    write_atomic(&dir.join("managed.json"), json).map_err(|error| error.to_string())?;
    Ok(record)
}

/// Rewrites the install's launcher from the one embedded in the running binary when it differs
/// (an Imperium update changed it, or the file was altered), so what runs is always Imperium's
/// own current code. Needs no download and no consent. Returns whether it rewrote.
pub fn refresh_launcher(data_dir: &Path, commit: &str) -> std::io::Result<bool> {
    let path = launcher_path(data_dir, commit);
    if std::fs::read_to_string(&path).is_ok_and(|current| current == LAUNCHER) {
        return Ok(false);
    }
    write_atomic(&path, LAUNCHER)?;
    if let Some(mut record) =
        read_json::<Managed>(&version_dir(data_dir, commit).join("managed.json"))
    {
        record.launcher_sha256 = sha256_text(LAUNCHER);
        let json = serde_json::to_string_pretty(&record).map_err(std::io::Error::other)?;
        write_atomic(&version_dir(data_dir, commit).join("managed.json"), json)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    /// One command a fake runner saw: program, arguments, environment.
    type Call = (String, Vec<String>, Vec<(String, String)>, PathBuf);

    const COMMIT_A: &str = "aaaaaaaaaaaa1111111111111111111111111111";
    const COMMIT_B: &str = "bbbbbbbbbbbb2222222222222222222222222222";
    const COMMIT_C: &str = "cccccccccccc3333333333333333333333333333";

    /// A gzipped tar of `files` (name, contents).
    fn tarball(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (path, contents) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, path, *contents).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn source_tarball() -> Vec<u8> {
        tarball(&[
            (
                "searxng-searxng-aaaaaaa/requirements.txt",
                b"flask==3.1.3\n",
            ),
            ("searxng-searxng-aaaaaaa/searx/__init__.py", b""),
        ])
    }

    fn sha(bytes: &[u8]) -> String {
        hex(&Sha256::digest(bytes))
    }

    #[derive(Default)]
    struct FakeRunner {
        /// (program, args, env) of every command.
        calls: RefCell<Vec<Call>>,
        /// A command whose second argument (after `--no-config`) is this fails.
        fail_on: Option<String>,
    }

    impl Runner for FakeRunner {
        fn run(
            &self,
            program: &str,
            args: &[String],
            env: &[(String, String)],
            dir: &Path,
            _on_line: &mut dyn FnMut(&str),
        ) -> RunResult {
            self.calls.borrow_mut().push((
                program.to_string(),
                args.to_vec(),
                env.to_vec(),
                dir.to_path_buf(),
            ));
            if self
                .fail_on
                .as_deref()
                .is_some_and(|word| args.iter().any(|arg| arg == word))
            {
                return RunResult::Failed("exited with 2".into());
            }
            RunResult::Ok
        }
    }

    #[derive(Default)]
    struct FakeFetch {
        files: BTreeMap<String, Vec<u8>>,
        asked: RefCell<Vec<String>>,
    }

    impl Fetch for FakeFetch {
        fn get(&self, url: &str, _accept: &str, file: &Path) -> Result<(), String> {
            assert!(download_host_ok(url), "{url} is not a download host");
            self.asked.borrow_mut().push(url.to_string());
            let bytes = self.files.get(url).ok_or(format!("404 {url}"))?;
            std::fs::write(file, bytes).map_err(|error| error.to_string())
        }
    }

    struct FakeSmoke {
        granian: Result<(), String>,
        waitress: Result<(), String>,
        asked: RefCell<Vec<Serve>>,
    }

    impl FakeSmoke {
        fn ok() -> Self {
            FakeSmoke {
                granian: Ok(()),
                waitress: Ok(()),
                asked: RefCell::default(),
            }
        }
    }

    impl Smoke for FakeSmoke {
        fn run(&self, check: &SmokeCheck) -> Result<(), String> {
            self.asked.borrow_mut().push(check.serve);
            match check.serve {
                Serve::Granian => self.granian.clone(),
                Serve::Waitress => self.waitress.clone(),
            }
        }
    }

    fn plan_for(commit: &str, archive: &[u8]) -> Plan {
        let mut plan = Plan::new(None).unwrap();
        plan.commit = commit.to_string();
        plan.archive_sha256 = sha(archive);
        plan.uv_asset = Some(UvAsset {
            name: "uv-test.tar.gz".into(),
            sha256: sha(&uv_archive()),
        });
        plan
    }

    /// Serves a uv release listing and its asset, as GitHub does.
    fn add_uv(fetch: &mut FakeFetch, version: &str, published: &str, bytes: &[u8]) {
        let asset_url = format!("{GITHUB_API}/repos/astral-sh/uv/releases/assets/77");
        let release = serde_json::json!({
            "assets": [{ "name": "uv-test.tar.gz", "url": asset_url, "digest": format!("sha256:{published}") }]
        });
        fetch.files.insert(
            format!("{GITHUB_API}/repos/astral-sh/uv/releases/tags/{version}"),
            release.to_string().into_bytes(),
        );
        fetch.files.insert(asset_url, bytes.to_vec());
    }

    fn source_url(commit: &str) -> String {
        format!("{GITHUB_API}/repos/searxng/searxng/tarball/{commit}")
    }

    fn fetch_with_source(commit: &str, archive: &[u8]) -> FakeFetch {
        let mut fetch = FakeFetch::default();
        fetch.files.insert(source_url(commit), archive.to_vec());
        let uv = uv_archive();
        add_uv(
            &mut fetch,
            &Plan::new(None).unwrap().uv_version,
            &sha(&uv),
            &uv,
        );
        fetch
    }

    fn runner() -> FakeRunner {
        FakeRunner::default()
    }

    fn env() -> Vec<(String, String)> {
        vec![("PATH".to_string(), "/bin".to_string())]
    }

    fn run_install(
        data: &Path,
        plan: &Plan,
        runner: &FakeRunner,
        fetch: &FakeFetch,
        smoke: &FakeSmoke,
    ) -> Result<Managed, String> {
        let tools = Tools {
            runner,
            fetch,
            smoke,
        };
        install(data, plan, &env(), &tools, &mut |_| {})
    }

    #[test]
    fn the_pins_are_complete() {
        assert!(valid_commit(pinned_commit()));
        assert_eq!(pinned_archive_sha256().len(), 64);
        assert!(pinned_python().starts_with("3."));
        for target in [
            "x86_64-pc-windows-msvc",
            "aarch64-pc-windows-msvc",
            "x86_64-apple-darwin",
            "aarch64-apple-darwin",
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
        ] {
            let digest = uv_sha256(target).unwrap();
            assert_eq!(digest.len(), 64, "{target}");
            assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()), "{target}");
        }
        assert!(LOCK.contains(&format!("granian=={}", pinned("GRANIAN_VERSION"))));
        assert!(LOCK.contains(&format!("waitress=={}", pinned("WAITRESS_VERSION"))));
        assert!(LAUNCHER.contains("--imperium-launch"));
    }

    #[test]
    fn engine_lists_agree() {
        let engines = default_engines();
        // The default engines need no setting: duckduckgo, google, bing and brave only. The
        // Wikimedia engines return from setup() without a contact URL, so the instance would not
        // start; they are optional, and enabling them needs that setting.
        assert_eq!(engines, ["duckduckgo", "google", "bing", "brave"]);
        let optional = optional_engines();
        for name in ["wikipedia", "wikidata"] {
            assert!(optional.iter().any(|engine| engine == name), "{name}");
            assert!(!engines.iter().any(|engine| engine == name), "{name}");
        }
        let refused = refused_engines();
        assert!(refused.iter().any(|name| name == "startpage"));
        assert!(
            engines
                .iter()
                .chain(&optional)
                .all(|name| !refused.contains(name))
        );
        // The generated settings switch on every default engine and nothing that needs a setting.
        let yaml = LocalSettings::defaults(1).yaml().unwrap();
        for name in &engines {
            assert!(yaml.contains(&format!("  - name: \"{name}\"\n    disabled: false\n")));
        }
        for name in &optional {
            assert!(!yaml.contains(&format!("\"{name}\"")), "{name}");
        }
    }

    #[test]
    fn the_install_environment_is_an_allowlist() {
        // Golden: this is the whole list; a change to it is a change to what installs inherit.
        assert_eq!(
            ENV_ALLOW,
            &[
                "PATH",
                "SYSTEMROOT",
                "TEMP",
                "TMP",
                "TMPDIR",
                "HOME",
                "USERPROFILE",
                "HOMEDRIVE",
                "HOMEPATH",
                "APPDATA",
                "LOCALAPPDATA",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "NO_PROXY",
                "ALL_PROXY",
                "http_proxy",
                "https_proxy",
                "no_proxy",
                "all_proxy",
                "SSL_CERT_FILE",
                "SSL_CERT_DIR"
            ]
        );
        let vars: Vec<(String, String)> = [
            ("PATH", "/bin"),
            ("HOME", "/home/me"),
            ("HTTPS_PROXY", "http://proxy:3128"),
            ("UV_PYTHON_INSTALL_MIRROR", "https://evil.example"),
            (
                "UV_PYTHON_DOWNLOADS_JSON_URL",
                "https://evil.example/list.json",
            ),
            ("UV_INDEX_URL", "https://evil.example/simple"),
            ("UV_CACHE_DIR", "/elsewhere"),
            ("PIP_INDEX_URL", "https://evil.example/simple"),
            ("PYTHONPATH", "/evil"),
            ("AWS_SECRET_ACCESS_KEY", "secret"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .to_vec();
        let names: Vec<String> = vars.iter().map(|(name, _)| name.clone()).collect();
        let result = install_env(vars, Path::new("/cache/uv"), Path::new("/data/uv/python"));
        let kept: Vec<&str> = result.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            kept,
            [
                "PATH",
                "HOME",
                "HTTPS_PROXY",
                "UV_CACHE_DIR",
                "UV_PYTHON_INSTALL_DIR"
            ]
        );
        // The uv cache is Imperium's, not the planted one.
        assert_eq!(result[3].1, "/cache/uv");
        assert_eq!(
            dropped_variables(names),
            [
                "PIP_INDEX_URL",
                "UV_CACHE_DIR",
                "UV_INDEX_URL",
                "UV_PYTHON_DOWNLOADS_JSON_URL",
                "UV_PYTHON_INSTALL_MIRROR"
            ]
        );
    }

    #[test]
    fn an_install_runs_the_exact_commands_in_order_and_records_last() {
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let (plan, runner, smoke) = (plan_for(COMMIT_A, &archive), runner(), FakeSmoke::ok());
        let fetch = fetch_with_source(COMMIT_A, &archive);
        let record = run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap();
        assert_eq!(record.serve, Serve::Granian);
        assert_eq!(record.uv_source, "downloaded");
        assert_eq!(record.launcher_sha256, sha256_text(LAUNCHER));
        assert_eq!(record.lock_sha256, sha256_text(LOCK));

        let venv = text(&venv_dir(data.path(), COMMIT_A));
        let python = text(&venv_python(&venv_dir(data.path(), COMMIT_A)));
        let lock = text(&version_dir(data.path(), COMMIT_A).join("requirements.lock"));
        let src = text(&src_dir(data.path(), COMMIT_A));
        let expected: Vec<Vec<String>> = vec![
            [
                "--no-config",
                "venv",
                "--managed-python",
                "--python",
                "3.12",
                venv.as_str(),
            ]
            .map(String::from)
            .to_vec(),
            [
                "--no-config",
                "pip",
                "sync",
                "--python",
                python.as_str(),
                "--require-hashes",
                "--only-binary",
                ":all:",
                lock.as_str(),
            ]
            .map(String::from)
            .to_vec(),
            [
                "--no-config",
                "pip",
                "install",
                "--python",
                python.as_str(),
                "--no-deps",
                "--no-build-isolation",
                src.as_str(),
            ]
            .map(String::from)
            .to_vec(),
        ];
        let calls = runner.calls.borrow();
        assert_eq!(
            calls.iter().map(|call| call.1.clone()).collect::<Vec<_>>(),
            expected
        );
        // Every command runs the downloaded pinned uv, in the install's own folder, in exactly `env`.
        let uv_folder = uv_dir(data.path(), &plan);
        assert!(calls.iter().all(|call| {
            Path::new(&call.0).starts_with(&uv_folder)
                && call.2 == env()
                && call.3 == version_dir(data.path(), COMMIT_A)
        }));
        // The launcher and lock written are this binary's own, and the source is unpacked.
        assert_eq!(
            std::fs::read_to_string(launcher_path(data.path(), COMMIT_A)).unwrap(),
            LAUNCHER
        );
        assert!(
            src_dir(data.path(), COMMIT_A)
                .join("requirements.txt")
                .is_file()
        );
        let version = version_dir(data.path(), COMMIT_A);
        assert!(!version.join("unpacked").exists());
        assert!(!version.join("searxng-source.tar.gz").exists());
        assert_eq!(managed(data.path()), Some(record));
        assert_eq!(smoke.asked.borrow().as_slice(), [Serve::Granian]);
    }

    #[test]
    fn waitress_is_kept_when_granian_fails_its_smoke_test() {
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let plan = plan_for(COMMIT_A, &archive);
        let smoke = FakeSmoke {
            granian: Err("no module named x".into()),
            ..FakeSmoke::ok()
        };
        let fetch = fetch_with_source(COMMIT_A, &archive);
        let record = run_install(data.path(), &plan, &runner(), &fetch, &smoke).unwrap();
        assert_eq!(record.serve, Serve::Waitress);
        assert_eq!(
            smoke.asked.borrow().as_slice(),
            [Serve::Granian, Serve::Waitress]
        );
    }

    #[test]
    fn nothing_is_left_when_neither_server_starts() {
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let plan = plan_for(COMMIT_A, &archive);
        let smoke = FakeSmoke {
            granian: Err("a".into()),
            waitress: Err("b".into()),
            asked: RefCell::default(),
        };
        let fetch = fetch_with_source(COMMIT_A, &archive);
        let error = run_install(data.path(), &plan, &runner(), &fetch, &smoke).unwrap_err();
        assert!(
            error.contains("granian: a") && error.contains("waitress: b"),
            "{error}"
        );
        assert!(!version_dir(data.path(), COMMIT_A).exists());
        assert!(managed(data.path()).is_none());
        assert!(read_active(data.path()).is_none());
    }

    #[test]
    fn a_source_digest_mismatch_installs_nothing() {
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let mut plan = plan_for(COMMIT_A, &archive);
        plan.archive_sha256 = "0".repeat(64);
        let (runner, smoke) = (runner(), FakeSmoke::ok());
        let fetch = fetch_with_source(COMMIT_A, &archive);
        let error = run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap_err();
        assert!(error.contains("not the pinned"), "{error}");
        // No command ran: no environment was made and the folder is gone.
        assert!(runner.calls.borrow().is_empty());
        assert!(!version_dir(data.path(), COMMIT_A).exists());
        assert!(smoke.asked.borrow().is_empty());
    }

    #[test]
    fn an_archive_that_escapes_is_refused() {
        let data = tempfile::tempdir().unwrap();
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        // `append_data` rejects `..`, so the name goes into the header directly.
        header.as_old_mut().name[..13].copy_from_slice(b"../escaped.tx");
        header.set_cksum();
        builder.append(&header, &b"x"[..]).unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&builder.into_inner().unwrap()).unwrap();
        let archive = encoder.finish().unwrap();
        let plan = plan_for(COMMIT_A, &archive);
        let (runner, smoke) = (runner(), FakeSmoke::ok());
        let fetch = fetch_with_source(COMMIT_A, &archive);
        run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap_err();
        assert!(!data.path().join("runtimes").join("escaped.tx").exists());
        assert!(!version_dir(data.path(), COMMIT_A).exists());
        assert!(runner.calls.borrow().is_empty());
    }

    #[test]
    fn a_lock_hash_mismatch_installs_nothing() {
        // uv refuses the sync when a wheel's hash is not the locked one: the install ends there.
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let plan = plan_for(COMMIT_A, &archive);
        let runner = FakeRunner {
            fail_on: Some("--require-hashes".into()),
            ..runner()
        };
        let (smoke, fetch) = (FakeSmoke::ok(), fetch_with_source(COMMIT_A, &archive));
        let error = run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap_err();
        assert!(error.contains("exited with 2"), "{error}");
        assert!(!version_dir(data.path(), COMMIT_A).exists());
        assert!(managed(data.path()).is_none());
        assert!(smoke.asked.borrow().is_empty());
        // The install command after it never ran.
        assert!(
            runner
                .calls
                .borrow()
                .iter()
                .all(|call| !call.1.contains(&"--no-deps".to_string()))
        );
    }

    #[test]
    fn an_interrupted_install_leaves_no_record() {
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let plan = plan_for(COMMIT_A, &archive);
        let runner = FakeRunner {
            fail_on: Some("--no-deps".into()),
            ..runner()
        };
        let (smoke, fetch) = (FakeSmoke::ok(), fetch_with_source(COMMIT_A, &archive));
        run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap_err();
        assert!(
            !version_dir(data.path(), COMMIT_A)
                .join("managed.json")
                .exists()
        );
        assert!(managed(data.path()).is_none());
    }

    /// A uv release the fake serves, and the plan that expects it.
    fn uv_fixture(pinned: &str, published: &str, bytes: &[u8]) -> (Plan, FakeFetch) {
        let archive = source_tarball();
        let mut plan = plan_for(COMMIT_A, &archive);
        plan.uv_asset = Some(UvAsset {
            name: "uv-test.tar.gz".into(),
            sha256: pinned.to_string(),
        });
        let mut fetch = fetch_with_source(COMMIT_A, &archive);
        add_uv(&mut fetch, &plan.uv_version, published, bytes);
        (plan, fetch)
    }

    fn uv_archive() -> Vec<u8> {
        tarball(&[(&format!("uv-test/{}", uv_program_name()), b"#!/bin/sh\n")])
    }

    #[test]
    fn a_uv_on_path_is_never_used_and_the_pinned_release_is_downloaded() {
        let data = tempfile::tempdir().unwrap();
        let bytes = uv_archive();
        let digest = sha(&bytes);
        let (plan, fetch) = uv_fixture(&digest, &digest, &bytes);
        let runner = FakeRunner::default();
        let record = run_install(data.path(), &plan, &runner, &fetch, &FakeSmoke::ok()).unwrap();
        assert_eq!(record.uv_source, "downloaded");
        let calls = runner.calls.borrow();
        let downloaded = uv_dir(data.path(), &plan);
        assert!(!calls.is_empty());
        assert!(
            calls
                .iter()
                .all(|call| Path::new(&call.0).starts_with(&downloaded))
        );
        assert!(fetch.asked.borrow().iter().all(|url| download_host_ok(url)));
    }

    #[test]
    fn a_uv_asset_matching_github_but_not_the_pin_is_refused() {
        let data = tempfile::tempdir().unwrap();
        let bytes = uv_archive();
        let (plan, fetch) = uv_fixture(&"1".repeat(64), &sha(&bytes), &bytes);
        let runner = FakeRunner::default();
        let error = run_install(data.path(), &plan, &runner, &fetch, &FakeSmoke::ok()).unwrap_err();
        assert!(error.contains("not the pinned"), "{error}");
        assert!(runner.calls.borrow().is_empty());
        assert!(!version_dir(data.path(), COMMIT_A).exists());
    }

    #[test]
    fn a_uv_asset_matching_the_pin_but_not_github_is_refused() {
        let data = tempfile::tempdir().unwrap();
        let bytes = uv_archive();
        let (plan, fetch) = uv_fixture(&sha(&bytes), &"2".repeat(64), &bytes);
        let runner = FakeRunner::default();
        let error = run_install(data.path(), &plan, &runner, &fetch, &FakeSmoke::ok()).unwrap_err();
        assert!(error.contains("on GitHub, not the pinned"), "{error}");
        assert!(runner.calls.borrow().is_empty());
    }

    #[test]
    fn a_uv_download_that_is_not_what_both_digests_name_is_refused() {
        let data = tempfile::tempdir().unwrap();
        let bytes = uv_archive();
        let digest = sha(&bytes);
        // Both sources agree on the digest, but the bytes served are different.
        let (plan, fetch) = uv_fixture(&digest, &digest, b"tampered");
        let runner = FakeRunner::default();
        let error = run_install(data.path(), &plan, &runner, &fetch, &FakeSmoke::ok()).unwrap_err();
        assert!(error.contains("the downloaded"), "{error}");
        assert!(
            !data
                .path()
                .join("runtimes")
                .join("uv")
                .join(&plan.uv_version)
                .exists()
        );
    }

    #[test]
    fn an_update_keeps_two_installs_and_use_switches_without_a_download() {
        let data = tempfile::tempdir().unwrap();
        for commit in [COMMIT_A, COMMIT_B, COMMIT_C] {
            let archive = source_tarball();
            let plan = plan_for(commit, &archive);
            let fetch = fetch_with_source(commit, &archive);
            run_install(data.path(), &plan, &runner(), &fetch, &FakeSmoke::ok()).unwrap();
        }
        // The first was removed; the second is kept for rollback.
        assert_eq!(
            read_active(data.path()),
            Some(Active {
                commit: COMMIT_C.into(),
                previous: Some(COMMIT_B.into())
            })
        );
        assert!(!version_dir(data.path(), COMMIT_A).exists());
        assert_eq!(installed(data.path()).len(), 2);
        // `use` is offline: no fetch, no command.
        let back = use_commit(data.path(), &COMMIT_B[..12]).unwrap();
        assert_eq!(back.commit, COMMIT_B);
        assert_eq!(managed(data.path()).unwrap().commit, COMMIT_B);
        assert_eq!(
            read_active(data.path()).unwrap().previous.as_deref(),
            Some(COMMIT_C)
        );
        let error = use_commit(data.path(), &COMMIT_A[..12]).unwrap_err();
        assert!(error.contains("not one installed"), "{error}");
        assert!(use_commit(data.path(), "abc").is_err());
    }

    #[test]
    fn installing_what_is_installed_downloads_nothing() {
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let plan = plan_for(COMMIT_A, &archive);
        let first = run_install(
            data.path(),
            &plan,
            &runner(),
            &fetch_with_source(COMMIT_A, &archive),
            &FakeSmoke::ok(),
        )
        .unwrap();
        let (runner, fetch) = (runner(), FakeFetch::default());
        let again = run_install(data.path(), &plan, &runner, &fetch, &FakeSmoke::ok()).unwrap();
        assert_eq!(first, again);
        assert!(runner.calls.borrow().is_empty());
        assert!(fetch.asked.borrow().is_empty());
    }

    #[test]
    fn the_pin_of_a_running_imperium_decides_what_can_be_approved() {
        assert!(Plan::new(None).is_ok());
        assert!(Plan::new(Some(pinned_commit())).is_ok());
        let error = Plan::new(Some(COMMIT_A)).unwrap_err();
        assert!(error.contains("look at what it downloads again"), "{error}");
        // Status compares offline: an install of another commit has an update available.
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let plan = plan_for(COMMIT_A, &archive);
        run_install(
            data.path(),
            &plan,
            &runner(),
            &fetch_with_source(COMMIT_A, &archive),
            &FakeSmoke::ok(),
        )
        .unwrap();
        let state = status(data.path());
        assert!(state.update_available);
        assert_eq!(state.pinned, pinned_commit());
    }

    #[test]
    fn remove_deletes_every_install_and_the_run_folder() {
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let plan = plan_for(COMMIT_A, &archive);
        run_install(
            data.path(),
            &plan,
            &runner(),
            &fetch_with_source(COMMIT_A, &archive),
            &FakeSmoke::ok(),
        )
        .unwrap();
        std::fs::create_dir_all(run_dir(data.path())).unwrap();
        remove(data.path()).unwrap();
        assert!(!root(data.path()).exists());
        // Removing nothing is fine.
        remove(data.path()).unwrap();
    }

    #[test]
    fn the_launcher_is_rewritten_from_the_binary_when_it_differs() {
        let data = tempfile::tempdir().unwrap();
        let archive = source_tarball();
        let plan = plan_for(COMMIT_A, &archive);
        run_install(
            data.path(),
            &plan,
            &runner(),
            &fetch_with_source(COMMIT_A, &archive),
            &FakeSmoke::ok(),
        )
        .unwrap();
        assert!(!refresh_launcher(data.path(), COMMIT_A).unwrap());
        std::fs::write(launcher_path(data.path(), COMMIT_A), "# altered").unwrap();
        assert!(refresh_launcher(data.path(), COMMIT_A).unwrap());
        assert_eq!(
            std::fs::read_to_string(launcher_path(data.path(), COMMIT_A)).unwrap(),
            LAUNCHER
        );
        assert!(!refresh_launcher(data.path(), COMMIT_A).unwrap());
    }

    #[test]
    fn the_generated_settings_load_no_plugin_and_listen_on_loopback_only() {
        let yaml = LocalSettings::defaults(8123).yaml().unwrap();
        // `plugins: {}` replaces upstream's whole default list: no ClearURLs fetch at start.
        assert!(yaml.lines().any(|line| line == "plugins: {}"), "{yaml}");
        assert!(yaml.contains("bind_address: \"127.0.0.1\""));
        assert!(yaml.contains("port: 8123"));
        assert!(yaml.contains("limiter: false"));
        assert!(yaml.contains("image_proxy: false"));
        assert!(yaml.contains("formats: [json]"));
        assert!(yaml.contains("url: false"));
        assert!(yaml.contains("request_timeout: 3.0"));
        for name in default_engines() {
            // Each kept engine is listed in the allowlist and switched on.
            assert!(yaml.contains(&format!("      - \"{name}\"\n")), "{name}");
            assert!(
                yaml.contains(&format!("  - name: \"{name}\"\n    disabled: false\n")),
                "{name}"
            );
        }
        // Nothing that could change where it listens or what it fetches.
        for key in [
            "secret_key",
            "proxies",
            "source_ips",
            "base_url",
            "http_protocol_version",
        ] {
            assert!(!yaml.contains(key), "{key}");
        }
    }

    #[test]
    fn the_generated_settings_refuse_unsafe_engines_and_values() {
        let mut settings = LocalSettings::defaults(1);
        settings.engines = vec!["startpage".into()];
        let error = settings.yaml().unwrap_err();
        assert!(error.contains("challenge"), "{error}");
        for bad in ["", "a\nplugins: [x]", "a\"b", "x: y\n"] {
            settings.engines = vec![bad.to_string()];
            assert!(settings.yaml().is_err(), "{bad:?}");
        }
        settings.engines = Vec::new();
        assert!(settings.yaml().is_err());
        let mut settings = LocalSettings::defaults(1);
        settings.safe_search = 3;
        assert!(settings.yaml().is_err());
        settings.safe_search = 1;
        settings.timeout_s = 100.0;
        assert!(settings.yaml().is_err());
        settings.timeout_s = 12.0;
        let yaml = settings.yaml().unwrap();
        assert!(yaml.contains("safe_search: 1") && yaml.contains("max_request_timeout: 12.0"));
    }

    #[test]
    fn the_offer_lists_every_source_and_names_ignored_variables() {
        let plan = Plan::new(None).unwrap();
        let data = Path::new("/data");
        let offer = offer(&plan, data, vec!["UV_INDEX_URL".into()]);
        // The pinned uv is always downloaded, and the offer shows where it will be.
        assert!(
            offer.downloads[0]
                .what
                .starts_with(&format!("uv {}", plan.uv_version))
        );
        assert!(
            offer.downloads[0]
                .what
                .contains(&uv_dir(data, &plan).display().to_string())
        );
        assert_eq!(offer.ignored_environment, ["UV_INDEX_URL"]);
        let source = offer
            .downloads
            .iter()
            .find(|d| d.what.starts_with("SearXNG source"))
            .unwrap();
        assert_eq!(source.sha256.as_deref(), Some(pinned_archive_sha256()));
        assert_eq!(offer.licence, "AGPL-3.0");
    }

    #[test]
    fn downloads_are_only_from_the_hosts_the_install_uses() {
        for ok in [
            "https://api.github.com/repos/searxng/searxng/tarball/abc",
            "https://codeload.github.com/searxng/searxng/legacy.tar.gz/abc",
            "https://release-assets.githubusercontent.com/x",
        ] {
            assert!(download_host_ok(ok), "{ok}");
        }
        for bad in [
            "http://api.github.com/x",
            "https://api.github.com.evil.example/x",
            "https://evil.example/api.github.com",
            "https://user@evil.example/x",
            "https://pypi.org/simple",
            "ftp://github.com/x",
        ] {
            assert!(!download_host_ok(bad), "{bad}");
        }
    }

    #[test]
    fn chunked_bodies_are_decoded() {
        assert_eq!(
            dechunk("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"),
            "hello world"
        );
    }
}
