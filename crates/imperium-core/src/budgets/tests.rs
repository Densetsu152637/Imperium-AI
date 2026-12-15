use super::gate::confirm_key;
use super::*;

fn date(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, DATE).unwrap()
}

#[test]
fn windows_follow_the_week_start_and_month_reset_day() {
    let mut settings = BudgetSettings::default();
    // 2026-11-11 is a Wednesday.
    let today = date("2026-11-11");
    assert_eq!(
        window(BudgetWindow::Daily, today, &settings),
        (today, date("2026-11-12"))
    );
    assert_eq!(
        window(BudgetWindow::Weekly, today, &settings),
        (date("2026-11-09"), date("2026-11-16"))
    );
    settings.week_start = WeekStart::Wednesday;
    assert_eq!(
        window(BudgetWindow::Weekly, today, &settings),
        (today, date("2026-11-18"))
    );
    settings.week_start = WeekStart::Sunday;
    assert_eq!(
        window(BudgetWindow::Weekly, today, &settings).0,
        date("2026-11-08")
    );
    assert_eq!(
        window(BudgetWindow::Monthly, today, &settings),
        (date("2026-11-01"), date("2026-12-01"))
    );
    settings.month_start_day = 15;
    assert_eq!(
        window(BudgetWindow::Monthly, today, &settings),
        (date("2026-10-15"), date("2026-11-15"))
    );
    assert_eq!(
        window(BudgetWindow::Monthly, date("2026-11-15"), &settings),
        (date("2026-11-15"), date("2026-12-15"))
    );
    // Across a year.
    assert_eq!(
        window(BudgetWindow::Monthly, date("2027-01-03"), &settings),
        (date("2026-12-15"), date("2027-01-15"))
    );
}

fn call(environment: Option<&str>, spec: &str, tokens: u64, cost: Option<f64>) -> CallUsage {
    CallUsage {
        environment_id: environment.map(str::to_string),
        source: None,
        spec: spec.into(),
        tokens,
        cost_usd: cost,
        currency: None,
    }
}

fn origin<'a>(environment: Option<&'a str>, spec: Option<&'a str>) -> Origin<'a> {
    Origin {
        environment,
        spec,
        source: None,
    }
}

fn settings(limits: Vec<Budget>) -> BudgetSettings {
    BudgetSettings {
        limits,
        ..BudgetSettings::default()
    }
}

fn weekly_env(tokens: u64, action: BudgetAction) -> Budget {
    Budget {
        id: "work".into(),
        scope: BudgetScope::Environment,
        target: "e1".into(),
        window: BudgetWindow::Weekly,
        tokens: Some(tokens),
        action,
        ..Budget::default()
    }
}

#[test]
fn an_environments_own_budgets_count_beside_the_users_and_can_be_taken_away() {
    let dir = tempfile::tempdir().unwrap();
    let book = BudgetBook::load(dir.path().join("usage.json"), settings(Vec::new()));
    let today = date("2026-11-11");
    book.set_environment_limits(
        "e1",
        vec![Budget {
            id: "e1:cap".into(),
            ..weekly_env(100, BudgetAction::Block)
        }],
    );
    assert!(book.gate(today, origin(Some("e1"), Some("x:m"))).is_none());
    let fired = book.record(today, &call(Some("e1"), "x:m", 150, None));
    assert!(!fired.is_empty(), "the budget alerts like any other");
    let stop = book.gate(today, origin(Some("e1"), Some("x:m"))).unwrap();
    assert_eq!(stop.budget.id, "e1:cap");
    // Another environment is not stopped, and the user's saved budgets never held it.
    assert!(book.gate(today, origin(Some("e2"), Some("x:m"))).is_none());
    assert!(book.settings().limits.is_empty());
    assert_eq!(book.standings(today).len(), 1);
    // Taking the file away takes its budgets away.
    book.set_environment_limits("e1", Vec::new());
    assert!(book.gate(today, origin(Some("e1"), Some("x:m"))).is_none());
    assert!(book.standings(today).is_empty());
}

