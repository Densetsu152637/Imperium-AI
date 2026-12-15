use super::*;

#[test]
fn routing_ranks_by_preference_then_price() {
    let cheapest = RoutingSettings::default();
    let basic = TaskRequest {
        tier: Tier::Basic,
        ..TaskRequest::default()
    };
    assert_eq!(pick(&cheapest, basic), "local");
    let strong = TaskRequest {
        tier: Tier::Strong,
        ..TaskRequest::default()
    };
    assert_eq!(pick(&cheapest, strong), "big");

    let cloud_first = RoutingSettings {
        prefer: Preference::Cloud,
        ..RoutingSettings::default()
    };
    assert_eq!(pick(&cloud_first, basic), "cheap");

    let cloud_only = TaskRequest {
        location: Some(Location::Cloud),
        ..basic
    };
    assert_eq!(pick(&cheapest, cloud_only), "cheap");
    let local_strong = TaskRequest {
        location: Some(Location::Local),
        ..strong
    };
    assert_eq!(pick(&cheapest, local_strong), "session");
}

#[test]
fn named_models_and_rules_take_precedence() {
    let routing = RoutingSettings {
        prefer: Preference::Cheapest,
        rules: vec![
            RoutingRule {
                when_tag: Some("code".into()),
                location: Some(Location::Cloud),
                use_models: vec!["local".into(), "mid".into()],
                ..RoutingRule::default()
            },
            RoutingRule {
                when_tier: Some(Tier::Frontier),
                use_models: vec!["big".into()],
                ..RoutingRule::default()
            },
        ],
        ..RoutingSettings::default()
    };
    let code = ["code".to_string()];
    let coding = TaskRequest {
        tier: Tier::Basic,
        tags: &code,
        ..TaskRequest::default()
    };
    // "local" is listed first but the rule restricts to cloud, so "mid" is used.
    assert_eq!(pick(&routing, coding), "mid");
    // An explicit use list is honoured even above the models' tier.
    let frontier = TaskRequest {
        tier: Tier::Frontier,
        ..TaskRequest::default()
    };
    assert_eq!(pick(&routing, frontier), "big");
    let named = TaskRequest {
        named: Some("cheap"),
        ..coding
    };
    assert_eq!(pick(&routing, named), "cheap");
    let by_spec = TaskRequest {
        named: Some("endpoint:local"),
        ..coding
    };
    assert_eq!(pick(&routing, by_spec), "local");
}

#[test]
fn task_classes_route_by_default_and_user_rules_override() {
    let routing = RoutingSettings::default();
    // Menial work goes to the local row even though a hosted one is as cheap or cheaper.
    assert_eq!(class_pick(&routing, &["tests".into()]), "local");
    // Hard work goes to a cloud frontier row, whatever tier the agent asked for.
    assert_eq!(class_pick(&routing, &["math".into()]), "frontier");
    // Untagged tasks are unaffected.
    assert_eq!(class_pick(&routing, &[]), "local");

    // A user rule that matches wins over the built-in one.
    let overridden = RoutingSettings {
        rules: vec![RoutingRule {
            when_tag: Some("tests".into()),
            use_models: vec!["mid".into()],
            ..RoutingRule::default()
        }],
        ..RoutingSettings::default()
    };
    assert_eq!(class_pick(&overridden, &["tests".into()]), "mid");
    assert_eq!(class_pick(&overridden, &["math".into()]), "frontier");

    // The built-ins can be switched off.
    let off = RoutingSettings {
        builtin_rules: false,
        ..RoutingSettings::default()
    };
    assert_eq!(class_pick(&off, &["math".into()]), "local");
}

#[test]
fn a_task_class_floor_is_a_preference_and_menial_work_keeps_its_tier() {
    let routing = RoutingSettings::default();
    // No frontier row: a math task takes the best row at its own tier, not the session model.
    let tags = ["math".to_string()];
    let request = TaskRequest {
        tags: &tags,
        ..TaskRequest::default()
    };
    assert_eq!(
        route(&catalog(), &routing, &fallback(), request, None).model,
        "local"
    );
    let strong = TaskRequest {
        tier: Tier::Strong,
        ..request
    };
    assert_eq!(
        route(&catalog(), &routing, &fallback(), strong, None).model,
        "big"
    );
    // Menial work does not raise the tier, so a basic local row qualifies.
    let mut rows = catalog();
    rows.retain(|c| c.id == "cheap" || c.id == "mid");
    let mut basic_local = rows[0].clone();
    basic_local.id = "tiny".into();
    basic_local.model.model = "tiny".into();
    basic_local.location = Location::Local;
    rows.push(basic_local);
    let tests = ["tests".to_string()];
    let basic = TaskRequest {
        tier: Tier::Basic,
        tags: &tests,
        ..TaskRequest::default()
    };
    assert_eq!(
        route(&rows, &routing, &fallback(), basic, None).model,
        "tiny"
    );
    // A hard class beats a menial one on the same task.
    let both = ["ui".to_string(), "design".to_string()];
    let mixed = TaskRequest {
        tags: &both,
        ..TaskRequest::default()
    };
    assert_eq!(
        route(&class_catalog(), &routing, &fallback(), mixed, None).model,
        "frontier"
    );
}

