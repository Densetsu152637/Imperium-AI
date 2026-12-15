use super::*;

#[test]
fn the_cost_score_weighs_load_latency_against_price_and_is_off_by_default() {
    let rows = local_catalog();
    let pick = |routing: &RoutingSettings, local: &ScoredLocal| {
        route(
            &rows,
            routing,
            &fallback(),
            TaskRequest::default(),
            Some(local),
        )
        .model
    };
    let scored = RoutingSettings {
        cost_score: true,
        ..RoutingSettings::default()
    };
    let cold = ScoredLocal(vec![
        ("small", Availability::Fits, 90, 0, None),
        ("large", Availability::Unavailable, 0, 0, None),
    ]);
    // Off: the free local row wins on price however long it takes to load.
    assert_eq!(pick(&RoutingSettings::default(), &cold), "small");
    // On: 90 s of waiting costs more than the hosted row's price for the task.
    assert_eq!(pick(&scored, &cold), "mid");
    // Loaded, it costs nothing to wait for, so it wins again.
    let loaded = ScoredLocal(vec![
        ("small", Availability::Loaded, 90, 0, None),
        ("large", Availability::Unavailable, 0, 0, None),
    ]);
    assert_eq!(pick(&scored, &loaded), "small");
    // A queue counts like a load.
    let queued = ScoredLocal(vec![
        ("small", Availability::Loaded, 0, 90, None),
        ("large", Availability::Unavailable, 0, 0, None),
    ]);
    assert_eq!(pick(&scored, &queued), "mid");
    // Within a cent is a tie, and a tie goes to the local row even though the hosted row
    // scores a little lower (0.004 against 0.005).
    let tie = RoutingSettings {
        cost_score: true,
        score_mtok: 0.002,
        ..RoutingSettings::default()
    };
    let slight = ScoredLocal(vec![
        ("small", Availability::Fits, 6, 0, None),
        ("large", Availability::Unavailable, 0, 0, None),
    ]);
    assert_eq!(pick(&tie, &slight), "small");
}

#[test]
fn a_deadline_skips_a_local_row_too_slow_to_meet_it() {
    let rows = lane_catalog();
    let routing = RoutingSettings {
        max_queue_wait_s: 0,
        ..RoutingSettings::default()
    };
    let tags = ["critique".to_string()];
    let critique = TaskRequest {
        tags: &tags,
        ..TaskRequest::default()
    };
    // The lane has a 300 s queue and runs at 10 tokens a second: 2000 tokens take 200 s.
    let lane = ScoredLocal(vec![
        ("small", Availability::Fits, 0, 0, None),
        ("large", Availability::Loaded, 0, 300, Some(10.0)),
    ]);
    let run = |request: TaskRequest<'_>, local: &ScoredLocal| {
        route_noted(&rows, &routing, &fallback(), request, Some(local))
    };
    let open = run(critique, &lane);
    assert_eq!(open.model.model, "large");
    let hurried = run(
        TaskRequest {
            deadline_s: Some(60),
            ..critique
        },
        &lane,
    );
    assert_eq!(hurried.model.model, "small");
    let note = hurried.notes.join(" | ");
    assert!(
        note.contains("large")
            && note.contains("300 s")
            && note.contains("200 s")
            && note.contains("60 s deadline"),
        "{note}"
    );
    // A deadline the lane makes is no obstacle.
    let patient = run(
        TaskRequest {
            deadline_s: Some(600),
            ..critique
        },
        &lane,
    );
    assert_eq!(patient.model.model, "large");
    // A model named in the call is never skipped for it.
    let named = run(
        TaskRequest {
            named: Some("large"),
            deadline_s: Some(60),
            ..TaskRequest::default()
        },
        &lane,
    );
    assert_eq!(named.model.model, "large");
    // A row with no throughput measurement is not skipped.
    let unmeasured = ScoredLocal(vec![
        ("small", Availability::Fits, 0, 0, None),
        ("large", Availability::Loaded, 0, 300, None),
    ]);
    let blind = run(
        TaskRequest {
            deadline_s: Some(60),
            ..critique
        },
        &unmeasured,
    );
    assert_eq!(blind.model.model, "large");
    // The load counts too: a row that needs a 50 s swap, then runs at 1000 tokens a second.
    let swapping = ScoredLocal(vec![
        (
            "small",
            Availability::Swap { seconds: 50 },
            0,
            0,
            Some(1000.0),
        ),
        ("large", Availability::Unavailable, 0, 0, None),
    ]);
    let ordinary = TaskRequest {
        deadline_s: Some(40),
        ..TaskRequest::default()
    };
    assert_eq!(run(ordinary, &swapping).model.model, "mid");
    let loose = TaskRequest {
        deadline_s: Some(60),
        ..TaskRequest::default()
    };
    assert_eq!(run(loose, &swapping).model.model, "small");
}

