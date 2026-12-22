//! The managed local SearXNG, run by the daemon: the search provider `local`.
//!
//! The first search that reaches the provider starts the server the user installed
//! (`imperium_local::searxng_env`); searches that arrive meanwhile wait for that one start. It
//! runs in a cap unit of the `search` class, stops when it is not used, and starts again at the
//! next search. One that keeps failing is left alone after [`MAX_FAILURES`] times.
//!
//! **The token.** The server listens on loopback and answers a search only with the token of this
//! launch, which it gets in its environment. The port is chosen here and bound by the server a
//! moment later, so another program could take it in between, answer `/healthz` and wait for the
//! token. So once `/healthz` answers, and before the token is sent anywhere, the operating
//! system's socket table must say that every listener on the port belongs to the process started
//! here or to a descendant of it. Whatever cannot be established is a refusal.
//!
//! **Leftovers.** A daemon that is killed cannot stop its server (on Unix a child outlives its
//! parent), so each launch is written to `run/instance.json` and the next daemon stops what is
//! left. It stops a process only when its id, its start time, the launch id and the launcher's
//! absolute path in its command line are all the recorded ones; never by name.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use imperium_local::searxng_env::{self, LocalSettings, Managed};
use imperium_tools::{CapClass, CapScope, Ended, RunSpec, SPAWNED_MARK, SpawnIo, Supervised};
use imperium_web::{LocalEndpoint, LocalEndpointFuture, LocalInstance, WebError};
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tokio::process::Command;
use tokio::sync::watch;

use crate::DaemonState;

/// What notices and the resource monitor call the server.
const LABEL: &str = "local search";
/// The option that marks the server's command line with its launch id.
const LAUNCH_OPTION: &str = "--imperium-launch";
/// Ports tried before a start gives up.
const PORT_TRIES: usize = 3;
/// Failures within [`Timings::window`] after which the server is not started again.
const MAX_FAILURES: usize = 3;
/// How often a starting server is asked whether it is healthy.
const HEALTH_POLL: Duration = Duration::from_millis(250);
/// Longest wait for one answer of a starting server: its first request loads SearXNG.
const HEALTH_ANSWER: Duration = Duration::from_secs(10);
/// Longest wait for a stopped server to end.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// How much of the end of the log an error shows.
const TAIL_BYTES: u64 = 16 * 1024;
const TAIL_LINES: usize = 12;

const NOT_INSTALLED: &str = "local search is not installed, so this search did not run: do not \
    retry it. Ask the user to install it, or to choose another search provider in Settings, Web";
const SQUATTED: &str = "another program is listening on the port local search chose, so the \
    server was stopped and nothing was sent to that program; the next search tries another port";
const STOPPING: &str = "the daemon is stopping";

/// How long things may take.
#[derive(Debug, Clone, Copy)]
struct Timings {
    /// From the start to the first healthy answer, the first time and after that.
    first_start: Duration,
    start: Duration,
    /// Without a search for this long the server stops; zero keeps it running.
    idle: Duration,
    /// [`MAX_FAILURES`] within this long stop further starts.
    window: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Timings {
            first_start: Duration::from_secs(60),
            start: Duration::from_secs(20),
            idle: Duration::from_secs(30 * 60),
            window: Duration::from_secs(10 * 60),
        }
    }
}

type PickPort = Box<dyn Fn() -> Result<u16, String> + Send + Sync>;
/// A program, the arguments before the server's own, and more environment.
type StandIn = (PathBuf, Vec<OsString>, Vec<(String, String)>);

/// What a test replaces.
struct Setup {
    timings: Timings,
    pick_port: PickPort,
    /// Run in place of the install's Python.
    stand_in: Option<StandIn>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            timings: Timings::default(),
            pick_port: Box::new(free_port),
            stand_in: None,
        }
    }
}

/// The search server of one data folder.
pub(crate) struct LocalSearch {
    data_dir: PathBuf,
    setup: Setup,
    /// Asks a starting server for its health. It never uses a proxy.
    http: Result<reqwest::Client, String>,
    /// Held across a start, so searches that arrive meanwhile wait for it.
    state: tokio::sync::Mutex<State>,
    /// Set once, when the daemon stops: a start in progress gives up.
    closing: watch::Sender<bool>,
}

impl std::fmt::Debug for LocalSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSearch")
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    /// A server was healthy before, so its files are warm.
    warmed: bool,
    failures: Failures,
    /// The install that is not started again, and what to say about it.
    given_up: Option<(String, String)>,
}

/// A healthy server that owns its port.
struct Running {
    process: Supervised,
    /// The server and its descendants as they were when it became healthy.
    members: Vec<Member>,
    commit: String,
    launch_id: String,
    endpoint: LocalEndpoint,
    last_used: Instant,
}

/// When the last failures were.
#[derive(Debug, Default)]
struct Failures(VecDeque<Instant>);

impl Failures {
    /// Notes a failure at `now`; whether it was the last one allowed within `window`.
    fn note(&mut self, now: Instant, window: Duration) -> bool {
        self.0
            .retain(|at| now.saturating_duration_since(*at) < window);
        self.0.push_back(now);
        self.0.len() >= MAX_FAILURES
    }
}

/// Why a start gave no server.
#[derive(Debug)]
enum NotStarted {
    /// The port was taken before the server bound it.
    PortTaken,
    /// Something else answers on the port.
    Squatted,
    Closing,
    Failed(String),
}

/// Why a server did not become healthy.
enum Unhealthy {
    Ended(Ended),
    Late,
    Closing,
}

// ---- the daemon's handle ----------------------------------------------------------------------

/// The provider's view of a [`LocalSearch`].
#[derive(Debug)]
struct Handle(Arc<LocalSearch>);

impl LocalInstance for Handle {
    fn endpoint(&self) -> LocalEndpointFuture<'_> {
        let search = Arc::clone(&self.0);
        Box::pin(async move {
            // On a task of its own: a search the user stops does not leave half a start behind.
            tokio::spawn(async move { search.endpoint().await })
                .await
                .unwrap_or_else(|_| Err("local search failed inside the daemon".into()))
                .map_err(WebError::Http)
        })
    }
}

impl DaemonState {
    /// The search server of this daemon, for the provider `local`. Asking for it starts nothing.
    pub(crate) fn local_search(&self) -> Arc<dyn LocalInstance> {
        Arc::new(Handle(LocalSearch::of(self.data_dir())))
    }

    /// Stops the search server an earlier daemon that was killed left running, if there is one.
    pub fn sweep_local_search(&self) {
        LocalSearch::of(self.data_dir());
    }