#[test]
fn an_approval_is_for_one_window_of_one_budget_in_one_session() {
    let stop = |window_end: &str| Stop {
        budget: weekly_env(1, BudgetAction::Ask),
        window_end: date(window_end),
    };
    let this_week = confirm_key("s1", &stop("2026-11-16"));
    assert_eq!(this_week, confirm_key("s1", &stop("2026-11-16")));
    // The window rolled over, or another session: asked again.
    assert_ne!(this_week, confirm_key("s1", &stop("2026-11-23")));
    assert_ne!(this_week, confirm_key("s2", &stop("2026-11-16")));
}

#[test]
fn stops_lists_every_used_up_budget_and_gate_prefers_block() {
    let dir = tempfile::tempdir().unwrap();
    let book = BudgetBook::load(
        dir.path().join("usage.json"),
        settings(vec![
            Budget {
                id: "a".into(),
                ..weekly_env(10, BudgetAction::Ask)
            },
            Budget {
                id: "b".into(),
                ..weekly_env(10, BudgetAction::Ask)
            },
            Budget {
                id: "c".into(),
                ..weekly_env(10, BudgetAction::Warn)
            },
        ]),
    );
    let today = date("2026-11-11");
    book.record(today, &call(Some("e1"), "x:m", 50, None));
    let ids = |stops: Vec<Stop>| -> Vec<String> {
        stops.into_iter().map(|stop| stop.budget.id).collect()
    };
    assert_eq!(
        ids(book.stops(today, origin(Some("e1"), Some("x:m")))),
        ["a", "b"]
    );
    assert!(
        book.stops(today, origin(Some("other"), Some("x:m")))
            .is_empty()
    );
    assert_eq!(
        book.gate(today, origin(Some("e1"), None))
            .unwrap()
            .budget
            .action,
        BudgetAction::Ask
    );
}

fn thresholds_of(fired: &[Fired]) -> Vec<u32> {
    fired.iter().map(|alert| alert.threshold).collect()
}

#[test]
fn each_threshold_alerts_once_per_window_and_again_after_rollover() {
    let dir = tempfile::tempdir().unwrap();
    let book = BudgetBook::load(
        dir.path().join("usage.json"),
        settings(vec![weekly_env(1000, BudgetAction::Warn)]),
    );
    let monday = date("2026-11-09");
    assert!(
        book.record(monday, &call(Some("e1"), "a:m", 400, None))
            .is_empty()
    );
    // Another environment does not count.
    assert!(
        book.record(monday, &call(Some("e2"), "a:m", 900, None))
            .is_empty()
    );
    assert_eq!(
        thresholds_of(&book.record(monday, &call(Some("e1"), "a:m", 200, None))),
        [50]
    );
    // Still over 50, under 80: nothing new.
    assert!(
        book.record(date("2026-11-10"), &call(Some("e1"), "a:m", 50, None))
            .is_empty()
    );
    // One call past both 80 and 100 sends one alert, for 100, and 80 counts as sent.
    let fired = book.record(date("2026-11-11"), &call(Some("e1"), "a:m", 500, None));
    assert_eq!(thresholds_of(&fired), [100]);
    assert!(fired[0].share >= 1.0);
    assert_eq!(fired[0].window_end, date("2026-11-16"));
    assert!(
        book.record(date("2026-11-15"), &call(Some("e1"), "a:m", 500, None))
            .is_empty()
    );
    let standing = &book.standings(date("2026-11-15"))[0];
    assert_eq!(standing.tokens, 1650);
    assert_eq!(standing.alerted, [50, 80, 100]);

    // The next week starts empty and alerts again.
    let next = date("2026-11-16");
    let standing = &book.standings(next)[0];
    assert_eq!((standing.tokens, standing.alerted.len()), (0, 0));
    assert_eq!(
        thresholds_of(&book.record(next, &call(Some("e1"), "a:m", 600, None))),
        [50]
    );
}