#[test]
fn a_task_confined_to_a_location_drops_a_deadline_nothing_there_can_meet() {
    let rows = local_catalog();
    let slow = ScoredLocal(vec![
        ("small", Availability::Loaded, 0, 0, Some(10.0)),
        ("large", Availability::Loaded, 0, 0, Some(10.0)),
    ]);
    let confined = TaskRequest {
        location: Some(Location::Local),
        deadline_s: Some(30),
        ..TaskRequest::default()
    };
    let routed = route_noted(
        &rows,
        &RoutingSettings::default(),
        &fallback(),
        confined,
        Some(&slow),
    );
    assert!(
        routed.model.local && !routed.fell_back,
        "{:?}",
        routed.model
    );
    assert!(
        routed.notes[0].contains("30 s deadline"),
        "{:?}",
        routed.notes
    );
}

#[test]
fn a_cost_score_tie_ends_a_cent_apart() {
    let rows = local_catalog();
    // The local row waits 60 s: 0.05 dollars. The hosted row costs 2.0 x score_mtok.
    let local = ScoredLocal(vec![
        ("small", Availability::Fits, 60, 0, None),
        ("large", Availability::Unavailable, 0, 0, None),
    ]);
    let pick = |score_mtok: f64| {
        route(
            &rows,
            &RoutingSettings {
                cost_score: true,
                score_mtok,
                ..RoutingSettings::default()
            },
            &fallback(),
            TaskRequest::default(),
            Some(&local),
        )
        .model
    };
    // 0.045 against 0.05: within a cent, so local wins although hosted scores lower.
    assert_eq!(pick(0.0225), "small");
    // 0.039 against 0.05: 0.011 apart, so the lower score wins.
    assert_eq!(pick(0.0195), "mid");
}

#[test]
fn two_hosted_rows_within_a_cent_are_ranked_by_score_not_catalog_order() {
    let routing = RoutingSettings {
        cost_score: true,
        score_mtok: 0.002,
        ..RoutingSettings::default()
    };
    // Scores 0.004 (mid) and 0.0004 (cheap): both under a cent apart, and both hosted.
    let mut rows = catalog();
    rows.retain(|c| c.id == "cheap" || c.id == "mid");
    for order in [false, true] {
        if order {
            rows.reverse();
        }
        let request = TaskRequest {
            tier: Tier::Basic,
            ..TaskRequest::default()
        };
        let picked = route(&rows, &routing, &fallback(), request, None);
        assert_eq!(picked.model, "cheap", "reversed: {order}");
    }
}

#[test]
fn a_deadline_that_moves_a_task_to_a_hosted_model_says_so() {
    let rows = local_catalog();
    let swapping = ScoredLocal(vec![
        (
            "small",
            Availability::Swap { seconds: 50 },
            0,
            0,
            Some(1000.0),
        ),
        ("large", Availability::Unavailable, 0, 0, None),
    ]);
    let go = |deadline_s| {
        route_noted(
            &rows,
            &RoutingSettings::default(),
            &fallback(),
            TaskRequest {
                deadline_s,
                ..TaskRequest::default()
            },
            Some(&swapping),
        )
    };
    let hurried = go(Some(40));
    assert_eq!(hurried.model.model, "mid");
    let notes = hurried.notes.join(" | ");
    assert!(
        notes.contains("the deadline moved this task to a paid hosted model: mid"),
        "{notes}"
    );
    // Made in time, or no deadline: the task stays local and nothing is said.
    for relaxed in [go(Some(60)), go(None)] {
        assert_eq!(relaxed.model.model, "small");
        assert!(
            !relaxed.notes.join(" | ").contains("paid hosted"),
            "{:?}",
            relaxed.notes
        );
    }
    // A free hosted row is not called paid.
    let mut free_rows = rows.clone();
    free_rows
        .iter_mut()
        .find(|c| c.id == "mid")
        .unwrap()
        .model
        .pricing = None;
    let free = route_noted(
        &free_rows,
        &RoutingSettings::default(),
        &fallback(),
        TaskRequest {
            deadline_s: Some(40),
            ..TaskRequest::default()
        },
        Some(&swapping),
    );
    let notes = free.notes.join(" | ");
    assert!(
        notes.contains("the deadline passed over local models; this task runs on hosted model mid")
            && !notes.contains("paid hosted"),
        "{notes}"
    );
    // Hosted for another reason (no local row loaded or fitting): no deadline notice.
    let none = ScoredLocal(vec![
        ("small", Availability::Unavailable, 0, 0, Some(1.0)),
        ("large", Availability::Unavailable, 0, 0, None),
    ]);
    let routed = route_noted(
        &rows,
        &RoutingSettings::default(),
        &fallback(),
        TaskRequest {
            deadline_s: Some(40),
            ..TaskRequest::default()
        },
        Some(&none),
    );
    assert_eq!(routed.model.model, "mid");
    assert!(!routed.notes.join(" | ").contains("paid hosted"));
}

