//! Recording calls, alerts, standings and usage totals in the ledger.

use super::*;

impl BudgetBook {
    /// Adds a call on `today` and returns the alerts it sets off.
    pub fn record(&self, today: NaiveDate, call: &CallUsage) -> Vec<Fired> {
        let extra = self.environment_budgets();
        let mut inner = lock(&self.inner);
        let (settings, ledger) = &mut *inner;
        let environment = call.environment_id.clone().unwrap_or_default();
        let source = call.source.clone().unwrap_or_default();
        let rows = ledger.days.entry(day(today)).or_default();
        let index = match rows.iter().position(|row| {
            row.environment == environment && row.source == source && row.spec == call.spec
        }) {
            Some(index) => index,
            None => {
                rows.push(Row {
                    environment,
                    source,
                    spec: call.spec.clone(),
                    ..Row::default()
                });
                rows.len() - 1
            }
        };
        let row = &mut rows[index];
        row.tokens = row.tokens.saturating_add(call.tokens);
        row.cost_usd += call.cost_usd.unwrap_or(0.0).max(0.0);
        if let Some(currency) = &call.currency {
            row.currency.clone_from(currency);
        }
        row.calls += 1;
        if let Some(oldest) = today.checked_sub_days(Days::new(KEEP_DAYS)) {
            let oldest = day(oldest);
            ledger.days.retain(|date, _| *date >= oldest);
        }

        let mut fired = Vec::new();
        for budget in settings.limits.iter().chain(extra.iter()) {
            let origin = Origin {
                environment: call.environment_id.as_deref(),
                spec: Some(&call.spec),
                source: call.source.as_deref(),
            };
            if !applies(budget, origin) {
                continue;
            }
            let (start, end) = window(budget.window, today, settings);
            let (tokens, cost) = used(ledger, budget, start, end);
            let share = share(budget, tokens, cost);
            let alerted = ledger.alerted.entry(budget.id.clone()).or_default();
            if alerted.window_start != day(start) {
                *alerted = Alerted {
                    window_start: day(start),
                    thresholds: Vec::new(),
                };
            }
            let crossed: Vec<u32> = thresholds(budget, settings)
                .into_iter()
                .filter(|t| share * 100.0 >= f64::from(*t) && !alerted.thresholds.contains(t))
                .collect();
            // One alert per call, for the highest threshold crossed; the others count as sent.
            if let Some(highest) = crossed.iter().max().copied() {
                alerted.thresholds.extend(crossed);
                alerted.thresholds.sort_unstable();
                fired.push(Fired {
                    budget: budget.clone(),
                    threshold: highest,
                    share,
                    window_end: end,
                });
            }
        }
        self.save(ledger);
        fired
    }

    /// Every budget's standing on `today`.
    pub fn standings(&self, today: NaiveDate) -> Vec<Standing> {
        let extra = self.environment_budgets();
        let inner = lock(&self.inner);
        let (settings, ledger) = &*inner;
        settings
            .limits
            .iter()
            .chain(extra.iter())
            .map(|budget| {
                let (start, end) = window(budget.window, today, settings);
                let (tokens, cost) = used(ledger, budget, start, end);
                let alerted = ledger
                    .alerted
                    .get(&budget.id)
                    .filter(|alerted| alerted.window_start == day(start))
                    .map(|alerted| alerted.thresholds.clone())
                    .unwrap_or_default();
                Standing {
                    budget: budget.clone(),
                    window_start: start,
                    window_end: end,
                    tokens,
                    cost_usd: cost,
                    share: share(budget, tokens, cost),
                    alerted,
                }
            })
            .collect()
    }

    /// Every used-up budget over a call from `origin` whose action is not `warn`, in
    /// configuration order.
    pub fn stops(&self, today: NaiveDate, origin: Origin<'_>) -> Vec<Stop> {
        self.standings(today)
            .into_iter()
            .filter(|standing| {
                standing.budget.action != BudgetAction::Warn
                    && standing.share >= 1.0
                    && applies(&standing.budget, origin)
            })
            .map(|standing| Stop {
                budget: standing.budget,
                window_end: standing.window_end,
            })
            .collect()
    }

