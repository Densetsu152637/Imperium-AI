//! Project agents: one long-lived session per project with `agent = true`, woken only by
//! events (schedules, finished sessions, messages from the user) and dispatching work into new
//! sessions with `start_session`. Between events it is idle and uses no tokens. It runs only
//! while the daemon runs.
//!
//! Environment agents use the same machinery keyed by agent: an environment holds zero or more
//! persistent agents, each keeping one session that is always available, dispatching into the
//! same environment, resuming its conversation after restarts (its session id is kept with the
//! agent), and compacting its conversation when a turn starts over the model's budget. Agents
//! of one environment run independently, each with its own name, role and session limits.
//!
//! An agent's permission profile (`EnvironmentAgent::permissions`) binds its own session and
//! every session it starts (and their subagents): the sessions carry the agent's id, look the
//! profile up when they start and read the same live handle afterwards, so a change applies at
//! once and a restart keeps the binding.
//!
//! The sessions an agent starts are background sessions: they rank below the user's sessions
//! and pause while the machine is busy. With `prefer_quiet` (the default) a session is created
//! at once but gets its brief only when the machine is quiet, or after `max_defer`. The waiting
//! brief is kept with the session, so a restart resumes the wait instead of losing it.

use imperium_api::time::unix_ms;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use chrono::{Local, NaiveDate};
use imperium_api::{Load, LoadView};
use imperium_automation::parse_duration;
use imperium_config::ProjectSettings;
use imperium_engine::{
    LaunchFuture, LaunchRequest, Session, SessionLauncher, Waited, wait_for_quiet,
};
use imperium_protocol::agents::EnvironmentAgent;
use imperium_protocol::initiative::StartedBy;
use imperium_protocol::session::SessionStatus;
use imperium_protocol::session::{AgentEvent, SessionEvent};
use tokio::sync::broadcast;

use crate::scheduler::DEFAULT_MAX_DEFER;
use crate::{DaemonState, SessionOptions};

mod environment;
mod launcher;
mod project;
pub(crate) use project::start;

pub(crate) use environment::restart_environment_agents;
pub(crate) use environment::start_environment_agents;
pub(crate) use environment::sync_environment_agent;
pub(crate) use environment::sync_environment_agent_report;

pub(crate) use environment::retitle_environment_agents;

use launcher::{Launcher, Target, dispatch};

/// Longest a dispatched session may run before its report is given up on.
const SESSION_TIMEOUT: Duration = Duration::from_secs(3600);

/// Where an agent's reports are delivered: whichever session the agent has now, so a report
/// from a session started before the agent restarted still reaches it.
#[derive(Debug, Default)]
struct AgentSlot {
    session: Mutex<Weak<Session>>,
    /// The environment agent this is, if it is one.
    agent_id: Option<String>,
}

impl AgentSlot {
    fn for_agent(agent_id: &str) -> Self {
        AgentSlot {
            session: Mutex::default(),
            agent_id: Some(agent_id.to_string()),
        }
    }

    fn set(&self, session: &Arc<Session>) {
        *self.session.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(session);
    }

    fn get(&self) -> Option<Arc<Session>> {
        self.session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()
    }
}

/// A running environment agent.
#[derive(Debug, Clone)]
struct EnvironmentAgentRun {
    environment_id: String,
    session: Arc<Session>,
}

/// The running project agents, by canonical project folder, and environment agents, by agent
/// id.
#[derive(Debug, Default)]
pub struct ProjectAgents {
    agents: Mutex<HashMap<PathBuf, Arc<Session>>>,
    environments: Mutex<HashMap<String, EnvironmentAgentRun>>,
    /// One lock per environment, held while its agents are synced, so two syncs never start the
    /// same agent twice.
    sync_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Each environment agent's launcher, by agent id. It outlives the agent's restarts, so the
    /// limits on the sessions it starts and the reports of sessions already running carry over.
    launchers: Mutex<HashMap<String, Arc<Launcher>>>,
}

impl ProjectAgents {
    fn lock_environments(&self) -> std::sync::MutexGuard<'_, HashMap<String, EnvironmentAgentRun>> {
        self.environments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn sync_lock(&self, environment_id: &str) -> Arc<Mutex<()>> {
        Arc::clone(
            self.sync_locks
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(environment_id.to_string())
                .or_default(),
        )
    }

    fn launchers(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Launcher>>> {
        self.launchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops tracking an environment agent (the caller forgets its session). Its launcher is
    /// kept: the agent starts again.
    pub fn forget_agent(&self, agent_id: &str) -> Option<Arc<Session>> {
        self.lock_environments()
            .remove(agent_id)
            .map(|run| run.session)
    }

    /// A persistent agent's session, if it is running.
    pub fn agent(&self, agent_id: &str) -> Option<Arc<Session>> {
        self.lock_environments()
            .get(agent_id)
            .map(|run| Arc::clone(&run.session))
    }

    /// The running agents of one environment: agent id and session, by agent id.
    pub fn agents_of(&self, environment_id: &str) -> Vec<(String, Arc<Session>)> {
        let mut agents: Vec<_> = self
            .lock_environments()
            .iter()
            .filter(|(_, run)| run.environment_id == environment_id)
            .map(|(id, run)| (id.clone(), Arc::clone(&run.session)))
            .collect();
        agents.sort_by(|a, b| a.0.cmp(&b.0));
        agents
    }

    /// Every running persistent agent: environment id, agent id and session id, sorted.
    pub fn environment_agents(&self) -> Vec<(String, String, String)> {
        let mut agents: Vec<_> = self
            .lock_environments()
            .iter()
            .map(|(id, run)| {
                (
                    run.environment_id.clone(),
                    id.clone(),
                    run.session.id().to_string(),
                )
            })
            .collect();
        agents.sort();
        agents
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Arc<Session>>> {
        self.agents.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every project and environment agent session.
    pub fn sessions(&self) -> Vec<Arc<Session>> {
        let mut sessions: Vec<Arc<Session>> = self.lock().values().cloned().collect();
        sessions.extend(
            self.lock_environments()
                .values()
                .map(|run| Arc::clone(&run.session)),
        );
        sessions
    }

    /// The agent session for a project folder, if it has one.
    pub fn get(&self, project: &Path) -> Option<Arc<Session>> {
        self.lock().get(&canonical(project)).cloned()
    }

    /// Projects with a running agent and their agent sessions.
    pub fn list(&self) -> Vec<(PathBuf, String)> {
        let mut agents: Vec<_> = self
            .lock()
            .iter()
            .map(|(path, session)| (path.clone(), session.id().to_string()))
            .collect();
        agents.sort();
        agents
    }
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The key a project agent attached to an environment is registered under (and the "project"
/// `imperium project tell` names it by): `environment:<id>`.
pub(crate) fn environment_key(environment_id: &str) -> PathBuf {
    PathBuf::from(format!("environment:{environment_id}"))
}

/// A dispatched session's brief that was waiting for a quiet machine when the daemon stopped
/// (restored by [`DaemonState::resume_sessions`]).
#[derive(Debug)]
pub(crate) struct PendingBrief {
    pub project: String,
    pub session: Arc<Session>,
    pub events: broadcast::Receiver<AgentEvent>,
    pub brief: String,
    /// When it gets its brief whatever the load.
    pub until_unix_ms: u64,
}