#[test]
fn an_agent_files_model_is_checked_against_the_deadline_by_name() {
    let mut rows = local_catalog();
    for id in ["small", "large"] {
        rows.iter_mut().find(|c| c.id == id).unwrap().model.spec = format!("local:{id}");
    }
    let local = ScoredLocal(vec![
        ("small", Availability::Loaded, 0, 0, Some(10.0)),
        ("large", Availability::Loaded, 0, 0, None),
    ]);
    let routing = RoutingSettings::default();
    let check = |spec: &str, limit| deadline_miss(&rows, &routing, spec, limit, None, Some(&local));
    // 2000 tokens at 10 a second is 200 s.
    let why = check("local:small", 30).expect("it would miss 30 s");
    assert!(
        why.contains("30 s deadline") && why.contains("200 s"),
        "{why}"
    );
    assert_eq!(check("local:small", 300), None);
    // No measurement, a hosted row and an unknown spec are never judged.
    assert_eq!(check("local:large", 30), None);
    assert_eq!(check("endpoint:mid", 30), None);
    assert_eq!(check("local:nope", 30), None);
}

#[test]
fn critique_review_and_verify_prefer_the_cpu_lane_when_it_can_take_them() {
    let rows = lane_catalog();
    let routing = RoutingSettings::default();
    let idle = BusyLocal(vec![
        ("small", Availability::Fits, 0),
        ("large", Availability::Fits, 0),
    ]);
    for tag in ["critique", "review", "verify", "proof-check"] {
        let tags = [tag.to_string()];
        let request = TaskRequest {
            tags: &tags,
            ..TaskRequest::default()
        };
        let routed = route_noted(&rows, &routing, &fallback(), request, Some(&idle));
        assert_eq!(routed.model.model, "large", "{tag}");
        assert!(routed.notes[0].contains("CPU lane"), "{tag}");
    }
    let tags = ["review".to_string()];
    let review = TaskRequest {
        tags: &tags,
        ..TaskRequest::default()
    };
    // An ordinary task never lands on the lane by ranking.
    let plain = route_noted(
        &rows,
        &routing,
        &fallback(),
        TaskRequest::default(),
        Some(&idle),
    );
    assert_ne!(plain.model.model, "large");
    // The lane cannot take the task (RAM short), or is backed up past the limit: the
    // ranking decides, and the notice says why the lane was not used.
    let short = BusyLocal(vec![
        ("small", Availability::Fits, 0),
        ("large", Availability::Unavailable, 0),
    ]);
    let busy = BusyLocal(vec![
        ("small", Availability::Fits, 0),
        ("large", Availability::Loaded, 500),
    ]);
    for local in [&short, &busy] {
        let routed = route_noted(&rows, &routing, &fallback(), review, Some(local));
        assert_eq!(routed.model.model, "small");
        assert!(routed.notes[0].contains("no CPU-lane row"));
    }
    // A task that asks for a tier above the lane's goes by tier.
    let frontier = TaskRequest {
        tier: Tier::Frontier,
        ..review
    };
    assert_ne!(
        route_noted(&rows, &routing, &fallback(), frontier, Some(&idle))
            .model
            .model,
        "large"
    );
    // A rule of the user's for the same tag replaces the built-in one, and the switches
    // turn it off.
    let own = RoutingSettings {
        rules: vec![RoutingRule {
            when_tag: Some("review".into()),
            location: Some(Location::Cloud),
            ..RoutingRule::default()
        }],
        ..RoutingSettings::default()
    };
    assert_eq!(
        route_noted(&rows, &own, &fallback(), review, Some(&idle))
            .model
            .model,
        "mid"
    );
    for off in [
        RoutingSettings {
            builtin_cpu_lane: false,
            ..RoutingSettings::default()
        },
        RoutingSettings {
            builtin_rules: false,
            ..RoutingSettings::default()
        },
    ] {
        let routed = route_noted(&rows, &off, &fallback(), review, Some(&idle));
        assert_ne!(routed.model.model, "large");
        assert!(routed.notes.is_empty());
    }
}
