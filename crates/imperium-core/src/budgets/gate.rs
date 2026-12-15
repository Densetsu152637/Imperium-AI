//! The gate before every model call and subagent spawn, and API-call reservations.

use super::*;

/// The `-32008` error for a turn a used-up budget stops, unless every budget that stops it
/// only asks and was confirmed. An approval is remembered for the session's later model calls
/// ([`CallGate`]).
pub(crate) fn check(
    state: &DaemonState,
    session_id: &str,
    confirmed: bool,
) -> Result<(), ErrorObject> {
    let Some(session) = state.session(session_id) else {
        return Ok(());
    };
    let summary = state.summary(&session);
    let stops = stops_for(
        state,
        summary.environment_id.as_deref(),
        summary.model.as_deref(),
    );
    match verdict(&stops, confirmed) {
        Some(stop) => Err(stop_error(state, stop)),
        None => {
            if confirmed {
                for stop in &stops {
                    state.confirm_budget(&confirm_key(session_id, stop));
                }
            }
            Ok(())
        }
    }
}

/// The stop that refuses a session's turn: any budget that blocks, else (unless `confirmed`,
/// which covers every budget that asks) the first that asks.
fn verdict(stops: &[Stop], confirmed: bool) -> Option<&Stop> {
    stops
        .iter()
        .find(|stop| stop.budget.action == BudgetAction::Block)
        .or_else(|| stops.first().filter(|_| !confirmed))
}

/// The used-up budgets that stop a session's call to `model` (a catalog id or a spec) in
/// `environment`. Budgets scoped to an entry point such as the API do not apply.
pub(crate) fn stops_for(
    state: &DaemonState,
    environment: Option<&str>,
    model: Option<&str>,
) -> Vec<Stop> {
    let spec = model.map(|model| resolve_spec(state, model));
    state.budgets().stops(
        state.budget_today(),
        Origin {
            environment,
            spec: spec.as_deref(),
            source: None,
        },
    )
}

pub(super) fn confirm_key(session_id: &str, stop: &Stop) -> String {
    format!("{session_id}|{}|{}", stop.budget.id, stop.window_end)
}

/// A session's gate on its model calls and subagent spawns: a budget used up mid-turn stops
/// the next call, not only the next turn.
#[derive(Debug)]
pub struct CallGate {
    state: std::sync::Weak<DaemonState>,
    session_id: String,
}

impl CallGate {
    /// A gate for one session's calls; it holds the daemon weakly so it never keeps it alive.
    pub fn new(state: std::sync::Weak<DaemonState>, session_id: String) -> Self {
        Self { state, session_id }
    }
}

impl imperium_engine::BudgetGate for CallGate {
    fn check(&self, spec: &str) -> imperium_engine::BudgetVerdict {
        use imperium_engine::BudgetVerdict;
        let Some(state) = self.state.upgrade() else {
            return BudgetVerdict::Go;
        };
        let environment = state
            .session(&self.session_id)
            .and_then(|session| state.summary(&session).environment_id);
        let spec = (!spec.is_empty()).then_some(spec);
        let stops = stops_for(&state, environment.as_deref(), spec);
        // Block wins; otherwise the first budget that asks and was not approved yet.
        if let Some(stop) = stops
            .iter()
            .find(|stop| stop.budget.action == BudgetAction::Block)
        {
            return BudgetVerdict::Blocked(stop_error(&state, stop).message);
        }
        for stop in &stops {
            let key = confirm_key(&self.session_id, stop);
            if !state.budget_confirmed(&key) {
                let message = stop_error(&state, stop).message;
                return BudgetVerdict::Ask { message, key };
            }
        }
        BudgetVerdict::Go
    }

    fn confirm(&self, key: &str) {
        if let Some(state) = self.state.upgrade() {
            state.confirm_budget(key);
        }
    }

    fn record_charge(&self, spec: &str, cost: Option<f64>, currency: Option<&str>) -> bool {
        let Some(state) = self.state.upgrade() else {
            return false;
        };
        let environment_id = state
            .session(&self.session_id)
            .and_then(|session| state.summary(&session).environment_id);
        let call = CallUsage {
            environment_id,
            source: state.budgets().source_of(&self.session_id),
            spec: spec.to_string(),
            tokens: 0,
            cost_usd: cost,
            currency: currency.map(str::to_string),
        };
        record(&state, &call, Some(&self.session_id));
        true
    }

    fn remaining_usd(&self, spec: &str) -> Option<f64> {
        let state = self.state.upgrade()?;
        let environment = state
            .session(&self.session_id)
            .and_then(|session| state.summary(&session).environment_id);
        let spec = (!spec.is_empty()).then(|| resolve_spec(&state, spec));
        state.budgets().remaining_cost_usd(
            state.budget_today(),
            Origin {
                environment: environment.as_deref(),
                spec: spec.as_deref(),
                source: None,
            },
        )
    }
}

/// An admitted API call's claim on the budgets: what it is expected to use counts against them,
/// for calls that arrive meanwhile, until it is dropped (when the call has been recorded or
/// abandoned).
#[derive(Debug)]
pub(crate) struct ApiReservation {
    state: Arc<DaemonState>,
    id: u64,
}

impl Drop for ApiReservation {
    fn drop(&mut self) {
        self.state.budgets().release(self.id);
    }
}

/// Admits an API call to `spec` expected to use `tokens` and `cost_usd`, or says why a used-up
/// budget refuses it. An API call cannot be asked, so a budget that asks refuses it as one that
/// blocks does.
pub(crate) fn reserve_api_call(
    state: &Arc<DaemonState>,
    spec: &str,
    tokens: u64,
    cost_usd: f64,
) -> Result<ApiReservation, String> {
    let today = Local::now().date_naive();
    let origin = Origin {
        environment: None,
        spec: Some(spec),
        source: Some(SOURCE_API),
    };
    match state.budgets().reserve(today, origin, tokens, cost_usd) {
        Ok(id) => Ok(ApiReservation {
            state: Arc::clone(state),
            id,
        }),
        Err(stop) => {
            let label = label(state, &stop.budget);
            let reset = day(stop.window_end);
            Err(match stop.budget.action {
                BudgetAction::Block => {
                    format!("{label} is used up until {reset}; calls through the API are blocked.")
                }
                _ => format!(
                    "{label} is used up until {reset}; it asks before new work starts, and a call \
                     through the API cannot be asked, so it is refused."
                ),
            })
        }
    }
}

/// A model as a spec: catalog ids are looked up; specs pass through.
fn resolve_spec(state: &DaemonState, model: &str) -> String {
    if model.contains(':') {
        return model.to_string();
    }
    state
        .settings()
        .models
        .catalog
        .iter()
        .find(|entry| entry.id == model)
        .map_or_else(|| model.to_string(), |entry| entry.spec.clone())
}

fn stop_error(state: &DaemonState, stop: &Stop) -> ErrorObject {
    let label = label(state, &stop.budget);
    let reset = day(stop.window_end);
    let message = match stop.budget.action {
        BudgetAction::Block => {
            format!("{label} is used up until {reset}; new turns and model calls are blocked.")
        }
        _ => format!("{label} is used up until {reset}. Start the turn anyway?"),
    };
    let data = wire::BudgetStop {
        budget_id: stop.budget.id.clone(),
        label,
        action: action_to_wire(stop.budget.action),
        window_end: reset,
        message: message.clone(),
    };
    let mut error = ErrorObject::new(codes::BUDGET_EXCEEDED, message);
    error.data = serde_json::to_value(data).ok();
    error
}
