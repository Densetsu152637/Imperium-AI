use super::*;

#[test]
fn escalation_accepts_a_real_row_that_is_also_the_session_model_but_not_the_fallback() {
    let routing = RoutingSettings::default();
    let request = TaskRequest {
        tier: Tier::Basic,
        ..TaskRequest::default()
    };
    // The table's strong row is the session's own model: a real row, so a fine target.
    let mut rows = catalog();
    let strong = rows.iter_mut().find(|c| c.id == "big").unwrap();
    strong.model.spec = fallback().spec;
    let routed = escalate(
        &rows,
        &routing,
        &fallback(),
        request,
        "endpoint:mid",
        1,
        None,
    )
    .unwrap();
    assert!(!routed.fell_back);
    assert_eq!(routed.model.model, "big");
    // With no row above the failed one, routing falls back to the session model: not a target.
    let mut rest = catalog();
    rest.retain(|c| c.id == "mid");
    let fell = route_noted(
        &rest,
        &routing,
        &fallback(),
        TaskRequest {
            tier: Tier::Strong,
            ..request
        },
        None,
    );
    assert!(fell.fell_back);
    assert!(
        escalate(
            &rest,
            &routing,
            &fallback(),
            request,
            "endpoint:mid",
            1,
            None
        )
        .is_none()
    );
}

#[test]
fn escalation_stays_in_the_tasks_location_and_never_falls_back_to_the_session_model() {
    let routing = RoutingSettings::default();
    let request = TaskRequest {
        tier: Tier::Basic,
        location: Some(Location::Local),
        ..TaskRequest::default()
    };
    // Nothing local above the failed model: no retry, though cloud rows exist.
    let mut rows = catalog();
    rows.retain(|c| c.location == Location::Cloud);
    assert!(
        escalate(
            &rows,
            &routing,
            &fallback(),
            request,
            "endpoint:cheap",
            1,
            None
        )
        .is_none()
    );
    // A rule's escalate list naming a cloud row does not move a local task off the machine.
    let listed = RoutingSettings {
        rules: vec![RoutingRule {
            when_tag: Some("code".into()),
            escalate: vec!["big".into()],
            ..RoutingRule::default()
        }],
        ..RoutingSettings::default()
    };
    let tags = ["code".to_string()];
    let coding = TaskRequest {
        tags: &tags,
        ..request
    };
    assert!(
        escalate(
            &rows,
            &listed,
            &fallback(),
            coding,
            "endpoint:cheap",
            1,
            None
        )
        .is_none()
    );
    // The same holds when the location comes from the user's rule, not from the call.
    let by_rule = RoutingSettings {
        rules: vec![RoutingRule {
            when_tag: Some("code".into()),
            location: Some(Location::Local),
            escalate: vec!["big".into()],
            ..RoutingRule::default()
        }],
        ..RoutingSettings::default()
    };
    let unconfined = TaskRequest {
        tier: Tier::Basic,
        tags: &tags,
        ..TaskRequest::default()
    };
    assert!(
        escalate(
            &rows,
            &by_rule,
            &fallback(),
            unconfined,
            "endpoint:cheap",
            1,
            None
        )
        .is_none()
    );
    // A row that happens to be the session's own model is still a real row, so a stronger
    // route (only the result routing falls back to is refused).
    let mut same = catalog();
    same.retain(|c| c.id == "cheap" || c.id == "mid");
    same.iter_mut().find(|c| c.id == "mid").unwrap().model.spec = fallback().spec;
    let anywhere = TaskRequest {
        tier: Tier::Basic,
        ..TaskRequest::default()
    };
    let same_row = escalate(
        &same,
        &routing,
        &fallback(),
        anywhere,
        "endpoint:cheap",
        1,
        None,
    )
    .unwrap();
    assert_eq!(same_row.model.model, "mid");
    assert!(!same_row.fell_back);
    // The retry is at least the tier above the failed model's.
    let low = TaskRequest {
        tier: Tier::Strong,
        ..TaskRequest::default()
    };
    let mut weak = catalog();
    weak.retain(|c| c.id != "big");
    assert!(escalate(&weak, &routing, &fallback(), low, "endpoint:mid", 1, None).is_none());
}

#[test]
fn escalation_honours_the_deadline() {
    let mut rows = local_catalog();
    for (id, tier) in [("small", Tier::Basic), ("large", Tier::Strong)] {
        let row = rows.iter_mut().find(|c| c.id == id).unwrap();
        row.model.spec = format!("local:{id}");
        row.tier = tier;
    }
    let local = ScoredLocal(vec![
        ("small", Availability::Loaded, 0, 0, None),
        ("large", Availability::Loaded, 0, 0, Some(10.0)),
    ]);
    let go = |deadline_s| {
        escalate(
            &rows,
            &RoutingSettings::default(),
            &fallback(),
            TaskRequest {
                tier: Tier::Basic,
                deadline_s,
                ..TaskRequest::default()
            },
            "local:small",
            1,
            Some(&local),
        )
        .unwrap()
    };
    // The free local row one tier up is the stronger route, unless it cannot make the
    // deadline (2000 tokens at 10 a second), when the hosted row is.
    assert_eq!(go(None).model.model, "large");
    assert_eq!(go(Some(30)).model.model, "mid");
}

#[test]
fn escalation_retries_on_a_stronger_route_and_never_on_the_failed_model() {
    let routing = RoutingSettings::default();
    let rows = catalog();
    let request = TaskRequest {
        tier: Tier::Basic,
        ..TaskRequest::default()
    };
    // From the basic row, the cheapest model of the tier above.
    let up = escalate(
        &rows,
        &routing,
        &fallback(),
        request,
        "endpoint:cheap",
        1,
        None,
    )
    .unwrap();
    assert_eq!(up.model.model, "local");
    // From the strong row, the frontier tier has nothing in the table, so no retry.
    let strong = TaskRequest {
        tier: Tier::Strong,
        ..TaskRequest::default()
    };
    assert!(
        escalate(
            &rows,
            &routing,
            &fallback(),
            strong,
            "endpoint:big",
            1,
            None
        )
        .is_none()
    );
    // A rule lists the models to try, one per attempt, then the tier above takes over.
    let listed = RoutingSettings {
        rules: vec![RoutingRule {
            when_tag: Some("code".into()),
            escalate: vec!["big".into()],
            ..RoutingRule::default()
        }],
        ..RoutingSettings::default()
    };
    let tags = ["code".to_string()];
    let coding = TaskRequest {
        tags: &tags,
        ..request
    };
    let first = escalate(
        &rows,
        &listed,
        &fallback(),
        coding,
        "endpoint:cheap",
        1,
        None,
    )
    .unwrap();
    assert_eq!(first.model.model, "big");
    let second = escalate(
        &rows,
        &listed,
        &fallback(),
        coding,
        "endpoint:cheap",
        2,
        None,
    )
    .unwrap();
    assert_eq!(second.model.model, "local");
    // The session's own model is not a stronger route.
    let mut only = catalog();
    only.retain(|c| c.id == "cheap");
    assert!(
        escalate(
            &only,
            &routing,
            &fallback(),
            request,
            "endpoint:cheap",
            1,
            None
        )
        .is_none()
    );
}
