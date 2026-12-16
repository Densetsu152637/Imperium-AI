//! The `initiative.*` methods a client calls.

use crate::{DaemonState, SessionOptions};
use imperium_protocol::agents::EnvironmentAgent;
use imperium_protocol::initiative::{
    InitiativeRef, InitiativeStartResult, InitiativeState, InitiativeSuggestionRef, StartedBy,
    SuggestionStatus, WorkSuggestion,
};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::EnvironmentInfo;
use std::sync::Arc;

use super::checks::with_source;
use super::run::run_review;
use super::schedule::{Trigger, announce, gate, state};

/// An invalid-params error with this message.
fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

/// The environment and agent a request names; the agent must be one of that environment's.
fn subject(
    daemon: &DaemonState,
    environment_id: &str,
    agent_id: &str,
) -> Result<(EnvironmentInfo, EnvironmentAgent), ErrorObject> {
    let env = daemon
        .environments()
        .get(environment_id)
        .ok_or_else(|| invalid(format!("no environment {environment_id:?}")))?;
    let agent = env
        .agents
        .iter()
        .find(|agent| agent.id == agent_id)
        .cloned()
        .ok_or_else(|| invalid(format!("no agent {agent_id:?} in {}", env.name)))?;
    Ok((env, agent))
}

/// An agent's initiative as its panel shows it.
pub(crate) fn get(
    daemon: &Arc<DaemonState>,
    params: InitiativeRef,
) -> Result<InitiativeState, ErrorObject> {
    let (env, agent) = subject(daemon, &params.environment_id, &params.agent_id)?;
    Ok(state(daemon, &env, &agent))
}

/// Dismisses an open suggestion; an error when it is not open.
pub(crate) fn dismiss(
    daemon: &Arc<DaemonState>,
    params: InitiativeSuggestionRef,
) -> Result<(), ErrorObject> {
    subject(daemon, &params.environment_id, &params.agent_id)?;
    if !daemon.initiative().close_suggestion(
        &params.agent_id,
        &params.suggestion_id,
        SuggestionStatus::Dismissed,
        None,
    ) {
        return Err(invalid("that suggestion is not open"));
    }
    announce(daemon, &params.agent_id);
    Ok(())
}

/// Starts an open suggestion as the user's own session, with its prompt as the first message.
/// A used-up budget that asks or blocks refuses it with the budget's own message.
pub(crate) fn start_suggestion(
    daemon: &Arc<DaemonState>,
    params: InitiativeSuggestionRef,
) -> Result<InitiativeStartResult, ErrorObject> {
    let (env, agent) = subject(daemon, &params.environment_id, &params.agent_id)?;
    let suggestion = daemon
        .initiative()
        .suggestion(&agent.id, &params.suggestion_id)
        .filter(|suggestion| suggestion.status == SuggestionStatus::Open)
        .ok_or_else(|| invalid("that suggestion is not open"))?;
    let session = create_for(daemon, &env, &agent, &suggestion)?;
    let id = session.id().to_string();
    if let Err(stop) = crate::budgets::check(daemon, &id, false) {
        let _ = daemon.delete_session(&id, false);
        return Err(stop);
    }
    if session
        .send(with_source(&suggestion.prompt, Some(&suggestion.source)))
        .is_err()
    {
        let _ = daemon.delete_session(&id, false);
        return Err(ErrorObject::new(
            codes::INTERNAL_ERROR,
            "the session closed before it started",
        ));
    }
    daemon.initiative().close_suggestion(
        &agent.id,
        &suggestion.id,
        SuggestionStatus::Started,
        Some(id.clone()),
    );
    announce(daemon, &agent.id);
    Ok(InitiativeStartResult { session_id: id })
}

/// Creates the session a suggestion becomes, tagged with who suggested it and why.
fn create_for(
    daemon: &Arc<DaemonState>,
    env: &EnvironmentInfo,
    agent: &EnvironmentAgent,
    suggestion: &WorkSuggestion,
) -> Result<Arc<imperium_engine::Session>, ErrorObject> {
    let (session, _events) = daemon
        .create_in_environment(
            &env.id,
            None,
            SessionOptions {
                started_by: Some(StartedBy {
                    environment_id: env.id.clone(),
                    environment_name: env.name.clone(),
                    agent_id: agent.id.clone(),
                    agent_name: agent.name.clone(),
                    kind: "suggestion".into(),
                    reason: suggestion.reason.clone(),
                    source: Some(suggestion.source.clone()),
                }),
                // The session the user starts from a suggestion keeps the agent's permission
                // profile, so a locked agent cannot widen itself by suggesting work.
                agent_id: Some(agent.id.clone()),
                ..SessionOptions::default()
            },
        )
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?;
    Ok(session)
}

/// Reviews now, at a person's request; the result arrives as `initiative.changed`. What stops it
/// at once (initiative off, the agent busy, a used-up budget) is the caller's error.
pub(crate) fn review_now(
    daemon: &Arc<DaemonState>,
    params: InitiativeRef,
) -> Result<(), ErrorObject> {
    let (env, agent) = subject(daemon, &params.environment_id, &params.agent_id)?;
    let session = gate(daemon, &env, &agent, Trigger::User).map_err(invalid)?;
    crate::budgets::check(daemon, session.id(), false)?;
    let daemon = Arc::clone(daemon);
    tokio::spawn(async move {
        if let Err(reason) = run_review(&daemon, &agent.id, Trigger::User).await {
            tracing::info!(agent = %agent.name, %reason, "initiative review did not finish");
        }
    });
    Ok(())
}
