//! Budget windows and scopes: pure date and matching rules.

use super::*;

pub(super) fn day(date: NaiveDate) -> String {
    date.format(DATE).to_string()
}

pub(super) fn endpoint(spec: &str) -> &str {
    spec.split_once(':').map_or(spec, |(endpoint, _)| endpoint)
}

/// Whether a budget counts a call (or covers a session) from `origin`.
pub(super) fn applies(budget: &Budget, origin: Origin<'_>) -> bool {
    let target = budget.target.trim();
    match budget.scope {
        BudgetScope::Global => true,
        BudgetScope::Environment => origin.environment == Some(target),
        BudgetScope::Endpoint => origin.spec.is_some_and(|spec| endpoint(spec) == target),
        BudgetScope::Model => origin.spec == Some(target),
        BudgetScope::Source => origin.source == Some(target),
    }
}

pub(super) fn thresholds(budget: &Budget, settings: &BudgetSettings) -> Vec<u32> {
    let mut list = budget
        .thresholds
        .clone()
        .unwrap_or_else(|| settings.thresholds.clone());
    if list.is_empty() {
        list = DEFAULT_THRESHOLDS.to_vec();
    }
    list.sort_unstable();
    list.dedup();
    list
}

/// Tokens and cost a budget counts in `[start, end)`.
pub(super) fn used(
    ledger: &Ledger,
    budget: &Budget,
    start: NaiveDate,
    end: NaiveDate,
) -> (u64, f64) {
    let (start, end) = (day(start), day(end));
    let mut tokens = 0u64;
    let mut cost = 0.0;
    for (_, rows) in ledger.days.range(start..end) {
        for row in rows {
            if applies(budget, row.origin()) {
                tokens = tokens.saturating_add(row.tokens);
                cost += row.cost_usd;
            }
        }
    }
    (tokens, cost)
}

/// How far along a budget is: the larger of its token and cost shares.
pub(super) fn share(budget: &Budget, tokens: u64, cost: f64) -> f64 {
    let by_tokens = budget
        .tokens
        .filter(|limit| *limit > 0)
        .map_or(0.0, |limit| tokens as f64 / limit as f64);
    let by_cost = budget
        .cost_usd
        .filter(|limit| *limit > 0.0)
        .map_or(0.0, |limit| cost / limit);
    by_tokens.max(by_cost)
}

pub(super) fn weekday(start: WeekStart) -> Weekday {
    match start {
        WeekStart::Monday => Weekday::Mon,
        WeekStart::Tuesday => Weekday::Tue,
        WeekStart::Wednesday => Weekday::Wed,
        WeekStart::Thursday => Weekday::Thu,
        WeekStart::Friday => Weekday::Fri,
        WeekStart::Saturday => Weekday::Sat,
        WeekStart::Sunday => Weekday::Sun,
    }
}

/// The window holding `today`: its first day and the day after its last.
pub(crate) fn window(
    kind: BudgetWindow,
    today: NaiveDate,
    settings: &BudgetSettings,
) -> (NaiveDate, NaiveDate) {
    match kind {
        BudgetWindow::Daily => (today, today + Days::new(1)),
        BudgetWindow::Weekly => {
            let back = (today.weekday().num_days_from_monday() + 7
                - weekday(settings.week_start).num_days_from_monday())
                % 7;
            let start = today - Days::new(u64::from(back));
            (start, start + Days::new(7))
        }
        BudgetWindow::Monthly => {
            let reset = settings.month_start_day.clamp(1, 28);
            let this_month = today.with_day(reset).unwrap_or(today);
            let start = if today.day() >= reset {
                this_month
            } else {
                this_month - Months::new(1)
            };
            (start, start + Months::new(1))
        }
    }
}