#[test]
fn a_task_class_location_is_a_preference() {
    let routing = RoutingSettings::default();
    let mut hosted_only = class_catalog();
    hosted_only.retain(|c| c.location == Location::Cloud);
    let request = |tags: &'static [String]| TaskRequest {
        tags,
        ..TaskRequest::default()
    };
    let tests: &'static [String] = Box::leak(vec!["tests".to_string()].into());
    // No local row: the normal router picks the cheapest hosted standard-or-better model.
    let chosen = route(&hosted_only, &routing, &fallback(), request(tests), None).model;
    assert_eq!(chosen, "mid");
}

#[test]
fn a_hard_class_without_a_cloud_frontier_row_tries_frontier_elsewhere() {
    let routing = RoutingSettings::default();
    let mut rows = catalog();
    let mut local_frontier = rows[2].clone();
    local_frontier.id = "local-frontier".into();
    local_frontier.model.model = "local-frontier".into();
    local_frontier.tier = Tier::Frontier;
    rows.push(local_frontier);
    let tags = ["proof".to_string()];
    let request = TaskRequest {
        tags: &tags,
        ..TaskRequest::default()
    };
    // The frontier floor holds in another location before the task's own tier is used.
    assert_eq!(
        route(&rows, &routing, &fallback(), request, None).model,
        "local-frontier"
    );
    // An explicit location still binds: in the cloud there is no frontier row.
    let cloud = TaskRequest {
        location: Some(Location::Cloud),
        ..request
    };
    assert_eq!(
        route(&rows, &routing, &fallback(), cloud, None).model,
        "mid"
    );
}

#[test]
fn a_user_rule_tier_is_a_floor() {
    let routing = RoutingSettings {
        rules: vec![RoutingRule {
            when_tag: Some("code".into()),
            tier: Some(Tier::Strong),
            ..RoutingRule::default()
        }],
        ..RoutingSettings::default()
    };
    let code = ["code".to_string()];
    let coding = TaskRequest {
        tier: Tier::Basic,
        tags: &code,
        ..TaskRequest::default()
    };
    assert_eq!(pick(&routing, coding), "big");
    // Unlike a built-in floor, it is a requirement: with nothing at or above it in the
    // allowed location, the session model is used.
    let local = TaskRequest {
        location: Some(Location::Local),
        ..coding
    };
    assert_eq!(pick(&routing, local), "session");
}

#[test]
fn local_placement_reuses_loaded_models_and_falls_back_to_hosted() {
    let routing = RoutingSettings {
        prefer: Preference::Local,
        ..RoutingSettings::default()
    };
    let request = TaskRequest::default();
    let pick = |local: &FakeLocal| {
        route(
            &local_catalog(),
            &routing,
            &fallback(),
            request,
            Some(local),
        )
        .model
    };
    // Both fit: the loaded one is reused rather than loading the other.
    let one_loaded = FakeLocal(vec![
        ("small", Availability::Fits),
        ("large", Availability::Loaded),
    ]);
    assert_eq!(pick(&one_loaded), "large");
    let none_loaded = FakeLocal(vec![
        ("small", Availability::Fits),
        ("large", Availability::Fits),
    ]);
    assert_eq!(pick(&none_loaded), "small");
    // Memory is short and nothing is loaded: the hosted model is used.
    let short = FakeLocal(vec![
        ("small", Availability::Unavailable),
        ("large", Availability::Unavailable),
    ]);
    assert_eq!(pick(&short), "mid");
    // Without a local runtime, local rows are never chosen, even by name.
    let named = TaskRequest {
        named: Some("small"),
        ..request
    };
    assert_eq!(
        route(&local_catalog(), &routing, &fallback(), named, None).model,
        "mid"
    );
}

#[test]
fn cpu_lane_rows_are_chosen_by_rule_or_name_not_by_ranking() {
    let mut rows = local_catalog();
    let lane = rows.iter_mut().find(|c| c.id == "large").unwrap();
    lane.named_only = true;
    lane.tier = Tier::Strong;
    lane.tags = vec!["critique".into()];
    let local = FakeLocal(vec![
        ("small", Availability::Fits),
        ("large", Availability::Fits),
    ]);
    let routing = RoutingSettings {
        prefer: Preference::Local,
        rules: vec![RoutingRule {
            when_tag: Some("critique".into()),
            use_models: vec!["large".into()],
            ..RoutingRule::default()
        }],
        ..RoutingSettings::default()
    };
    let pick = |routing: &RoutingSettings, request: TaskRequest<'_>| {
        route(&rows, routing, &fallback(), request, Some(&local)).model
    };
    // A strong task with no rule: the slow lane is not in the ranking, so it falls back to
    // the session's model (nothing else is strong).
    let strong = TaskRequest {
        tier: Tier::Strong,
        ..TaskRequest::default()
    };
    assert_eq!(pick(&routing, strong), "session");
    // A rule names it, or the agent does.
    let tags = ["critique".to_string()];
    let critique = TaskRequest {
        tags: &tags,
        ..TaskRequest::default()
    };
    assert_eq!(pick(&routing, critique), "large");
    let named = TaskRequest {
        named: Some("large"),
        ..TaskRequest::default()
    };
    assert_eq!(pick(&RoutingSettings::default(), named), "large");
    // When the lane cannot take the work (RAM short), the rule falls through to the ranking.
    let short = FakeLocal(vec![
        ("small", Availability::Fits),
        ("large", Availability::Unavailable),
    ]);
    assert_eq!(
        route(&rows, &routing, &fallback(), critique, Some(&short)).model,
        "small"
    );
}