    /// Stops the search server: the daemon is shutting down. None starts after this.
    pub async fn stop_local_search(&self) {
        LocalSearch::of(self.data_dir()).shutdown().await;
    }
}

impl LocalSearch {
    /// The one [`LocalSearch`] of `data_dir` in this process. The first call sweeps what an
    /// earlier daemon left, before anything here can start.
    fn of(data_dir: &Path) -> Arc<Self> {
        static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<LocalSearch>>>> = OnceLock::new();
        let data_dir = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
        let mut all = ALL
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Arc::clone(all.entry(data_dir).or_insert_with_key(|data_dir| {
            sweep(data_dir);
            Arc::new(LocalSearch::new(data_dir.clone(), Setup::default()))
        }))
    }

    /// `data_dir` is absolute: the launcher's path in the command line comes from it.
    fn new(data_dir: PathBuf, setup: Setup) -> Self {
        LocalSearch {
            data_dir,
            setup,
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|error| error.to_string()),
            state: tokio::sync::Mutex::default(),
            closing: watch::Sender::new(false),
        }
    }

    // ---- the life of the server ---------------------------------------------------------------

    /// Where the server answers; starts it when it does not run.
    async fn endpoint(self: &Arc<Self>) -> Result<LocalEndpoint, String> {
        let mut state = self.state.lock().await;
        if *self.closing.borrow() {
            return Err(STOPPING.into());
        }
        let installed = searxng_env::managed(&self.data_dir);
        let ended = state
            .running
            .as_ref()
            .and_then(|running| running.process.ended());
        match (state.running.take(), ended) {
            (Some(mut running), None)
                if installed
                    .as_ref()
                    .is_some_and(|record| record.commit == running.commit) =>
            {
                running.last_used = Instant::now();
                let endpoint = running.endpoint.clone();
                state.running = Some(running);
                return Ok(endpoint);
            }
            // Removed, or another install is in use now.
            (Some(running), None) => self.stop(running).await,
            (Some(running), Some(ended)) => {
                let why = format!("{}{}", ended_text(&ended), self.log_tail());
                let commit = running.commit.clone();
                self.stop(running).await;
                tracing::warn!("local search ended by itself: {why}");
                // One that was stopped (low memory, say) did not fail.
                if ended != Ended::Stopped {
                    self.note_failure(&mut state, commit, &why);
                }
            }
            (None, _) => {}
        }
        let Some(installed) = installed else {
            return Err(NOT_INSTALLED.into());
        };
        if let Some((commit, message)) = &state.given_up {
            if *commit == installed.commit {
                return Err(message.clone());
            }
            state.given_up = None;
            state.failures = Failures::default();
        }
        let limit = if state.warmed {
            self.setup.timings.start
        } else {
            self.setup.timings.first_start
        };
        match self.start(&installed, limit).await {
            Ok(running) => {
                let endpoint = running.endpoint.clone();
                self.watch_idle(running.launch_id.clone());
                state.warmed = true;
                state.running = Some(running);
                Ok(endpoint)
            }
            Err(NotStarted::Squatted) => Err(SQUATTED.into()),
            Err(NotStarted::Closing) => Err(STOPPING.into()),
            Err(NotStarted::PortTaken) => Err(format!(
                "local search could not start: {PORT_TRIES} ports in a row were taken by other \
                 programs"
            )),
            Err(NotStarted::Failed(why)) => {
                tracing::warn!("local search could not start: {why}");
                self.note_failure(&mut state, installed.commit, &why);
                Err(match &state.given_up {
                    Some((_, message)) => message.clone(),
                    None => format!("local search could not start: {why}"),
                })
            }
        }
    }

    /// Counts a failure of the install `commit`; the last one allowed stops further starts.
    fn note_failure(&self, state: &mut State, commit: String, why: &str) {
        let window = self.setup.timings.window;
        if state.failures.note(Instant::now(), window) {
            let message = format!(
                "local search failed {MAX_FAILURES} times within {} minutes, so it is not started \
                 again until Imperium restarts: {why}",
                window.as_secs() / 60
            );
            state.given_up = Some((commit, message));
        }
    }

    /// Starts the install `installed` on a free port, trying again on another when a port was
    /// taken meanwhile.
    async fn start(&self, installed: &Managed, limit: Duration) -> Result<Running, NotStarted> {
        if installed.mode != "native" {
            return Err(NotStarted::Failed(format!(
                "this Imperium does not run an install of the kind {:?}",
                installed.mode
            )));
        }
        // What runs is always this Imperium's own launcher, also after an update.
        searxng_env::refresh_launcher(&self.data_dir, &installed.commit).map_err(|error| {
            NotStarted::Failed(format!("the launcher could not be written: {error}"))
        })?;
        for _ in 0..PORT_TRIES {
            let port = (self.setup.pick_port)().map_err(NotStarted::Failed)?;
            match self.launch(installed, port, limit).await {
                Err(NotStarted::PortTaken) => {
                    tracing::info!(port, "local search: the port was taken; trying another");
                }
                other => return other,
            }
        }
        Err(NotStarted::PortTaken)
    }

    /// Starts the server on `port`, waits until it is healthy and checks that the port is its
    /// own. On any failure nothing is left running.
    async fn launch(
        &self,
        installed: &Managed,
        port: u16,
        limit: Duration,
    ) -> Result<Running, NotStarted> {
        let http = self
            .http
            .as_ref()
            .map_err(|error| NotStarted::Failed(error.clone()))?;
        let token = random_hex(32).map_err(NotStarted::Failed)?;
        let launch_id = random_hex(16).map_err(NotStarted::Failed)?;
        let process = self
            .spawn(installed, port, &token, &launch_id)
            .map_err(NotStarted::Failed)?;
        let pid = process.id();
        let root = match pid {
            Some(pid) => {
                let (launch_id, commit) = (launch_id.clone(), installed.commit.clone());
                let data_dir = self.data_dir.clone();
                blocking(move || {
                    let root = Member::now(pid)?;
                    Instance {
                        pid,
                        started: root.started.clone(),
                        launch_id,
                        commit,
                        port,
                    }
                    .write(&data_dir);
                    Some(root)
                })
                .await
                .flatten()
            }
            None => None,
        };
        let healthy = self.wait_healthy(http, &process, port, limit).await;
        let refusal = match healthy {
            Ok(()) => {
                let own = match root.clone() {
                    Some(root) => blocking(move || owned_members(port, &root)).await.flatten(),
                    None => None,
                };
                match own {
                    Some(members) => {
                        tracing::info!(port, "local search is running");
                        return Ok(Running {
                            process,
                            members,
                            commit: installed.commit.clone(),
                            launch_id,
                            endpoint: LocalEndpoint {
                                base_url: format!("http://127.0.0.1:{port}"),
                                token,
                            },
                            last_used: Instant::now(),
                        });
                    }
                    None => NotStarted::Squatted,
                }
            }
            Err(Unhealthy::Closing) => NotStarted::Closing,
            Err(Unhealthy::Late) => NotStarted::Failed(format!(
                "it did not answer within {} s{}",
                limit.as_secs(),
                self.log_tail()
            )),
            Err(Unhealthy::Ended(ended)) => {
                let tail = self.log_tail();
                if says_address_in_use(&tail) {
                    NotStarted::PortTaken
                } else {
                    NotStarted::Failed(format!("{} before it answered{tail}", ended_text(&ended)))
                }
            }
        };
        self.end(process, root.into_iter().collect()).await;
        Err(refusal)
    }

    /// Starts the process, in its cap unit, with its output in the log.
    fn spawn(
        &self,
        installed: &Managed,
        port: u16,
        token: &str,
        launch_id: &str,
    ) -> Result<Supervised, String> {
        let run_dir = searxng_env::run_dir(&self.data_dir);
        let settings = run_dir.join("settings.yml");
        let text = LocalSettings::defaults(port).yaml()?;
        let log = self.log_path();
        for folder in [Some(run_dir.as_path()), log.parent()]
            .into_iter()
            .flatten()
        {
            std::fs::create_dir_all(folder).map_err(|error| io_error(folder, error))?;
        }
        std::fs::write(&settings, text).map_err(|error| io_error(&settings, error))?;
        let output = std::fs::File::create(&log).map_err(|error| io_error(&log, error))?;
        let errors = output.try_clone().map_err(|error| io_error(&log, error))?;

        let (python, args) = command_line(&self.data_dir, installed, port, launch_id);
        let (program, before, extra) = match &self.setup.stand_in {
            Some((program, before, extra)) => (program.clone(), before.clone(), extra.clone()),
            None => (python, Vec::new(), Vec::new()),
        };
        let mut command = Command::new(program);
        command
            .args(before)
            .args(args)
            .current_dir(&run_dir)
            .env_clear()
            .envs(child_env(std::env::vars()))
            .envs(extra)
            .env("SEARXNG_SETTINGS_PATH", &settings)
            .env("SEARXNG_SECRET", random_hex(32)?)
            .env("IMPERIUM_SEARCH_TOKEN", token)
            .env(SPAWNED_MARK, "1");
        // No console window, also when it runs in no unit (`limits.mode = "off"`).
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let io = SpawnIo::new(Stdio::null(), Stdio::from(output), Stdio::from(errors));
        imperium_tools::start_supervised(command, run_spec(&CapScope::default()), io)
            .map(|started| started.process)
            .map_err(|error| error.to_string())
    }

    /// Waits until `/healthz` answers on `port`. It carries no token: who answers is not known.
    async fn wait_healthy(
        &self,
        http: &reqwest::Client,
        process: &Supervised,
        port: u16,
        limit: Duration,
    ) -> Result<(), Unhealthy> {
        let begun = Instant::now();
        let url = format!("http://127.0.0.1:{port}/healthz");
        let end = process.watch();
        loop {
            let left = limit.saturating_sub(begun.elapsed());
            if left.is_zero() {
                return Err(Unhealthy::Late);
            }
            let within = left.min(HEALTH_ANSWER);
            let closing = async {
                let mut closing = self.closing.subscribe();
                let _ = closing.wait_for(|closing| *closing).await;
            };
            tokio::select! {
                () = closing => return Err(Unhealthy::Closing),
                Some(ended) = end.ended_within(within) => return Err(Unhealthy::Ended(ended)),
                answer = tokio::time::timeout(within, http.get(&url).send()) => {
                    if matches!(answer, Ok(Ok(answer)) if answer.status().as_u16() == 200) {
                        return Ok(());
                    }
                }
            }
            if let Some(ended) = end.ended_within(HEALTH_POLL).await {
                return Err(Unhealthy::Ended(ended));
            }
        }
    }

    /// Stops a running server with everything it started.
    async fn stop(&self, running: Running) {
        self.end(running.process, running.members).await;
    }

    /// Stops `process` and everything it started: its descendants now, and those of `members`
    /// (the process itself first) that still run.
    async fn end(&self, process: Supervised, members: Vec<Member>) {
        let all = blocking(move || {
            let mut all = members.first().map(tree).unwrap_or_default();
            all.extend(members);
            all
        })
        .await
        .unwrap_or_default();
        process.stop();
        if process.ended_within(STOP_WAIT).await.is_none() {
            tracing::warn!("local search did not end in time");
        }
        // Its unit stops the whole tree; without one only the server itself was stopped.
        let record = instance_path(&self.data_dir);
        blocking(move || {
            end_members(&all);
            let _ = std::fs::remove_file(record);
        })
        .await;
    }

    /// Stops the launch `launch_id` once no search used it for the idle time.
    fn watch_idle(self: &Arc<Self>, launch_id: String) {
        let idle = self.setup.timings.idle;
        if idle.is_zero() {
            return;
        }
        let this = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut wait = idle;
            loop {
                tokio::time::sleep(wait).await;
                let Some(this) = this.upgrade() else { return };
                match this.stop_if_idle(&launch_id, idle).await {
                    Some(left) => wait = left,
                    None => return,
                }
            }
        });
    }

    /// How long the launch `launch_id` may still go unused; `None` when it is over, or was
    /// stopped here.
    async fn stop_if_idle(&self, launch_id: &str, idle: Duration) -> Option<Duration> {
        let mut state = self.state.lock().await;
        let running = state
            .running
            .take_if(|running| running.launch_id == launch_id)?;
        let left = idle.saturating_sub(running.last_used.elapsed());
        // One that ended by itself is the next search's to report.
        let over = running.process.ended().is_some();
        if over || !left.is_zero() {
            state.running = Some(running);
            return (!over).then_some(left);
        }
        tracing::info!("local search was not used for a while; stopping it");
        self.stop(running).await;
        None
    }

    /// Stops the server for good; a start in progress gives up.
    async fn shutdown(&self) {
        self.closing.send_replace(true);
        let running = self.state.lock().await.running.take();
        if let Some(running) = running {
            self.stop(running).await;
        }
    }

    // ---- the log ------------------------------------------------------------------------------

    fn log_path(&self) -> PathBuf {
        self.data_dir.join("logs").join("searxng.log")
    }

    /// The last lines of the server's log, after `: `; empty when it wrote nothing.
    fn log_tail(&self) -> String {
        let read = || -> std::io::Result<Vec<u8>> {
            let mut file = std::fs::File::open(self.log_path())?;
            let length = file.metadata()?.len();
            file.seek(SeekFrom::Start(length.saturating_sub(TAIL_BYTES)))?;
            let mut bytes = Vec::new();
            file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        let bytes = read().unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.trim().lines().collect();
        let last = lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n");
        if last.is_empty() {
            String::new()
        } else {
            format!(": {}", imperium_local::vllm_env::redact(&last))
        }
    }
}

