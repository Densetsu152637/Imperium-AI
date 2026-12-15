//! The budget book's configuration: loading it, environment limits, reservations and session sources.

use super::*;

impl Reserved {
    fn origin(&self) -> Origin<'_> {
        Origin {
            environment: self.environment.as_deref(),
            spec: Some(&self.spec),
            source: self.source.as_deref(),
        }
    }
}

impl BudgetBook {
    /// Reads the ledger at `path` (an unreadable one starts empty, with a warning).
    pub fn load(path: PathBuf, settings: BudgetSettings) -> Self {
        let ledger = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(path = %path.display(), %error, "the usage ledger is unreadable; starting a new one");
                Ledger::default()
            }),
            Err(_) => Ledger::default(),
        };
        BudgetBook {
            path: Some(path),
            inner: Mutex::new((settings, ledger)),
            reserved: Mutex::new(Vec::new()),
            environment_limits: Mutex::default(),
            next_reservation: std::sync::atomic::AtomicU64::new(1),
            sources: Mutex::default(),
        }
    }

    /// Sets the budgets environment `id`'s own configuration file asks for (none removes
    /// them). They are counted with the user's: shown among the standings, alerting, and
    /// stopping the environment's sessions.
    pub fn set_environment_limits(&self, id: &str, limits: Vec<Budget>) {
        let mut all = lock(&self.environment_limits);
        if limits.is_empty() {
            all.remove(id);
        } else {
            all.insert(id.to_string(), limits);
        }
    }

    pub(super) fn environment_budgets(&self) -> Vec<Budget> {
        lock(&self.environment_limits)
            .values()
            .flatten()
            .cloned()
            .collect()
    }

    /// Admits a call of `origin` expected to use `tokens` and `cost_usd`, unless a used-up
    /// budget that asks or blocks covers it. The check counts the calls admitted before and not
    /// yet recorded, and the call is entered among them atomically, so calls that arrive
    /// together cannot all pass a budget with room for one. Drop the reservation with
    /// [`BudgetBook::release`] once the call is recorded or abandoned.
    pub fn reserve(
        &self,
        today: NaiveDate,
        origin: Origin<'_>,
        tokens: u64,
        cost_usd: f64,
    ) -> Result<u64, Box<Stop>> {
        let mut reserved = lock(&self.reserved);
        let mut stop: Option<Stop> = None;
        for standing in self.standings(today) {
            let budget = &standing.budget;
            if budget.action == BudgetAction::Warn || !applies(budget, origin) {
                continue;
            }
            let (held_tokens, held_cost) = reserved
                .iter()
                .filter(|held| applies(budget, held.origin()))
                .fold((0u64, 0.0), |(t, c), held| {
                    (t.saturating_add(held.tokens), c + held.cost_usd)
                });
            let share = share(
                budget,
                standing.tokens.saturating_add(held_tokens),
                standing.cost_usd + held_cost,
            );
            if share < 1.0 {
                continue;
            }
            let stronger = match &stop {
                None => true,
                Some(current) => {
                    current.budget.action == BudgetAction::Ask
                        && budget.action == BudgetAction::Block
                }
            };
            if stronger {
                stop = Some(Stop {
                    budget: budget.clone(),
                    window_end: standing.window_end,
                });
            }
        }
        if let Some(stop) = stop {
            return Err(Box::new(stop));
        }
        let id = self
            .next_reservation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        reserved.push(Reserved {
            id,
            environment: origin.environment.map(str::to_string),
            spec: origin.spec.unwrap_or_default().to_string(),
            source: origin.source.map(str::to_string),
            tokens,
            cost_usd,
        });
        Ok(id)
    }

    /// Forgets a reservation made by [`BudgetBook::reserve`].
    pub fn release(&self, id: u64) {
        lock(&self.reserved).retain(|held| held.id != id);
    }

    /// Counts `session_id`'s model calls under `source` from now on, until as many
    /// [`BudgetBook::untag_session`] calls as tags were made.
    pub fn tag_session(&self, session_id: &str, source: &str) {
        let mut sources = lock(&self.sources);
        let entry = sources
            .entry(session_id.to_string())
            .or_insert_with(|| (source.to_string(), 0));
        entry.0 = source.to_string();
        entry.1 += 1;
    }

    /// Drops one tag of [`BudgetBook::tag_session`].
    pub fn untag_session(&self, session_id: &str) {
        let mut sources = lock(&self.sources);
        if let Some(entry) = sources.get_mut(session_id) {
            entry.1 = entry.1.saturating_sub(1);
            if entry.1 == 0 {
                sources.remove(session_id);
            }
        }
    }

    /// The source `session_id`'s calls count under now, if any.
    pub fn source_of(&self, session_id: &str) -> Option<String> {
        lock(&self.sources)
            .get(session_id)
            .map(|(source, _)| source.clone())
    }

    /// What calls from `source` cost today (local time), in US dollars.
    pub fn spent_today(&self, today: NaiveDate, source: &str) -> f64 {
        let scope = Budget {
            scope: BudgetScope::Source,
            target: source.to_string(),
            window: BudgetWindow::Daily,
            ..Budget::default()
        };
        let (days, ..) = self.usage(today, 1, Some(&scope));
        days.iter().map(|day| day.cost_usd).sum()
    }

    /// The budget settings now in force: the user's, without the environments' own limits.
    pub fn settings(&self) -> BudgetSettings {
        lock(&self.inner).0.clone()
    }

    /// Replaces the settings, forgetting the alerts of budgets that are gone, and saves the
    /// ledger.
    pub fn set_settings(&self, settings: BudgetSettings) {
        let extra = self.environment_budgets();
        let mut inner = lock(&self.inner);
        // Forget alerts of budgets that are gone.
        let ids: Vec<&str> = settings
            .limits
            .iter()
            .chain(extra.iter())
            .map(|b| b.id.as_str())
            .collect();
        inner.1.alerted.retain(|id, _| ids.contains(&id.as_str()));
        inner.0 = settings;
        self.save(&inner.1);
    }
}
