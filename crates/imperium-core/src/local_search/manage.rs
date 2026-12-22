//! What the user does with local search: seeing its state, installing, updating, switching and
//! removing it. Who may ask is decided by the caller (`rpc/local_search.rs`).
//!
//! Nothing here downloads until [`LocalSearch::install`] is given the commit the user saw in the
//! offer, and then exactly that commit is installed.

use std::panic::{AssertUnwindSafe, catch_unwind};

use imperium_local::searxng_env::{
    Event, HttpFetch, Offer, Plan, ProcessSmoke, SystemRunner, Tools,
};
use imperium_protocol::methods::{
    LocalSearchDownload, LocalSearchEngine, LocalSearchOffer, LocalSearchStatusResult,
};

use super::*;

/// Lines of the install's output a client gets.
const LOG_LINES: usize = 40;
/// Longest wait of a status for a search that is starting the server.
const STATUS_WAIT: Duration = Duration::from_secs(1);
const BUSY: &str = "local search is being installed, switched or removed; try again when that is \
    done";

/// Installs a plan into a data folder, reporting as it goes. It blocks.
pub(super) type Installer = Box<
    dyn Fn(&Path, &Plan, &tokio::runtime::Handle, &mut dyn FnMut(Event)) -> Result<(), String>
        + Send
        + Sync,
>;

/// The [`Installer`] of a daemon: downloads what the plan pins.
pub(super) fn install_from_network(
    data_dir: &Path,
    plan: &Plan,
    handle: &tokio::runtime::Handle,
    on_event: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let _entered = handle.enter();
    let env = searxng_env::install_env(
        std::env::vars(),
        &data_dir.join("cache").join("uv"),
        &data_dir.join("runtimes").join("uv").join("python"),
    );
    let fetch = HttpFetch::new(handle.clone())?;
    let (runner, smoke) = (SystemRunner::default(), ProcessSmoke::default());
    let tools = Tools {
        runner: &runner,
        fetch: &fetch,
        smoke: &smoke,
    };
    searxng_env::install(data_dir, plan, &env, &tools, on_event).map(drop)
}

/// Whether an install is the first one or replaces an older one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Install,
    Update,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Action::Install => "install",
            Action::Update => "update",
        }
    }
}

/// The plan the user approved by naming `commit`.
fn approved(commit: &str) -> Result<Plan, String> {
    if commit.trim().is_empty() {
        return Err(
            "name the commit you approved: local_search.status shows it with what is downloaded"
                .into(),
        );
    }
    Plan::new(Some(commit))
}

/// The offer as clients get it.
fn shown(offer: Offer) -> LocalSearchOffer {
    LocalSearchOffer {
        commit: offer.commit,
        downloads: offer
            .downloads
            .into_iter()
            .map(|download| LocalSearchDownload {
                what: download.what,
                from: download.from,
                approx_mib: download.approx_mib,
                sha256: download.sha256,
            })
            .collect(),
        disk_mib: offer.disk_mib,
        destination: offer.destination,
        ignored_environment: offer.ignored_environment,
    }
}