fn io_error(path: &Path, error: std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

// ---- the command ------------------------------------------------------------------------------

/// The program and arguments that run `installed` on `port`: the install's own Python in isolated
/// mode, and Imperium's launcher by its absolute path.
fn command_line(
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
fn child_env(vars: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut env = searxng_env::install_env(vars, Path::new(""), Path::new(""));
    env.retain(|(name, _)| !name.starts_with("UV_"));
    env
}

/// What the server runs as: a unit of the `search` class, in no session, with only the
/// environment set on it.
fn run_spec(scope: &CapScope) -> RunSpec<'_> {
    RunSpec::new(CapClass::Search, LABEL, scope, None).with_clean_env(true)
}

/// A port that is free now, on loopback.
fn free_port() -> Result<u16, String> {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .map_err(|error| format!("no free port: {error}"))
}

fn random_hex(bytes: usize) -> Result<String, String> {
    let mut random = vec![0u8; bytes];
    getrandom::fill(&mut random).map_err(|error| format!("no random bytes: {error}"))?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether a server's last words say its port was taken: the error's number (Linux, macOS,
/// Windows) or its usual text.
fn says_address_in_use(log: &str) -> bool {
    let log = log.to_ascii_lowercase();
    [
        "address already in use",
        "error 98)",
        "errno 98]",
        "error 48)",
        "errno 48]",
        "error 10048",
        "errno 10048",
    ]
    .iter()
    .any(|sign| log.contains(sign))
}

fn ended_text(ended: &Ended) -> String {
    match ended {
        Ended::Exited(Some(code)) => format!("it exited with code {code}"),
        Ended::Exited(None) => "it was ended by a signal".into(),
        Ended::Limited(_) => "it reached a resource cap and was stopped".into(),
        Ended::Stopped => "it was stopped".into(),
    }
}

/// Runs `work` on a thread that may block; `None` only when it panicked or the daemon is going.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

// ---- processes --------------------------------------------------------------------------------

/// A process, told from a later one with the same id by when it started.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    pid: u32,
    /// See [`start_mark`].
    started: String,
}

impl Member {
    /// The process that has the id `pid` now.
    fn now(pid: u32) -> Option<Self> {
        Some(Member {
            pid,
            started: start_mark(pid)?,
        })
    }
}

/// When the process `pid` started, in a form to compare for equality only; `None` when no such
/// process runs. On Linux the kernel's own count of ticks since boot, with the boot's id: a clock
/// that is set does not change it.
#[cfg(target_os = "linux")]
fn start_mark(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let ticks = stat_start(&stat)?;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(format!("{}:{ticks}", boot.trim()))
}

/// The start time (field 22) in the text of `/proc/<pid>/stat`; `None` for a zombie. The name
/// (field 2) is in parentheses and may hold anything, so fields are counted after the last one.
#[cfg(any(target_os = "linux", test))]
fn stat_start(stat: &str) -> Option<u64> {
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    // Field 3, the state, was the first after the name.
    fields.nth(22 - 4)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
fn start_mark(pid: u32) -> Option<String> {
    let mut system = System::new();
    let process = look_up(&mut system, pid, ProcessRefreshKind::nothing())?;
    if matches!(
        process.status(),
        sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
    ) {
        return None;
    }
    Some(process.start_time().to_string())
}

fn look_up(system: &mut System, pid: u32, what: ProcessRefreshKind) -> Option<&sysinfo::Process> {
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, what.without_tasks());
    system.process(pid)
}

/// The process `root` (first) and its descendants; empty when `root` is gone, also when another
/// process has its id now. A process counts as a child only when it did not start before its
/// parent, so a parent id that was reused links nothing.
fn tree(root: &Member) -> Vec<Member> {
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    let Some(first) = system.process(Pid::from_u32(root.pid)) else {
        return Vec::new();
    };
    let mut started = HashMap::from([(root.pid, first.start_time())]);
    let mut order = vec![root.pid];
    loop {
        let more: Vec<(u32, u64)> = system
            .processes()
            .iter()
            .filter(|(pid, process)| {
                !started.contains_key(&pid.as_u32()) && process.thread_kind().is_none()
            })
            .filter_map(|(pid, process)| {
                let parent = started.get(&process.parent()?.as_u32())?;
                (process.start_time() >= *parent).then(|| (pid.as_u32(), process.start_time()))
            })
            .collect();
        if more.is_empty() {
            break;
        }
        order.extend(more.iter().map(|(pid, _)| *pid));
        started.extend(more);
    }
    let members: Vec<Member> = order.into_iter().filter_map(Member::now).collect();
    if members.first() == Some(root) {
        members
    } else {
        Vec::new()
    }
}

/// Ends those of `members` that still run, in order.
fn end_members(members: &[Member]) {
    let mut system = System::new();
    for member in members {
        if start_mark(member.pid).as_ref() == Some(&member.started)
            && let Some(process) = look_up(&mut system, member.pid, ProcessRefreshKind::nothing())
        {
            process.kill();
        }
    }
}

// ---- who listens on the port ------------------------------------------------------------------

/// The tree of `root`, when every listener on `port` of 127.0.0.1 belongs to it and there is one.
/// `None` when a listener is another's or cannot be attributed: it fails closed.
fn owned_members(port: u16, root: &Member) -> Option<Vec<Member>> {
    let members = tree(root);
    if members.is_empty() {
        return None;
    }
    let pids: BTreeSet<u32> = members.iter().map(|member| member.pid).collect();
    only_listeners(port, &pids).then_some(members)
}

/// Whether `port` has listeners and all of them are held by `pids`.
#[cfg(windows)]
fn only_listeners(port: u16, pids: &BTreeSet<u32>) -> bool {
    let Some(sockets) = imperium_ipc::tcp_sockets() else {
        return false;
    };
    let owners: Vec<u32> = sockets
        .iter()
        // The server listens on IPv4 only.
        .filter(|socket| socket.listening && socket.local_port == port && socket.remote.is_ipv4())
        .map(|socket| socket.pid)
        .collect();
    !owners.is_empty() && owners.iter().all(|pid| pids.contains(pid))
}

/// Whether `port` has listeners, all on 127.0.0.1 and all held by `pids`: each socket's inode in
/// the kernel's table is one that a process of `pids` has open.
#[cfg(target_os = "linux")]
fn only_listeners(port: u16, pids: &BTreeSet<u32>) -> bool {
    let Ok(table) = std::fs::read_to_string("/proc/net/tcp") else {
        return false;
    };
    let Some(listeners) = tcp_listeners(&table, port) else {
        return false;
    };
    let held: BTreeSet<String> = pids
        .iter()
        .filter_map(|pid| std::fs::read_dir(format!("/proc/{pid}/fd")).ok())
        .flat_map(|open| open.flatten())
        .filter_map(|file| std::fs::read_link(file.path()).ok())
        .map(|target| target.to_string_lossy().into_owned())
        .collect();
    !listeners.is_empty()
        && listeners.iter().all(|(address, inode)| {
            *address == std::net::Ipv4Addr::LOCALHOST && held.contains(&format!("socket:[{inode}]"))
        })
}

/// The address and inode of every socket listening on `port` in the text of `/proc/net/tcp`;
/// `None` when a line for the port cannot be read.
#[cfg(any(target_os = "linux", test))]
fn tcp_listeners(table: &str, port: u16) -> Option<Vec<(std::net::Ipv4Addr, u64)>> {
    const LISTEN: &str = "0A";
    let mut found = Vec::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (address, local_port) = fields.get(1)?.split_once(':')?;
        if fields.get(3) != Some(&LISTEN) || u16::from_str_radix(local_port, 16).ok()? != port {
            continue;
        }
        // The address is printed as a number in the machine's byte order.
        let address = u32::from_str_radix(address, 16).ok()?.to_ne_bytes();
        found.push((address.into(), fields.get(9)?.parse().ok()?));
    }
    Some(found)
}

/// Whether `port` has listeners, all on 127.0.0.1 and all held by `pids`, as the system's `lsof`
/// lists them. It does not list another user's sockets: a port only such a program listens on has
/// no listener here, which is a refusal.
#[cfg(target_os = "macos")]
fn only_listeners(port: u16, pids: &BTreeSet<u32>) -> bool {
    let mut lsof = std::process::Command::new("/usr/sbin/lsof");
    lsof.args(["-n", "-P", "-Fpn", "-sTCP:LISTEN"])
        .arg(format!("-i4TCP:{port}"))
        .stdin(Stdio::null());
    let Ok(output) = imperium_tools::internal::output_blocking(CapClass::Internal, lsof, "lsof")
    else {
        return false;
    };
    let listeners = lsof_listeners(&String::from_utf8_lossy(&output.stdout));
    let own = format!("127.0.0.1:{port}");
    !listeners.is_empty()
        && listeners
            .iter()
            .all(|(pid, name)| *name == own && pid.is_some_and(|pid| pids.contains(&pid)))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn only_listeners(_port: u16, _pids: &BTreeSet<u32>) -> bool {
    false
}

/// The process and address of each socket in the output of `lsof -F pn`: a `p<pid>` line, then
/// an `n<address>` line for each of the process's sockets (and `f` lines, which say nothing here).
#[cfg(any(target_os = "macos", test))]
fn lsof_listeners(output: &str) -> Vec<(Option<u32>, String)> {
    let mut pid = None;
    let mut found = Vec::new();
    for line in output.lines() {
        if let Some(id) = line.strip_prefix('p') {
            pid = id.parse().ok();
        } else if let Some(name) = line.strip_prefix('n') {
            found.push((pid, name.to_owned()));
        }
    }
    found
}

// ---- what a killed daemon left ----------------------------------------------------------------

/// The launch written down for the next daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Instance {
    pid: u32,
    /// The process's [`start_mark`].
    started: String,
    launch_id: String,
    commit: String,
    port: u16,
}

fn instance_path(data_dir: &Path) -> PathBuf {
    searxng_env::run_dir(data_dir).join("instance.json")
}

impl Instance {
    fn write(&self, data_dir: &Path) {
        let written = serde_json::to_vec_pretty(self)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(instance_path(data_dir), bytes));
        if let Err(error) = written {
            tracing::warn!(%error, "local search: the launch could not be written down; a killed daemon would leave the server running");
        }
    }

    /// Whether the process with the recorded id is this launch: the same start, and a command
    /// line with the launch id and the absolute path of the install's launcher.
    fn still_runs(&self, data_dir: &Path) -> bool {
        if !searxng_env::valid_commit(&self.commit)
            || self.launch_id.is_empty()
            || start_mark(self.pid).as_ref() != Some(&self.started)
        {
            return false;
        }
        let mut system = System::new();
        let Some(process) = look_up(
            &mut system,
            self.pid,
            ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
        ) else {
            return false;
        };
        let line = process.cmd();
        let launcher = searxng_env::launcher_path(data_dir, &self.commit).into_os_string();
        line.contains(&launcher)
            && line
                .windows(2)
                .any(|pair| pair[0] == LAUNCH_OPTION && pair[1] == self.launch_id.as_str())
    }
}