    /// The room left in the cost limits of the budgets over a call from `origin` that block,
    /// the smallest of them; `None` when none has a cost limit. A budget that asks or warns is
    /// left out: the person can approve going past an ask budget (and may already have), so it
    /// is no ceiling, and calls in flight are not counted.
    pub fn remaining_cost_usd(&self, today: NaiveDate, origin: Origin<'_>) -> Option<f64> {
        self.standings(today)
            .into_iter()
            .filter(|standing| {
                standing.budget.action == BudgetAction::Block && applies(&standing.budget, origin)
            })
            .filter_map(|standing| {
                let limit = standing.budget.cost_usd.filter(|limit| *limit > 0.0)?;
                Some((limit - standing.cost_usd).max(0.0))
            })
            .reduce(f64::min)
    }

    /// The used-up budget, among those over a call from `origin`, that has the strongest action
    /// (block over ask); `None` when new turns may start.
    pub fn gate(&self, today: NaiveDate, origin: Origin<'_>) -> Option<Stop> {
        let mut stops = self.stops(today, origin);
        let at = stops
            .iter()
            .position(|stop| stop.budget.action == BudgetAction::Block)
            .unwrap_or(0);
        (!stops.is_empty()).then(|| stops.swap_remove(at))
    }

    /// Usage over the `days` days up to `today`, limited to `budget`'s scope when given:
    /// `(by day, by environment, by endpoint, by model)` as `(key, tokens, cost, calls)`.
    #[allow(clippy::type_complexity)]
    pub fn usage(
        &self,
        today: NaiveDate,
        days: u32,
        budget: Option<&Budget>,
    ) -> (Vec<Total>, Vec<Total>, Vec<Total>, Vec<Total>) {
        let inner = lock(&self.inner);
        let ledger = &inner.1;
        let first = today
            .checked_sub_days(Days::new(u64::from(days.max(1) - 1)))
            .unwrap_or(today);
        let mut by_day = Vec::new();
        let mut environments: HashMap<String, Total> = HashMap::new();
        let mut endpoints: HashMap<String, Total> = HashMap::new();
        let mut models: HashMap<String, Total> = HashMap::new();
        let mut date = first;
        while date <= today {
            let mut total = Total::new(day(date));
            for row in ledger.days.get(&day(date)).into_iter().flatten() {
                if let Some(budget) = budget
                    && !applies(budget, row.origin())
                {
                    continue;
                }
                total.add(row);
                if !row.environment.is_empty() {
                    environments
                        .entry(row.environment.clone())
                        .or_insert_with(|| Total::new(row.environment.clone()))
                        .add(row);
                }
                let endpoint = endpoint(&row.spec).to_string();
                endpoints
                    .entry(endpoint.clone())
                    .or_insert_with(|| Total::new(endpoint))
                    .add(row);
                models
                    .entry(row.spec.clone())
                    .or_insert_with(|| Total::new(row.spec.clone()))
                    .add(row);
            }
            by_day.push(total);
            date = date.succ_opt().unwrap_or(today + Days::new(1));
        }
        (
            by_day,
            ranked(environments),
            ranked(endpoints),
            ranked(models),
        )
    }

    pub(super) fn save(&self, ledger: &Ledger) {
        let Some(path) = &self.path else { return };
        let text = match serde_json::to_string(ledger) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(%error, "could not serialise the usage ledger");
                return;
            }
        };
        let temporary = path.with_extension("json.tmp");
        let written = imperium_api::fs::replace_file(path, &temporary, text);
        if let Err(error) = written {
            tracing::warn!(path = %path.display(), %error, "could not save the usage ledger");
        }
    }
}

impl Total {
    pub(super) fn new(key: String) -> Self {
        Total {
            key,
            tokens: 0,
            cost_usd: 0.0,
            calls: 0,
        }
    }

    pub(super) fn add(&mut self, row: &Row) {
        self.tokens = self.tokens.saturating_add(row.tokens);
        self.cost_usd += row.cost_usd;
        self.calls += row.calls;
    }
}

pub(super) fn ranked(totals: HashMap<String, Total>) -> Vec<Total> {
    let mut totals: Vec<Total> = totals.into_values().collect();
    totals.sort_by(|a, b| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then(b.tokens.cmp(&a.tokens))
            .then(a.key.cmp(&b.key))
    });
    totals
}

impl Row {
    pub(super) fn origin(&self) -> Origin<'_> {
        Origin {
            environment: Some(self.environment.as_str()).filter(|e| !e.is_empty()),
            spec: Some(&self.spec),
            source: Some(self.source.as_str()).filter(|s| !s.is_empty()),
        }
    }
}