impl LocalSearch {
    /// What is installed, whether it runs, and what installing would download. `selected` is
    /// whether a search would reach it. It starts and downloads nothing.
    pub(super) async fn status(&self, selected: bool) -> Result<LocalSearchStatusResult, String> {
        let installed = searxng_env::status(&self.data_dir);
        let commit = installed.installed.map(|record| record.commit);
        let (state, problem) = match &commit {
            None => ("not_installed", None),
            Some(commit) => self.run_state(commit).await,
        };
        let offer = if commit.is_none() || installed.update_available {
            let plan = Plan::new(None)?;
            let ignored = searxng_env::dropped_variables(
                std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()),
            );
            let offer = searxng_env::offer(&plan, &self.data_dir, ignored);
            Some(shown(offer))
        } else {
            None
        };
        Ok(LocalSearchStatusResult {
            state: state.into(),
            selected,
            commit,
            previous: installed.previous,
            pinned: installed.pinned,
            update_available: installed.update_available,
            offer,
            job: self.job(),
            engines: self.engines(),
            problem,
            licence: searxng_env::LICENCE.into(),
            source: searxng_env::SOURCE.into(),
        })
    }

    /// The state of the install `commit` and why it failed last.
    async fn run_state(&self, commit: &str) -> (&'static str, Option<String>) {
        // The lock is held for as long as a start takes.
        let Ok(state) = tokio::time::timeout(STATUS_WAIT, self.state.lock()).await else {
            return ("starting", None);
        };
        if let Some((failed, message)) = &state.given_up
            && failed == commit
        {
            return ("failed", Some(message.clone()));
        }
        if let Some(running) = &state.running
            && running.commit == commit
            && running.process.ended().is_none()
        {
            self.ask_suspensions(running).await;
            return ("running", None);
        }
        ("stopped", state.last_failure.clone())
    }

    /// Every engine that may be on, and the ones that are paused.
    fn engines(&self) -> Vec<LocalSearchEngine> {
        let on = self.wanted().usable_engines();
        let paused = suspensions::read(&self.data_dir, imperium_api::time::unix_ms());
        imperium_config::local_search_engines()
            .into_iter()
            .map(|name| {
                let pause = paused.get(&name);
                LocalSearchEngine {
                    enabled: on.contains(&name),
                    suspended: pause.map(|pause| pause.reason.name().into()),
                    suspended_until_ms: pause.map(|pause| pause.until_ms),
                    name,
                }
            })
            .collect()
    }

    fn job(&self) -> Option<LocalSearchJob> {
        self.job
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn change_job(&self, change: impl FnOnce(&mut LocalSearchJob)) {
        let mut job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(job) = job.as_mut() {
            change(job);
        }
    }

    /// Starts installing the pinned SearXNG, which `commit` must name: it is what the user saw
    /// and said yes to. The job of an install that is running already is returned as it is.
    pub(super) fn install(
        self: &Arc<Self>,
        action: Action,
        commit: &str,
    ) -> Result<LocalSearchJob, String> {
        let plan = approved(commit)?;
        if action == Action::Update && searxng_env::managed(&self.data_dir).is_none() {
            return Err("local search is not installed, so there is nothing to update".into());
        }
        let Ok(working) = Arc::clone(&self.working).try_lock_owned() else {
            return self
                .job()
                .filter(|job| job.state == "running")
                .ok_or_else(|| BUSY.into());
        };
        let job = LocalSearchJob {
            action: action.name().into(),
            commit: plan.commit.clone(),
            state: "running".into(),
            step: "Starting".into(),
            log: Vec::new(),
            message: None,
        };
        *self.job.lock().unwrap_or_else(PoisonError::into_inner) = Some(job.clone());
        let this = Arc::clone(self);
        let handle = tokio::runtime::Handle::current();
        // A thread of its own: the runtime waits for its blocking tasks when the daemon stops, and
        // an install can take minutes. One that is cut off leaves nothing that looks installed.
        let started = std::thread::Builder::new()
            .name("local-search-install".into())
            .spawn(move || {
                this.run_install(&plan, &handle);
                drop(working);
            });
        if let Err(error) = started {
            let why = format!("the install could not start: {error}");
            self.change_job(|job| {
                job.state = "failed".into();
                job.message = Some(why.clone());
            });
            return Err(why);
        }
        Ok(job)
    }

    /// The install job, to its end.
    fn run_install(&self, plan: &Plan, handle: &tokio::runtime::Handle) {
        let mut on_event = |event: Event| {
            self.change_job(|job| match event {
                Event::Step(step) => job.step = step,
                Event::Output(line) => {
                    if job.log.len() >= LOG_LINES {
                        job.log.remove(0);
                    }
                    job.log.push(imperium_local::vllm_env::redact(&line));
                }
            });
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            (self.setup.install)(&self.data_dir, plan, handle, &mut on_event)
        }))
        .unwrap_or_else(|_| Err("the install failed inside the daemon".into()));
        match outcome {
            Ok(()) => {
                tracing::info!(commit = %plan.commit, "local search is installed");
                self.state.blocking_lock().forgive();
                self.change_job(|job| {
                    job.state = "done".into();
                    job.step = "Installed".into();
                });
            }
            Err(why) => {
                tracing::warn!("local search could not be installed: {why}");
                self.change_job(|job| {
                    job.state = "failed".into();
                    job.message = Some(why);
                });
            }
        }
    }

    /// Switches to the installed `commit`, which may be the one in use: one that kept failing is
    /// then started again by the next search. It downloads nothing.
    pub(super) async fn use_install(&self, commit: &str) -> Result<(), String> {
        let _working = self.working.try_lock().map_err(|_| BUSY.to_string())?;
        let mut state = self.state.lock().await;
        let (data_dir, commit) = (self.data_dir.clone(), commit.to_string());
        blocking(move || searxng_env::use_commit(&data_dir, &commit))
            .await
            .unwrap_or_else(|| Err("the daemon could not switch".into()))?;
        state.forgive();
        Ok(())
    }

    /// Stops the server and deletes every install. The settings are left as they are.
    pub(super) async fn remove(&self) -> Result<(), String> {
        let _working = self.working.try_lock().map_err(|_| BUSY.to_string())?;
        let mut state = self.state.lock().await;
        if let Some(running) = state.running.take() {
            self.stop(running).await;
        }
        let data_dir = self.data_dir.clone();
        blocking(move || searxng_env::remove(&data_dir))
            .await
            .unwrap_or_else(|| Err("the daemon could not remove it".into()))?;
        *state = State::default();
        *self.job.lock().unwrap_or_else(PoisonError::into_inner) = None;
        Ok(())
    }
}

impl DaemonState {
    /// `local_search.status`.
    pub(crate) async fn local_search_status(&self) -> Result<LocalSearchStatusResult, String> {
        let selected = {
            let web = &self.settings().web;
            web.search == "local" || web.search_fallback.iter().any(|name| name == "local")
        };
        self.managed_search().status(selected).await
    }

    /// `local_search.install` and `local_search.update`: `commit` is what the user approved.
    pub(crate) fn install_local_search(
        &self,
        action: Action,
        commit: &str,
    ) -> Result<LocalSearchJob, String> {
        self.managed_search().install(action, commit)
    }

    /// `local_search.use`.
    pub(crate) async fn use_local_search(
        &self,
        commit: &str,
    ) -> Result<LocalSearchStatusResult, String> {
        self.managed_search().use_install(commit).await?;
        self.local_search_status().await
    }

    /// `local_search.remove`.
    pub(crate) async fn remove_local_search(&self) -> Result<LocalSearchStatusResult, String> {
        self.managed_search().remove().await?;
        self.local_search_status().await
    }
}