#[test]
fn cost_budgets_count_priced_calls_and_the_further_limit_wins() {
    let book = BudgetBook {
        path: None,
        reserved: Mutex::new(Vec::new()),
        environment_limits: Mutex::default(),
        next_reservation: std::sync::atomic::AtomicU64::new(1),
        sources: Mutex::default(),
        inner: Mutex::new((
            settings(vec![Budget {
                id: "router".into(),
                scope: BudgetScope::Endpoint,
                target: "router".into(),
                window: BudgetWindow::Daily,
                tokens: Some(1_000_000),
                cost_usd: Some(1.0),
                thresholds: Some(vec![90]),
                ..Budget::default()
            }]),
            Ledger::default(),
        )),
    };
    let today = date("2026-11-10");
    // A local model without prices counts tokens only, and another endpoint not at all.
    book.record(today, &call(None, "llamacpp:q", 5_000_000, None));
    assert!(
        book.record(today, &call(None, "router:big", 1000, Some(0.5)))
            .is_empty()
    );
    assert_eq!(
        thresholds_of(&book.record(today, &call(None, "router:big", 1000, Some(0.45)))),
        [90]
    );
    let standing = &book.standings(today)[0];
    assert_eq!(standing.tokens, 2000);
    assert!((standing.share - 0.95).abs() < 1e-9, "{}", standing.share);
}

#[test]
fn used_up_budgets_ask_or_block_new_turns_in_their_scope() {
    let book = BudgetBook {
        path: None,
        reserved: Mutex::new(Vec::new()),
        environment_limits: Mutex::default(),
        next_reservation: std::sync::atomic::AtomicU64::new(1),
        sources: Mutex::default(),
        inner: Mutex::new((
            settings(vec![
                weekly_env(100, BudgetAction::Ask),
                Budget {
                    id: "model".into(),
                    scope: BudgetScope::Model,
                    target: "a:big".into(),
                    window: BudgetWindow::Monthly,
                    tokens: Some(100),
                    action: BudgetAction::Block,
                    ..Budget::default()
                },
                Budget {
                    id: "all".into(),
                    window: BudgetWindow::Daily,
                    tokens: Some(10),
                    action: BudgetAction::Warn,
                    ..Budget::default()
                },
            ]),
            Ledger::default(),
        )),
    };
    let today = date("2026-11-10");
    assert!(
        book.gate(today, origin(Some("e1"), Some("a:small")))
            .is_none()
    );
    book.record(today, &call(Some("e1"), "a:small", 150, None));
    // The global budget is used up too, but only warns.
    let stop = book
        .gate(today, origin(Some("e1"), Some("a:small")))
        .unwrap();
    assert_eq!(
        (stop.budget.id.as_str(), stop.budget.action),
        ("work", BudgetAction::Ask)
    );
    assert!(
        book.gate(today, origin(Some("e2"), Some("a:small")))
            .is_none()
    );
    book.record(today, &call(Some("e2"), "a:big", 150, None));
    // Block wins over ask.
    let stop = book.gate(today, origin(Some("e1"), Some("a:big"))).unwrap();
    assert_eq!(stop.budget.action, BudgetAction::Block);
    assert!(
        book.gate(today, origin(Some("e2"), Some("a:small")))
            .is_none()
    );
    // After the week the environment budget lets turns start again.
    assert!(
        book.gate(date("2026-11-16"), origin(Some("e1"), Some("a:small")))
            .is_none()
    );
}

