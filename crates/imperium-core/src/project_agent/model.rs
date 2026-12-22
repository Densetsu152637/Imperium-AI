//! A persistent agent's chosen model: looking its name up, checking it can be used, and putting
//! the agent's session on it without starting a new one.

use std::sync::Arc;
use std::time::Duration;

use imperium_engine::{ResolvedModel, Session, SwitchError};
use imperium_protocol::agents::EnvironmentAgent;

use super::{ProjectAgents, restart_environment_agents};
use crate::DaemonState;

/// How often a switch waiting for the running turn to end looks again.
const BUSY_RETRY: Duration = Duration::from_millis(100);

impl ProjectAgents {
    fn lock_cleared_models(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<String>> {
        self.cleared_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records that the agent's chosen model was cleared, or that it no longer needs to be.
    pub(crate) fn note_model_cleared(&self, agent_id: &str, cleared: bool) {
        let mut agents = self.lock_cleared_models();
        if cleared {
            agents.insert(agent_id.to_string());
        } else {
            agents.remove(agent_id);
        }
    }

    pub(super) fn model_cleared(&self, agent_id: &str) -> bool {
        self.lock_cleared_models().contains(agent_id)
    }
}

/// The spec `name` stands for: a model table id or spec, else the alias (or local id) of one
/// model. A name none of those know is left for the resolver to refuse.
fn spec_of(daemon: &DaemonState, name: &str) -> Result<String, String> {
    let settings = daemon.settings();
    let catalog = &settings.models.catalog;
    if let Some(row) = catalog
        .iter()
        .find(|row| row.id == name || row.spec == name)
    {
        return Ok(row.spec.clone());
    }
    let mut specs: Vec<String> = catalog
        .iter()
        .filter(|row| row.alias.as_deref() == Some(name))
        .map(|row| row.spec.clone())
        .collect();
    specs.extend(
        daemon
            .local_models()
            .models
            .iter()
            .filter(|row| row.alias.as_deref() == Some(name) || row.id == name)
            .map(|row| format!("{}:{}", row.runtime, row.id)),
    );
    specs.sort();
    specs.dedup();
    match specs.as_slice() {
        [] => Ok(name.to_string()),
        [spec] => Ok(spec.clone()),
        _ => Err(format!(
            "more than one model is called that ({}); name one of them",
            specs.join(", ")
        )),
    }
}

/// The model `name` (`None`: the default) stands for, checked to be usable now without loading
/// it: configured, with its key, switched on and, when local, downloaded. The reason names it.
pub(super) fn usable(daemon: &DaemonState, name: Option<&str>) -> Result<ResolvedModel, String> {
    let label = name.map_or_else(
        || "the default model".to_string(),
        |name| format!("the model {name:?}"),
    );
    let unavailable = |why: String| format!("{label} is unavailable: {why}");
    let spec = name
        .map(|name| spec_of(daemon, name))
        .transpose()
        .map_err(unavailable)?;
    let model = daemon
        .resolve_usable_model(spec.as_deref())
        .map_err(|error| unavailable(error.to_string()))?;
    daemon.check_selectable(&model).map_err(unavailable)?;
    Ok(model)
}

/// Puts `session` on `model` from its next turn, keeping its conversation. A running turn keeps
/// its model: the switch is made when it ends, unless the agent's model changed again meanwhile.
pub(super) fn switch_from_next_turn(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent: &EnvironmentAgent,
    session: Arc<Session>,
    model: ResolvedModel,
) {
    let daemon = Arc::downgrade(daemon);
    let environment_id = environment_id.to_string();
    let (agent_id, wanted) = (agent.id.clone(), agent.model.clone());
    tokio::spawn(async move {
        loop {
            let still_wanted = daemon.upgrade().is_some_and(|daemon| {
                daemon
                    .environments()
                    .get(&environment_id)
                    .is_some_and(|env| {
                        env.agents
                            .iter()
                            .any(|agent| agent.id == agent_id && agent.model == wanted)
                    })
            });
            if !still_wanted {
                return;
            }
            match session.set_model(model.clone()).await {
                Err(SwitchError::Busy) => tokio::time::sleep(BUSY_RETRY).await,
                Err(error) => {
                    tracing::warn!(agent = %agent_id, model = %model.spec, %error, "could not switch the agent's model");
                    return;
                }
                Ok(_) => return,
            }
        }
    });
}

/// Applies an agent's changed model: a running agent keeps its session and uses it from its
/// next turn. An agent that is not running, or whose new model cannot be used, is started again,
/// which leaves it not started with the reason when the model is unusable. Returns the agents
/// that could not start and why, by agent id.
pub(crate) fn apply_agent_model(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
) -> Vec<(String, String)> {
    let Some(env) = daemon.environments().get(environment_id) else {
        return Vec::new();
    };
    let Some(agent) = env.agents.iter().find(|agent| agent.id == agent_id) else {
        return Vec::new();
    };
    let running = daemon.project_agents().agent(agent_id);
    if let Some(session) = running
        && let Ok(model) = usable(daemon, agent.model.as_deref())
    {
        daemon.project_agents().note_model_cleared(agent_id, false);
        if session.model().as_deref() != Some(model.spec.as_str()) {
            switch_from_next_turn(daemon, environment_id, agent, session, model);
        }
        return Vec::new();
    }
    restart_environment_agents(daemon, environment_id, Some(agent_id))
}
