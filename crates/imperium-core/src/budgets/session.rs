//! Daemon side: recording a session's model calls and sending alerts.

use super::*;

/// Records a session's model calls and sends the alerts they set off.
pub(crate) fn watch_session(
    state: &Arc<DaemonState>,
    session_id: String,
    environment_id: Option<String>,
    mut events: broadcast::Receiver<AgentEvent>,
) {
    let daemon = Arc::downgrade(state);
    tokio::spawn(async move {
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            let SessionEvent::ModelCallCompleted {
                model,
                usage,
                cost_usd,
                cost_currency,
                ..
            } = event.event
            else {
                continue;
            };
            let Some(state) = daemon.upgrade() else {
                return;
            };
            // A wake's turn, or a session auto-fix started, counts under its source too.
            let call = CallUsage {
                environment_id: environment_id.clone(),
                source: state.budgets().source_of(&session_id),
                spec: model,
                tokens: usage.prompt_tokens.saturating_add(usage.completion_tokens),
                cost_usd,
                currency: cost_currency,
            };
            record(&state, &call, Some(&session_id));
        }
    });
}

/// Records a call today, sends its alerts, and tells clients the new standings.
pub(crate) fn record(state: &DaemonState, call: &CallUsage, session_id: Option<&str>) {
    let today = Local::now().date_naive();
    let fired = state.budgets().record(today, call);
    for alert in fired {
        let label = label(state, &alert.budget);
        let message = alert_message(&label, &alert);
        tracing::info!(budget = %alert.budget.id, threshold = alert.threshold, "budget alert");
        state.announce(
            wire::BUDGETS_ALERT,
            wire::BudgetAlert {
                budget_id: alert.budget.id.clone(),
                label,
                threshold: alert.threshold,
                share: alert.share,
                action: action_to_wire(alert.budget.action),
                window_end: day(alert.window_end),
                message,
                session_id: session_id.map(str::to_string),
            },
        );
    }
    if !state.budgets().settings().limits.is_empty() {
        state.announce(wire::BUDGETS_CHANGED, result(state));
    }
}

pub(super) fn alert_message(label: &str, alert: &Fired) -> String {
    let percent = (alert.share * 100.0).round();
    let reset = day(alert.window_end);
    if alert.share >= 1.0 {
        let then = match alert.budget.action {
            BudgetAction::Warn => "",
            BudgetAction::Ask => " New turns and model calls ask first.",
            BudgetAction::Block => " New turns and model calls are blocked.",
        };
        format!("{label} is used up ({percent}%) until {reset}.{then}")
    } else {
        format!(
            "{label} is at {percent}% (alert at {}%); it resets on {reset}.",
            alert.threshold
        )
    }
}

/// A readable name for a budget: its own, else its scope and window.
pub(super) fn label(state: &DaemonState, budget: &Budget) -> String {
    if !budget.name.trim().is_empty() {
        return budget.name.trim().to_string();
    }
    let window = match budget.window {
        BudgetWindow::Daily => "daily",
        BudgetWindow::Weekly => "weekly",
        BudgetWindow::Monthly => "monthly",
    };
    let scope = match budget.scope {
        BudgetScope::Global => "All usage".to_string(),
        BudgetScope::Environment => state
            .environments()
            .find(&budget.target)
            .map_or_else(|_| budget.target.clone(), |env| env.name),
        BudgetScope::Endpoint | BudgetScope::Model => budget.target.clone(),
        BudgetScope::Source if budget.target == SOURCE_API => "API calls".to_string(),
        BudgetScope::Source if budget.target == SOURCE_AUTOFIX => "Auto-fix wakes".to_string(),
        BudgetScope::Source => budget.target.clone(),
    };
    format!("{scope}, {window}")
}

pub(super) fn environment_label(state: &DaemonState, id: &str) -> String {
    state
        .environments()
        .find(id)
        .map_or_else(|_| id.to_string(), |env| env.name)
}