#[test]
fn the_room_left_is_the_smallest_cost_limit_that_blocks() {
    let cost_budget = |id: &str, usd: f64, action: BudgetAction| Budget {
        id: id.into(),
        window: BudgetWindow::Daily,
        cost_usd: Some(usd),
        action,
        ..Budget::default()
    };
    let book = BudgetBook {
        path: None,
        reserved: Mutex::new(Vec::new()),
        environment_limits: Mutex::default(),
        next_reservation: std::sync::atomic::AtomicU64::new(1),
        sources: Mutex::default(),
        inner: Mutex::new((
            settings(vec![
                cost_budget("wide", 10.0, BudgetAction::Ask),
                cost_budget("tight", 2.0, BudgetAction::Block),
                // Only warns, or asks (which the person may have approved): no ceiling.
                cost_budget("warns", 0.5, BudgetAction::Warn),
                // A token limit has no dollar room.
                Budget {
                    id: "tokens".into(),
                    window: BudgetWindow::Daily,
                    tokens: Some(100),
                    action: BudgetAction::Block,
                    ..Budget::default()
                },
            ]),
            Ledger::default(),
        )),
    };
    let today = date("2026-11-10");
    let here = origin(None, Some("a:small"));
    assert_eq!(book.remaining_cost_usd(today, here), Some(2.0));
    book.record(today, &call(None, "a:small", 10, Some(1.5)));
    assert_eq!(book.remaining_cost_usd(today, here), Some(0.5));
    // Spent past the limit: no room, never negative.
    book.record(today, &call(None, "a:small", 10, Some(9.0)));
    assert_eq!(book.remaining_cost_usd(today, here), Some(0.0));
    // The next day the limits are whole again.
    assert_eq!(book.remaining_cost_usd(date("2026-11-11"), here), Some(2.0));
    // An ask budget that is used up (and approved) is no ceiling for sampling; only a
    // blocking one is.
    let asks = BudgetBook {
        path: None,
        reserved: Mutex::new(Vec::new()),
        environment_limits: Mutex::default(),
        next_reservation: std::sync::atomic::AtomicU64::new(1),
        sources: Mutex::default(),
        inner: Mutex::new((
            settings(vec![cost_budget("asks", 1.0, BudgetAction::Ask)]),
            Ledger::default(),
        )),
    };
    asks.record(today, &call(None, "a:small", 10, Some(5.0)));
    assert_eq!(asks.remaining_cost_usd(today, here), None);
    // With no blocking cost limit there is nothing to compare against.
    let none = BudgetBook {
        path: None,
        reserved: Mutex::new(Vec::new()),
        environment_limits: Mutex::default(),
        next_reservation: std::sync::atomic::AtomicU64::new(1),
        sources: Mutex::default(),
        inner: Mutex::new((
            settings(vec![cost_budget("warns", 1.0, BudgetAction::Warn)]),
            Ledger::default(),
        )),
    };
    assert_eq!(none.remaining_cost_usd(today, here), None);
}

#[test]
fn usage_and_alerts_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage.json");
    let budgets = settings(vec![weekly_env(1000, BudgetAction::Block)]);
    let today = date("2026-11-10");
    {
        let book = BudgetBook::load(path.clone(), budgets.clone());
        assert_eq!(
            thresholds_of(&book.record(today, &call(Some("e1"), "a:m", 600, Some(0.25)))),
            [50]
        );
    }
    let book = BudgetBook::load(path, budgets);
    let standing = &book.standings(today)[0];
    assert_eq!((standing.tokens, standing.alerted.clone()), (600, vec![50]));
    // 50 does not alert again after the restart.
    assert!(
        book.record(today, &call(Some("e1"), "a:m", 10, None))
            .is_empty()
    );
    let (days, environments, endpoints, models) = book.usage(today, 7, None);
    assert_eq!(days.len(), 7);
    assert_eq!(days[6].tokens, 610);
    assert_eq!(days[0].tokens, 0);
    assert_eq!(environments[0].key, "e1");
    assert_eq!(endpoints[0].key, "a");
    assert_eq!((models[0].key.as_str(), models[0].calls), ("a:m", 2));
    assert!((models[0].cost_usd - 0.25).abs() < 1e-9);
}

