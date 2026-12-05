//! Resource caps at the daemon: where the units will live (decided at start, before the lock),
//! the effective caps, and the record of every change to them.
//!
//! Three files under `<data>`:
//!
//! - `limits-status.json`: what `imperium limits status` reports (the mechanism, the cgroup root,
//!   the effective caps);
//! - `limits-seen.json`: the effective caps and mechanism the daemon last ran with, so a raised
//!   cap or a changed `limits.mode` is noticed whatever its source (a tier-0 command editing
//!   `config.toml` included: not prevented, never silent);
//! - `limits-journal.json`: one entry for every start and every announced change, with its source.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use imperium_api::time::unix_ms;
use imperium_config::{Effective, LimitsStatus, Paths};
use imperium_limits::{
    Mechanism,
    delegation::{Outcome, Via},
};
use serde::{Deserialize, Serialize};

/// Most journal entries kept.
const KEEP: usize = 500;
/// How often the settings files are checked for a change made behind the daemon's back.
const WATCH: Duration = Duration::from_secs(5);

#[derive(Debug, Serialize, Deserialize)]
struct Seen {
    mechanism: String,
    root: Option<String>,
    effective: Effective,
}

/// One line of the journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub at_unix_ms: u64,
    /// `start` or `raised`.
    pub kind: String,
    /// What made the change: `start`, `config.set from process 4242`, `a file changed while
    /// running`, an environment variable.
    pub source: String,
    pub summary: String,
}

/// The daemon's caps: the mechanism chosen at start and the effective values now.
pub struct LimitsState {
    paths: Paths,
    outcome: Outcome,
    started_unix_ms: u64,
    inner: Mutex<Inner>,
}

struct Inner {
    effective: Effective,
    ram_bytes: u64,
    files: Vec<Option<(SystemTime, u64)>>,
}

static STATE: OnceLock<Arc<LimitsState>> = OnceLock::new();

