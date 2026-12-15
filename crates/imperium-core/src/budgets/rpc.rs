//! The `budgets.*` methods and the wire conversions.

use super::*;

/// The budgets and their standings, for `budgets.get` and `budgets.changed`.
pub(crate) fn result(state: &DaemonState) -> wire::BudgetsResult {
    let book = state.budgets();
    let today = Local::now().date_naive();
    wire::BudgetsResult {
        settings: settings_to_wire(&book.settings()),
        status: book
            .standings(today)
            .into_iter()
            .map(|standing| wire::BudgetStatus {
                label: label(state, &standing.budget),
                window_start: day(standing.window_start),
                window_end: day(standing.window_end),
                tokens_used: standing.tokens,
                cost_usd_used: standing.cost_usd,
                share: standing.share,
                alerted: standing.alerted,
                exceeded: standing.share >= 1.0,
                budget: budget_to_wire(&standing.budget),
            })
            .collect(),
    }
}

pub(super) fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

/// `budgets.get`.
pub(crate) fn get(state: &DaemonState) -> Result<wire::BudgetsResult, ErrorObject> {
    Ok(result(state))
}

/// `budgets.set`: gives new budgets ids, saves them, and applies them at once.
pub(crate) fn set(
    state: &DaemonState,
    params: wire::BudgetSettings,
) -> Result<wire::BudgetsResult, ErrorObject> {
    let mut settings = settings_from_wire(&params);
    for index in 0..settings.limits.len() {
        if settings.limits[index].id.trim().is_empty() {
            settings.limits[index].id = new_id(&settings.limits);
        }
    }
    let saved = imperium_config::save_budgets(state.paths(), &settings, std::env::vars())
        .map_err(|error| invalid(error.to_string()))?;
    state.budgets().set_settings(saved.clone());
    tracing::info!(budgets = saved.limits.len(), "a client changed the budgets");
    let result = result(state);
    state.announce(wire::BUDGETS_CHANGED, result.clone());
    Ok(result)
}

pub(super) fn new_id(limits: &[Budget]) -> String {
    (1..)
        .map(|n| format!("budget-{n}"))
        .find(|id| !limits.iter().any(|budget| budget.id == *id))
        .unwrap_or_default()
}

/// `budgets.usage`.
pub(crate) fn usage(
    state: &DaemonState,
    params: wire::BudgetsUsageParams,
) -> Result<wire::UsageReport, ErrorObject> {
    let days = params.days.unwrap_or(30).clamp(1, 400);
    let book = state.budgets();
    let budget = match &params.budget_id {
        Some(id) => Some(
            book.settings()
                .limits
                .into_iter()
                .find(|budget| budget.id == *id)
                .ok_or_else(|| invalid(format!("no budget {id:?}")))?,
        ),
        None => None,
    };
    let (by_day, environments, endpoints, models) =
        book.usage(Local::now().date_naive(), days, budget.as_ref());
    let amount = |total: Total, label: String| wire::UsageAmount {
        label,
        key: total.key,
        tokens: total.tokens,
        cost_usd: total.cost_usd,
        calls: total.calls,
    };
    Ok(wire::UsageReport {
        days: by_day
            .into_iter()
            .map(|t| {
                let key = t.key.clone();
                amount(t, key)
            })
            .collect(),
        environments: environments
            .into_iter()
            .map(|t| {
                let name = environment_label(state, &t.key);
                amount(t, name)
            })
            .collect(),
        endpoints: endpoints
            .into_iter()
            .map(|t| {
                let key = t.key.clone();
                amount(t, key)
            })
            .collect(),
        models: models
            .into_iter()
            .map(|t| {
                let key = t.key.clone();
                amount(t, key)
            })
            .collect(),
    })
}

pub(super) fn action_to_wire(action: BudgetAction) -> wire::BudgetAction {
    match action {
        BudgetAction::Warn => wire::BudgetAction::Warn,
        BudgetAction::Ask => wire::BudgetAction::Ask,
        BudgetAction::Block => wire::BudgetAction::Block,
    }
}

pub(super) fn convert<T: Serialize, U: serde::de::DeserializeOwned>(value: &T) -> U {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .expect("the wire and config budget shapes have the same fields")
}

pub(super) fn budget_to_wire(budget: &Budget) -> wire::Budget {
    convert(budget)
}

pub(super) fn settings_to_wire(settings: &BudgetSettings) -> wire::BudgetSettings {
    convert(settings)
}

pub(super) fn settings_from_wire(settings: &wire::BudgetSettings) -> BudgetSettings {
    let mut settings: BudgetSettings = convert(settings);
    for budget in &mut settings.limits {
        budget.id = budget.id.trim().to_string();
        budget.name = budget.name.trim().to_string();
        budget.target = budget.target.trim().to_string();
    }
    settings
}