#[test]
fn scopes_match_environments_endpoints_and_models() {
    let budget = |scope, target: &str| Budget {
        id: "b".into(),
        scope,
        target: target.into(),
        tokens: Some(1),
        ..Budget::default()
    };
    assert!(applies(
        &budget(BudgetScope::Global, ""),
        origin(None, None)
    ));
    let env = budget(BudgetScope::Environment, "e1");
    assert!(applies(&env, origin(Some("e1"), Some("x:y"))));
    assert!(!applies(&env, origin(Some("e2"), Some("x:y"))));
    assert!(!applies(&env, origin(None, Some("x:y"))));
    let endpoint = budget(BudgetScope::Endpoint, "openrouter");
    assert!(applies(
        &endpoint,
        origin(None, Some("openrouter:qwen/qwen3"))
    ));
    assert!(!applies(&endpoint, origin(None, Some("llamacpp:qwen"))));
    assert!(!applies(&endpoint, origin(None, None)));
    let model = budget(BudgetScope::Model, "openrouter:qwen/qwen3");
    assert!(applies(&model, origin(None, Some("openrouter:qwen/qwen3"))));
    assert!(!applies(&model, origin(None, Some("openrouter:other"))));
    let api = budget(BudgetScope::Source, "api");
    let from_api = Origin {
        source: Some("api"),
        ..origin(None, Some("llamacpp:qwen"))
    };
    assert!(applies(&api, from_api));
    assert!(!applies(&api, origin(None, Some("llamacpp:qwen"))));
    // A global budget counts API calls too.
    assert!(applies(&budget(BudgetScope::Global, ""), from_api));
}

#[test]
fn a_source_budget_counts_only_calls_from_that_source() {
    let today = date("2026-11-11");
    let book = BudgetBook {
        path: None,
        reserved: Mutex::new(Vec::new()),
        environment_limits: Mutex::default(),
        next_reservation: std::sync::atomic::AtomicU64::new(1),
        sources: Mutex::default(),
        inner: Mutex::new((
            settings(vec![Budget {
                id: "api-cap".into(),
                scope: BudgetScope::Source,
                target: "api".into(),
                window: BudgetWindow::Daily,
                tokens: Some(1000),
                action: BudgetAction::Block,
                ..Budget::default()
            }]),
            Ledger::default(),
        )),
    };
    let from_api = |tokens| CallUsage {
        source: Some("api".into()),
        ..call(None, "llamacpp:m", tokens, None)
    };
    book.record(today, &call(None, "llamacpp:m", 5000, None));
    let api = Origin {
        source: Some("api"),
        ..origin(None, Some("llamacpp:m"))
    };
    assert!(book.gate(today, api).is_none(), "sessions do not count");
    book.record(today, &from_api(1200));
    let stop = book.gate(today, api).expect("the API budget is used up");
    assert_eq!(stop.budget.id, "api-cap");
    assert!(book.gate(today, origin(None, Some("llamacpp:m"))).is_none());
}

#[test]
fn a_tagged_sessions_calls_count_toward_its_source_today() {
    let dir = tempfile::tempdir().unwrap();
    let book = BudgetBook::load(dir.path().join("usage.json"), settings(Vec::new()));
    let today = date("2026-11-11");
    book.record(today, &call(None, "openrouter:m", 10, Some(0.25)));
    book.tag_session("s1", SOURCE_AUTOFIX);
    book.tag_session("s1", SOURCE_AUTOFIX);
    assert_eq!(book.source_of("s1").as_deref(), Some(SOURCE_AUTOFIX));
    book.record(
        today,
        &CallUsage {
            source: book.source_of("s1"),
            ..call(None, "openrouter:m", 10, Some(0.5))
        },
    );
    assert!((book.spent_today(today, SOURCE_AUTOFIX) - 0.5).abs() < 1e-9);
    assert_eq!(book.spent_today(date("2026-11-12"), SOURCE_AUTOFIX), 0.0);
    // Two holders tagged it: it counts under the source until both let go.
    book.untag_session("s1");
    assert!(book.source_of("s1").is_some());
    book.untag_session("s1");
    assert_eq!(book.source_of("s1"), None);
}