/// Stops the server the last daemon left running, with everything it started, and forgets it.
/// Whether there was one.
fn sweep(data_dir: &Path) -> bool {
    let path = instance_path(data_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return false;
    };
    let left = serde_json::from_slice::<Instance>(&bytes)
        .ok()
        .filter(|instance| instance.still_runs(data_dir));
    if let Some(instance) = &left {
        tracing::warn!(
            pid = instance.pid,
            "stopping the search server an earlier daemon left running"
        );
        end_members(&tree(&Member {
            pid: instance.pid,
            started: instance.started.clone(),
        }));
    }
    let _ = std::fs::remove_file(&path);
    left.is_some()
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::net::{TcpListener, TcpStream};

    use imperium_local::searxng_env::Serve;

    use super::*;

    const TOKEN_HEADER: &str = "x-imperium-search-token";
    /// What the stand-in server does ([`stand_in_server`]).
    const MODE: &str = "IMPERIUM_FAKE_SEARCH";
    /// A file it adds a line to at each start.
    const STARTS: &str = "IMPERIUM_FAKE_SEARCH_STARTS";
    const STAND_IN: &str = "local_search::tests::stand_in_server";

    /// The search server of these tests: this test binary, started with this test's name and then
    /// the launcher's own arguments, which the test harness reads as names of no test. It answers
    /// as the launcher's gate does (`serve`), or never listens (`silent`).
    #[test]
    fn stand_in_server() {
        let Ok(mode) = std::env::var(MODE) else {
            return;
        };
        let args: Vec<String> = std::env::args().collect();
        let after = |option: &str| {
            args.iter()
                .position(|arg| arg == option)
                .and_then(|at| args.get(at + 1))
                .cloned()
                .unwrap_or_default()
        };
        let port = after("--port");
        if let Ok(path) = std::env::var(STARTS) {
            let mut file = std::fs::File::options()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            writeln!(file, "{port}").unwrap();
        }
        println!("still loading the engines");
        // It never outlives a test run that went wrong by much.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(180));
            std::process::exit(9);
        });
        if mode == "silent" {
            std::thread::sleep(Duration::from_secs(180));
            return;
        }
        let listener = match TcpListener::bind(("127.0.0.1", port.parse::<u16>().unwrap())) {
            Ok(listener) => listener,
            Err(error) => {
                println!("could not listen: {error}");
                std::process::exit(1);
            }
        };
        let token = std::env::var("IMPERIUM_SEARCH_TOKEN").unwrap();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let request = read_request(&mut stream);
            if request.starts_with("GET /healthz ") {
                answer(&mut stream, "200 OK", "OK");
            } else if !request.contains(&token) {
                answer(&mut stream, "401 Unauthorized", "unauthorized");
            } else if request.starts_with("GET /crash ") {
                println!("the engines are on fire");
                std::process::exit(3);
            } else {
                answer(&mut stream, "200 OK", r#"{"results": []}"#);
            }
        }
    }

    /// The head of a request.
    fn read_request(stream: &mut TcpStream) -> String {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|read| read == 1) {
            head.push(byte[0]);
        }
        String::from_utf8_lossy(&head).into_owned()
    }

    fn answer(stream: &mut TcpStream, status: &str, body: &str) {
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }

    /// A data folder with a SearXNG that looks installed.
    struct Home {
        dir: tempfile::TempDir,
    }

    impl Home {
        fn new() -> Self {
            let home = Home {
                dir: tempfile::tempdir().unwrap(),
            };
            home.install(Serve::Granian);
            home
        }

        fn data(&self) -> &Path {
            self.dir.path()
        }

        fn install(&self, serve: Serve) -> Managed {
            let record = managed(serve);
            let folder = searxng_env::version_dir(self.data(), &record.commit);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                searxng_env::launcher_path(self.data(), &record.commit),
                searxng_env::LAUNCHER,
            )
            .unwrap();
            std::fs::write(
                folder.join("managed.json"),
                serde_json::to_string(&record).unwrap(),
            )
            .unwrap();
            searxng_env::activate(self.data(), &record.commit).unwrap();
            record
        }

        /// The ports the stand-in was started on, in order.
        fn starts(&self) -> Vec<String> {
            std::fs::read_to_string(self.data().join("starts"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        /// The search server of this folder, with the stand-in in `mode`. The ports of `first`
        /// are chosen before free ones.
        fn search(&self, mode: &str, first: &[u16], timings: Timings) -> Arc<LocalSearch> {
            let first = Mutex::new(first.iter().copied().collect::<VecDeque<u16>>());
            let setup = Setup {
                timings,
                pick_port: Box::new(move || {
                    let next = first.lock().unwrap().pop_front();
                    next.map_or_else(free_port, Ok)
                }),
                stand_in: Some((
                    std::env::current_exe().unwrap(),
                    stand_in_args(),
                    vec![
                        (MODE.into(), mode.into()),
                        (
                            STARTS.into(),
                            self.data().join("starts").to_string_lossy().into_owned(),
                        ),
                    ],
                )),
            };
            Arc::new(LocalSearch::new(self.data().to_path_buf(), setup))
        }
    }

    fn managed(serve: Serve) -> Managed {
        Managed {
            mode: "native".into(),
            commit: searxng_env::pinned_commit().into(),
            python: searxng_env::pinned_python().into(),
            serve,
            archive_sha256: String::new(),
            launcher_sha256: String::new(),
            lock_sha256: String::new(),
            uv_version: String::new(),
            uv_source: "downloaded".into(),
        }
    }

    fn stand_in_args() -> Vec<OsString> {
        ["--exact", STAND_IN, "--nocapture", "--test-threads=1", "--"]
            .map(OsString::from)
            .to_vec()
    }

    /// Long enough for a busy machine, and never idle.
    fn patient() -> Timings {
        Timings {
            first_start: Duration::from_secs(60),
            start: Duration::from_secs(60),
            idle: Duration::ZERO,
            window: Duration::from_secs(600),
        }
    }

    /// `GET path` with the token; the answer's body, empty when the server went away.
    async fn get(endpoint: &LocalEndpoint, path: &str) -> String {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        match client
            .get(format!("{}{path}", endpoint.base_url))
            .header(TOKEN_HEADER, &endpoint.token)
            .send()
            .await
        {
            Ok(answer) => answer.text().await.unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    /// Makes the running server crash and waits until the daemon has seen it.
    async fn crash(search: &LocalSearch, endpoint: &LocalEndpoint) {
        get(endpoint, "/crash").await;
        let watch = {
            let state = search.state.lock().await;
            state.running.as_ref().expect("it ran").process.watch()
        };
        let ended = watch.ended_within(Duration::from_secs(30)).await;
        assert_eq!(ended, Some(Ended::Exited(Some(3))));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn searches_at_the_same_time_start_the_server_once() {
        let home = Home::new();
        let search = home.search("serve", &[], patient());
        let handle = Arc::new(Handle(Arc::clone(&search)));
        let asked: Vec<_> = (0..8)
            .map(|_| {
                let handle = Arc::clone(&handle);
                tokio::spawn(async move { handle.endpoint().await })
            })
            .collect();
        let mut endpoints = Vec::new();
        for one in asked {
            endpoints.push(one.await.unwrap().unwrap());
        }
        assert_eq!(home.starts().len(), 1);
        assert!(endpoints.iter().all(|endpoint| *endpoint == endpoints[0]));
        assert_eq!(get(&endpoints[0], "/search").await, r#"{"results": []}"#);

        assert!(instance_path(home.data()).is_file(), "written down");
        search.shutdown().await;
        assert!(!instance_path(home.data()).exists(), "and forgotten");
        assert_eq!(get(&endpoints[0], "/search").await, "", "it was stopped");
        assert_eq!(search.endpoint().await.unwrap_err(), STOPPING);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_taken_port_is_tried_again_with_another() {
        let home = Home::new();
        // It listens and never answers.
        let taker = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let taken = taker.local_addr().unwrap().port();
        let search = home.search("serve", &[taken], patient());
        let endpoint = search.endpoint().await.unwrap();
        let starts = home.starts();
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0], taken.to_string());
        assert_eq!(endpoint.base_url, format!("http://127.0.0.1:{}", starts[1]));
        search.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_that_never_answers_is_stopped_and_its_log_shown() {
        let home = Home::new();
        let timings = Timings {
            first_start: Duration::from_secs(8),
            ..patient()
        };
        let search = home.search("silent", &[], timings);
        let error = search.endpoint().await.unwrap_err();
        assert!(error.contains("did not answer within 8 s"), "{error}");
        assert!(error.contains("still loading the engines"), "{error}");
        assert!(search.state.lock().await.running.is_none());
        assert!(!instance_path(home.data()).exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_crashed_server_starts_again_until_the_third_crash() {
        let home = Home::new();
        let search = home.search("serve", &[], patient());
        for start in 1..=MAX_FAILURES {
            let endpoint = search.endpoint().await.unwrap();
            assert_eq!(home.starts().len(), start);
            crash(&search, &endpoint).await;
        }
        for _ in 0..2 {
            let error = search.endpoint().await.unwrap_err();
            assert!(
                error.contains("failed 3 times within 10 minutes"),
                "{error}"
            );
            assert!(error.contains("the engines are on fire"), "{error}");
        }
        assert_eq!(home.starts().len(), MAX_FAILURES, "no further start");
    }

    #[test]
    fn only_failures_close_together_count() {
        let window = Duration::from_secs(600);
        let begin = Instant::now();
        let at = |seconds| begin + Duration::from_secs(seconds);
        let mut spread = Failures::default();
        for minute in 0..10 {
            assert!(!spread.note(at(minute * 301), window), "{minute}");
        }
        let mut close = Failures::default();
        assert!(!close.note(at(0), window));
        assert!(!close.note(at(300), window));
        assert!(close.note(at(599), window));
    }

    /// Another program took the port and answers everything with 200, `/healthz` included.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_program_squatting_the_port_never_gets_the_token() {
        let home = Home::new();
        let squatter = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = squatter.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in squatter.incoming().flatten() {
                let mut stream = stream;
                let request = read_request(&mut stream);
                requests.lock().unwrap().push(request);
                answer(&mut stream, "200 OK", "OK");
            }
        });
        // The server never gets to listen, so the squatter is all there is on the port.
        let search = home.search("silent", &[port], patient());
        let instance: Arc<dyn LocalInstance> = Arc::new(Handle(Arc::clone(&search)));
        let config = imperium_web::SearchConfig {
            local: Some(&instance),
            searxng_url: "",
            api_key: &|_: &str| None,
        };
        let web = imperium_web::Web::new(
            imperium_web::SearchProviders::default().build("local", &config),
        );
        let error = web.search("rust", 5).await.unwrap_err().to_string();
        assert_eq!(error, SQUATTED);
        assert!(error.contains("another program is listening on the port local search chose"));

        let seen = seen.lock().unwrap().clone();
        assert!(!seen.is_empty(), "it was asked for its health");
        for request in &seen {
            assert!(request.starts_with("GET /healthz "), "{request}");
            assert!(
                !request.to_ascii_lowercase().contains(TOKEN_HEADER),
                "{request}"
            );
        }
        assert!(search.state.try_lock().unwrap().running.is_none());
        assert!(!instance_path(home.data()).exists(), "it was stopped");
    }

    #[test]
    fn a_port_belongs_to_the_process_that_listens_on_it() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let own = BTreeSet::from([std::process::id()]);
        assert!(only_listeners(port, &own));
        assert!(!only_listeners(port, &BTreeSet::from([u32::MAX - 1])));
        drop(listener);
        assert!(!only_listeners(port, &own), "nobody listens");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_nobody_uses_stops_and_starts_again_when_needed() {
        let home = Home::new();
        let timings = Timings {
            idle: Duration::from_millis(500),
            ..patient()
        };
        let search = home.search("serve", &[], timings);
        search.endpoint().await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while search.state.lock().await.running.is_some() {
            assert!(Instant::now() < deadline, "it never stopped");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        search.endpoint().await.unwrap();
        assert_eq!(home.starts().len(), 2);
        search.shutdown().await;
    }

    #[tokio::test]
    async fn without_an_install_it_says_so_and_starts_nothing() {
        let home = tempfile::tempdir().unwrap();
        let handle = Handle(LocalSearch::of(home.path()));
        let error = handle.endpoint().await.unwrap_err().to_string();
        assert_eq!(error, NOT_INSTALLED);
        assert!(error.contains("local search is not installed"));
        assert!(!searxng_env::run_dir(home.path()).exists());
    }

    // ---- the command --------------------------------------------------------------------------

    #[test]
    fn the_command_is_the_installs_python_isolated_and_the_launcher_by_its_absolute_path() {
        let home = tempfile::tempdir().unwrap();
        for (serve, name) in [(Serve::Granian, "granian"), (Serve::Waitress, "waitress")] {
            let (program, args) = command_line(home.path(), &managed(serve), 4711, "00ff");
            let install = home
                .path()
                .join("runtimes")
                .join("searxng")
                .join(&searxng_env::pinned_commit()[..12]);
            let python = if cfg!(windows) {
                install.join("venv").join("Scripts").join("python.exe")
            } else {
                install.join("venv").join("bin").join("python")
            };
            let launcher = install.join("imperium_searxng.py");
            assert!(launcher.is_absolute());
            assert_eq!(program, python);
            let expected: [OsString; 8] = [
                "-I".into(),
                launcher.into(),
                "--serve".into(),
                name.into(),
                "--port".into(),
                "4711".into(),
                "--imperium-launch".into(),
                "00ff".into(),
            ];
            assert_eq!(args, expected);
        }
    }

    #[test]
    fn it_runs_as_a_unit_of_the_search_class() {
        let scope = CapScope::default();
        let spec = run_spec(&scope);
        assert_eq!(spec.class, CapClass::Search);
        assert_eq!(spec.class.as_str(), "search");
    }

    #[test]
    fn the_server_gets_no_variable_it_does_not_need() {
        let vars = [
            "PATH",
            "HTTPS_PROXY",
            "PYTHONPATH",
            "GITHUB_TOKEN",
            "UV_INDEX",
        ]
        .map(|name| (name.to_owned(), "v".to_owned()));
        let names: Vec<String> = child_env(vars).into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["PATH", "HTTPS_PROXY"]);
    }

    #[test]
    fn a_taken_port_is_told_from_the_servers_last_words() {
        for log in [
            "OSError: [Errno 98] Address already in use",
            "Address already in use (os error 48)",
            "OSError: [WinError 10048] Nur eine Verwendung",
        ] {
            assert!(says_address_in_use(log), "{log}");
        }
        assert!(!says_address_in_use("ImportError: no module named searx"));
    }

    // ---- what the system says -----------------------------------------------------------------

    #[test]
    fn a_process_start_is_read_past_any_name() {
        let rest = "S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 4242 20";
        assert_eq!(stat_start(&format!("7 (a) b ( c) {rest}")), Some(4242));
        assert_eq!(
            stat_start(&format!("7 (x) {}", rest.replace('S', "Z"))),
            None
        );
    }

    #[test]
    fn listeners_are_read_from_the_kernels_table() {
        let local = format!("{:08X}", u32::from_ne_bytes([127, 0, 0, 1]));
        let table = format!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
             0: {local}:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 555 1 0\n   \
             1: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 556 1 0\n   \
             2: {local}:1F90 {local}:A000 01 00000000:00000000 00:00000000 00000000  1000        0 557 1 0\n   \
             3: {local}:0050 00000000:0000 0A 00000000:00000000 00:00000000 00000000  0        0 558 1 0\n"
        );
        assert_eq!(
            tcp_listeners(&table, 8080),
            Some(vec![
                (std::net::Ipv4Addr::LOCALHOST, 555),
                (std::net::Ipv4Addr::UNSPECIFIED, 556),
            ])
        );
        assert_eq!(tcp_listeners("head\nnonsense\n", 8080), None);
    }

    #[test]
    fn listeners_are_read_from_lsof() {
        assert_eq!(
            lsof_listeners("p12\nf5\nn127.0.0.1:80\nf6\nn*:80\np13\nf3\nn127.0.0.1:80\n"),
            [
                (Some(12), "127.0.0.1:80".to_owned()),
                (Some(12), "*:80".to_owned()),
                (Some(13), "127.0.0.1:80".to_owned()),
            ]
        );
        assert!(lsof_listeners("").is_empty());
    }

    // ---- the leftover sweep -------------------------------------------------------------------

    /// A server a killed daemon left: a process that is not stopped with the test's daemon.
    struct Left {
        child: std::process::Child,
        instance: Instance,
    }

    impl Left {
        /// The stand-in with `args` after its own, and the record of it as `serve`'s launch.
        fn start(args: Vec<OsString>, commit: &str) -> Self {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(stand_in_args())
                .args(args)
                .env(MODE, "silent")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            // Give the process table a moment to show it.
            std::thread::sleep(Duration::from_millis(300));
            let instance = Instance {
                pid: child.id(),
                started: start_mark(child.id()).expect("it runs"),
                launch_id: "00ff".into(),
                commit: commit.into(),
                port: 4711,
            };
            Left { child, instance }
        }

        fn runs(&mut self) -> bool {
            self.child.try_wait().unwrap().is_none()
        }
    }

    impl Drop for Left {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Writes `instance` down as the last daemon's launch and sweeps.
    fn sweep_for(data_dir: &Path, instance: &Instance) -> bool {
        std::fs::create_dir_all(searxng_env::run_dir(data_dir)).unwrap();
        instance.write(data_dir);
        assert!(instance_path(data_dir).is_file());
        let swept = sweep(data_dir);
        assert!(!instance_path(data_dir).exists(), "the record is gone");
        swept
    }

    #[test]
    fn the_sweep_stops_only_the_launch_that_matches_in_every_part() {
        let home = tempfile::tempdir().unwrap();
        for serve in [Serve::Granian, Serve::Waitress] {
            let record = managed(serve);
            let (_, args) = command_line(home.path(), &record, 4711, "00ff");
            let mut left = Left::start(args, &record.commit);
            let right = left.instance.clone();
            for (what, wrong) in [
                (
                    "a reused id: another start time",
                    Instance {
                        started: "1".into(),
                        ..right.clone()
                    },
                ),
                (
                    "another launch",
                    Instance {
                        launch_id: "00fe".into(),
                        ..right.clone()
                    },
                ),
                (
                    "no launch id",
                    Instance {
                        launch_id: String::new(),
                        ..right.clone()
                    },
                ),
                (
                    "the launcher of another install",
                    Instance {
                        commit: "0123456789".repeat(4),
                        ..right.clone()
                    },
                ),
                (
                    "another process id",
                    Instance {
                        pid: std::process::id(),
                        ..right.clone()
                    },
                ),
            ] {
                assert!(!sweep_for(home.path(), &wrong), "{what}");
                assert!(left.runs(), "{what}");
            }
            let elsewhere = tempfile::tempdir().unwrap();
            assert!(
                !sweep_for(elsewhere.path(), &right),
                "the launcher of another data folder"
            );
            assert!(left.runs());

            assert!(sweep_for(home.path(), &right), "{}", serve.name());
            assert!(left.child.wait().is_ok_and(|status| !status.success()));
        }
    }

    #[test]
    fn the_sweep_leaves_a_process_of_the_same_name_without_the_marker() {
        let home = tempfile::tempdir().unwrap();
        let record = managed(Serve::Granian);
        let (_, mut args) = command_line(home.path(), &record, 4711, "00ff");
        args.truncate(6);
        let mut other = Left::start(args, &record.commit);
        let instance = other.instance.clone();
        assert!(!sweep_for(home.path(), &instance));
        assert!(other.runs());
    }

    #[test]
    fn a_record_that_cannot_be_read_stops_nothing() {
        let home = tempfile::tempdir().unwrap();
        assert!(!sweep(home.path()), "no record");
        std::fs::create_dir_all(searxng_env::run_dir(home.path())).unwrap();
        std::fs::write(instance_path(home.path()), "{").unwrap();
        assert!(!sweep(home.path()));
        assert!(!instance_path(home.path()).exists());
    }
}