/// Whether this daemon honours `IMPERIUM_CGROUP_ROOT`: only one that was not started on demand
/// (`--exit-when-idle`), because an on-demand start can inherit the environment of whatever
/// started it.
#[must_use]
pub fn configured_root(on_demand: bool) -> Option<PathBuf> {
    if on_demand {
        return None;
    }
    std::env::var_os("IMPERIUM_CGROUP_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The mechanism and root, chosen before the daemon takes its lock.
#[must_use]
pub fn bootstrap(on_demand: bool) -> Outcome {
    let outcome = imperium_limits::delegation::bootstrap_for(configured_root(on_demand));
    match outcome.mechanism {
        Mechanism::Cgroup => tracing::info!(
            root = ?outcome.root,
            "resource caps: units live in a delegated cgroup"
        ),
        other => tracing::info!(
            mechanism = other.as_str(),
            reasons = ?outcome.reasons,
            "resource caps: no delegated cgroup"
        ),
    }
    outcome
}

fn gaps(mechanism: Mechanism) -> Vec<String> {
    match mechanism {
        Mechanism::Job => vec!["tasks (Windows counts processes)".to_owned()],
        Mechanism::Cgroup => vec!["processes (Linux counts tasks, threads included)".to_owned()],
        Mechanism::RlimitPoll => vec![
            "cpu caps (no cgroup)".to_owned(),
            "session and total caps (no cgroup)".to_owned(),
        ],
        Mechanism::Poll => vec![
            "cpu caps (macOS has no hard cap)".to_owned(),
            "session and total caps (a later stage)".to_owned(),
        ],
    }
}

fn via_text(via: &Option<Via>) -> Option<String> {
    via.as_ref().map(|via| match via {
        Via::Delegated => "already delegated".to_owned(),
        Via::Scope(name) => format!("scope {name}"),
        Via::Configured => "IMPERIUM_CGROUP_ROOT".to_owned(),
    })
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_json<T: Serialize>(path: &std::path::Path, value: &T) {
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temp = path.with_extension("json.tmp");
        std::fs::write(
            &temp,
            serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&temp, path)
    };
    if let Err(error) = write() {
        tracing::warn!(path = %path.display(), %error, "could not write a limits file");
    }
}

impl LimitsState {
    fn journal_path(&self) -> PathBuf {
        self.paths.data_dir().join("limits-journal.json")
    }

    fn seen_path(&self) -> PathBuf {
        self.paths.data_dir().join("limits-seen.json")
    }

    /// Appends to the journal and logs it where a person looks.
    fn journal(&self, kind: &str, source: &str, summary: String) {
        tracing::warn!(kind, source, "resource caps: {summary}");
        let path = self.journal_path();
        let mut entries: Vec<Entry> = read_json(&path).unwrap_or_default();
        entries.push(Entry {
            at_unix_ms: unix_ms(),
            kind: kind.to_owned(),
            source: source.to_owned(),
            summary,
        });
        if entries.len() > KEEP {
            entries.drain(..entries.len() - KEEP);
        }
        write_json(&path, &entries);
    }

    fn load(paths: &Paths) -> Option<(Effective, u64)> {
        let config = imperium_config::load(paths, None, std::env::vars()).ok()?;
        let settings = config.settings().ok()?;
        let ram = imperium_config::ram_for(settings.hardware.ram_mb);
        Some((settings.limits.effective(ram), ram))
    }

    fn file_stamps(paths: &Paths) -> Vec<Option<(SystemTime, u64)>> {
        [paths.user_config_file(), paths.app_models_file()]
            .iter()
            .map(|file| {
                let meta = std::fs::metadata(file).ok()?;
                Some((meta.modified().ok()?, meta.len()))
            })
            .collect()
    }

    fn write_status(&self, inner: &Inner) {
        let status = LimitsStatus {
            pid: std::process::id(),
            mechanism: self.outcome.mechanism.as_str().to_owned(),
            root: self
                .outcome
                .root
                .as_ref()
                .map(|root| root.display().to_string()),
            via: via_text(&self.outcome.via),
            reasons: self.outcome.reasons.clone(),
            ram_bytes: inner.ram_bytes,
            started_unix_ms: self.started_unix_ms,
            not_enforced: gaps(self.outcome.mechanism),
            effective: inner.effective.clone(),
        };
        write_json(
            &imperium_config::limits_status_file(self.paths.data_dir()),
            &status,
        );
    }

    /// Records this start (the mechanism and root, and anything raised since the last one) and
    /// publishes the status. Returns the state, also reachable through [`state`].
    pub fn start(paths: &Paths, outcome: Outcome) -> Option<Arc<Self>> {
        let (effective, ram_bytes) = Self::load(paths)?;
        let state = Arc::new(Self {
            paths: paths.clone(),
            outcome,
            started_unix_ms: unix_ms(),
            inner: Mutex::new(Inner {
                effective: effective.clone(),
                ram_bytes,
                files: Self::file_stamps(paths),
            }),
        });
        let mechanism = state.outcome.mechanism.as_str().to_owned();
        let root = state
            .outcome
            .root
            .as_ref()
            .map(|root| root.display().to_string());
        state.journal(
            "start",
            "start",
            format!(
                "mechanism {mechanism}{}{}",
                root.as_ref()
                    .map(|root| format!(", root {root}"))
                    .unwrap_or_default(),
                via_text(&state.outcome.via)
                    .map(|via| format!(" ({via})"))
                    .unwrap_or_default()
            ),
        );
        if let Some(seen) = read_json::<Seen>(&state.seen_path()) {
            if seen.mechanism != mechanism || seen.root != root {
                state.journal(
                    "start",
                    "start",
                    format!(
                        "the mechanism changed since the last start: {} {} -> {mechanism} {}",
                        seen.mechanism,
                        seen.root.as_deref().unwrap_or("(no cgroup)"),
                        root.as_deref().unwrap_or("(no cgroup)")
                    ),
                );
            }
            let raised = effective.raised_over(&seen.effective);
            if !raised.is_empty() {
                state.journal(
                    "raised",
                    "the settings changed between starts (a file or an environment variable)",
                    raised.join("; "),
                );
            }
        }
        write_json(
            &state.seen_path(),
            &Seen {
                mechanism,
                root,
                effective,
            },
        );
        state.write_status(&state.inner.lock().unwrap_or_else(PoisonError::into_inner));
        Some(state)
    }

    /// The caps in force now.
    #[must_use]
    pub fn effective(&self) -> Effective {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .effective
            .clone()
    }

    /// Reads the settings again; a raised cap or a changed mode is announced with `source`.
    /// Running units keep their caps; units started afterwards get the new ones.
    pub fn refresh(&self, source: &str) {
        let Some((effective, ram_bytes)) = Self::load(&self.paths) else {
            return;
        };
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.files = Self::file_stamps(&self.paths);
        if effective == inner.effective && ram_bytes == inner.ram_bytes {
            return;
        }
        let raised = effective.raised_over(&inner.effective);
        inner.effective = effective.clone();
        inner.ram_bytes = ram_bytes;
        write_json(
            &self.seen_path(),
            &Seen {
                mechanism: self.outcome.mechanism.as_str().to_owned(),
                root: self
                    .outcome
                    .root
                    .as_ref()
                    .map(|root| root.display().to_string()),
                effective,
            },
        );
        self.write_status(&inner);
        drop(inner);
        if !raised.is_empty() {
            self.journal("raised", source, raised.join("; "));
        }
    }

    /// Whether `config.toml` or the app settings file changed since they were last read.
    fn files_changed(&self) -> bool {
        let now = Self::file_stamps(&self.paths);
        now != self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .files
    }
}

/// Keeps `state` for the daemon's life and checks the settings files every few seconds for a
/// change made behind its back (a command editing `config.toml`): the change applies to new
/// units and is announced like any other.
pub fn install(state: Arc<LimitsState>) {
    if STATE.set(Arc::clone(&state)).is_err() {
        return;
    }
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(WATCH);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if state.files_changed() {
                let state = Arc::clone(&state);
                let _ = tokio::task::spawn_blocking(move || {
                    state.refresh("a settings file changed while the daemon ran");
                })
                .await;
            }
        }
    });
}

/// The daemon's caps, once it has started them.
#[must_use]
pub fn state() -> Option<&'static Arc<LimitsState>> {
    STATE.get()
}

/// A setting changed through `config.set` (`peer` is the caller's process id when known).
pub(crate) fn config_changed(key: &str, peer: Option<u32>) {
    if key != "limits" && !key.starts_with("limits.") && key != "hardware.ram_mb" {
        return;
    }
    if let Some(state) = state() {
        let source = match peer {
            Some(pid) => format!("config.set {key} from process {pid}"),
            None => format!("config.set {key}"),
        };
        state.refresh(&source);
    }
}

/// The journal, oldest first.
#[must_use]
pub fn journal(paths: &Paths) -> Vec<Entry> {
    read_json(&paths.data_dir().join("limits-journal.json")).unwrap_or_default()
}