#[test]
fn capability_filters_skip_models_with_a_reason() {
    let routing = RoutingSettings::default();
    let mut rows = catalog();
    tagged(&mut rows, "big", &["vision"]);
    tagged(&mut rows, "cheap", &["no-tools"]);
    rows.iter_mut()
        .find(|c| c.id == "mid")
        .unwrap()
        .model
        .context_window = Some(200_000);
    rows.iter_mut()
        .find(|c| c.id == "cheap")
        .unwrap()
        .model
        .context_window = Some(8_000);
    let run = |request: TaskRequest<'_>, rows: &[CatalogModel]| {
        route_noted(rows, &routing, &fallback(), request, None)
    };
    let basic = TaskRequest {
        tier: Tier::Basic,
        ..TaskRequest::default()
    };
    // Without a need, the cheapest model (the unpriced one) is chosen and nothing is said.
    let plain = run(basic, &rows);
    assert_eq!(plain.model.model, "local");
    assert!(plain.notes.is_empty());
    // A task tagged `vision` goes to the row that declares it.
    let tags = ["vision".to_string()];
    let seeing = run(
        TaskRequest {
            tags: &tags,
            ..basic
        },
        &rows,
    );
    assert_eq!(seeing.model.model, "big");
    assert!(seeing.notes[0].contains("cheap") && seeing.notes[0].contains("vision"));
    // A subagent that calls tools skips a row marked `no-tools`.
    let tools = run(
        TaskRequest {
            needs_tools: true,
            ..basic
        },
        &rows,
    );
    assert_eq!(tools.model.model, "local");
    assert!(tools.notes[0].contains("cheap") && tools.notes[0].contains("no-tools"));
    // Long context needs a known window of at least `long_context_tokens`.
    let tags = ["long-context".to_string()];
    let long = run(
        TaskRequest {
            tags: &tags,
            ..basic
        },
        &rows,
    );
    assert_eq!(long.model.model, "mid");
    assert!(long.notes[0].contains("8000") && long.notes[0].contains("unknown"));
    // A rule can require a capability for the tasks it matches, and a named model that
    // lacks it is passed over too.
    let rule_routing = RoutingSettings {
        rules: vec![RoutingRule {
            when_tag: Some("scan".into()),
            require: vec![Capability::Vision],
            ..RoutingRule::default()
        }],
        ..RoutingSettings::default()
    };
    let tags = ["scan".to_string()];
    let scan = TaskRequest {
        tags: &tags,
        named: Some("cheap"),
        ..basic
    };
    let routed = route_noted(&rows, &rule_routing, &fallback(), scan, None);
    assert_eq!(routed.model.model, "big");
    assert!(routed.notes[0].contains("cheap"));
    // No model qualifies: the session's model carries on.
    let mut blind = catalog();
    tagged(&mut blind, "big", &[]);
    let none = run(
        TaskRequest {
            tags: &["vision".to_string()],
            ..basic
        },
        &blind,
    );
    assert_eq!(none.model.model, "session");
}

#[test]
fn a_user_rule_confining_a_tag_to_local_wins_over_a_repo_rule_naming_an_unusable_local_row() {
    // The user's rule comes first: `private` work stays local. The repository's rule for the
    // same tag names a local row that cannot run; it never gets a say, and the task still
    // lands on a local row that can (not the hosted row the ranking would otherwise prefer).
    let routing = RoutingSettings {
        prefer: Preference::Cloud,
        rules: vec![
            RoutingRule {
                when_tag: Some("private".into()),
                location: Some(Location::Local),
                ..RoutingRule::default()
            },
            RoutingRule {
                when_tag: Some("private".into()),
                use_models: vec!["large".into()],
                ..RoutingRule::default()
            },
        ],
        ..RoutingSettings::default()
    };
    // `large` is not in the supervisor's list, so it cannot run; `small` is loaded.
    let local = BusyLocal(vec![("small", Availability::Loaded, 0)]);
    let tags = ["private".to_string()];
    let request = TaskRequest {
        tags: &tags,
        ..TaskRequest::default()
    };
    let routed = route_noted(
        &local_catalog(),
        &routing,
        &fallback(),
        request,
        Some(&local),
    );
    assert_eq!(routed.model.model, "small");
    assert!(routed.model.local);
}
