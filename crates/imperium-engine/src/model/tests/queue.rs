use super::*;

#[test]
fn a_backed_up_local_model_falls_to_the_next_route_with_a_notice() {
    let routing = RoutingSettings {
        prefer: Preference::Local,
        ..RoutingSettings::default()
    };
    let request = TaskRequest::default();
    let run = |routing: &RoutingSettings, local: &BusyLocal, request: TaskRequest<'_>| {
        route_noted(&local_catalog(), routing, &fallback(), request, Some(local))
    };
    let loaded = |small: u32, large: u32| {
        BusyLocal(vec![
            ("small", Availability::Loaded, small),
            ("large", Availability::Loaded, large),
        ])
    };
    // Idle or within the limit: the first local row wins as before, with nothing said.
    let calm = run(&routing, &loaded(0, 0), request);
    assert_eq!(calm.model.model, "small");
    assert!(calm.notes.is_empty());
    assert_eq!(run(&routing, &loaded(120, 0), request).model.model, "small");
    // Past the limit: the next eligible local row, with the reason.
    let backed_up = run(&routing, &loaded(300, 10), request);
    assert_eq!(backed_up.model.model, "large");
    assert!(backed_up.notes[0].contains("small") && backed_up.notes[0].contains("300"));
    // Every local row backed up: the hosted model takes the task.
    assert_eq!(run(&routing, &loaded(300, 400), request).model.model, "mid");
    // The limit is configurable; zero turns the check off.
    let patient = RoutingSettings {
        max_queue_wait_s: 600,
        ..routing.clone()
    };
    assert_eq!(
        run(&patient, &loaded(300, 10), request).model.model,
        "small"
    );
    let off = RoutingSettings {
        max_queue_wait_s: 0,
        ..routing.clone()
    };
    assert_eq!(run(&off, &loaded(9999, 9999), request).model.model, "small");
    // A named local model that is backed up is passed over like the ranking's choice.
    let named = TaskRequest {
        named: Some("small"),
        ..request
    };
    assert_eq!(run(&routing, &loaded(300, 10), named).model.model, "large");
}

#[test]
fn a_task_confined_to_a_location_stays_there_when_every_row_is_backed_up() {
    let routing = RoutingSettings {
        prefer: Preference::Local,
        ..RoutingSettings::default()
    };
    let local = BusyLocal(vec![
        ("small", Availability::Loaded, 300),
        ("large", Availability::Loaded, 400),
    ]);
    let confined = TaskRequest {
        location: Some(Location::Local),
        ..TaskRequest::default()
    };
    let routed = route_noted(
        &local_catalog(),
        &routing,
        &fallback(),
        confined,
        Some(&local),
    );
    // Not the session's model, not the hosted row: a local row, with the reason.
    assert_eq!(routed.model.model, "small");
    assert!(routed.notes[0].contains("backed up"), "{:?}", routed.notes);
    // A rule's location confines the task the same way.
    let ruled = RoutingSettings {
        rules: vec![RoutingRule {
            when_tag: Some("local-only".into()),
            location: Some(Location::Local),
            ..RoutingRule::default()
        }],
        ..routing
    };
    let tags = ["local-only".to_string()];
    let request = TaskRequest {
        tags: &tags,
        ..TaskRequest::default()
    };
    let routed = route_noted(&local_catalog(), &ruled, &fallback(), request, Some(&local));
    assert_eq!(routed.model.model, "small");
}

#[test]
fn rows_reached_by_name_are_not_skipped_for_their_queue() {
    let mut rows = local_catalog();
    let lane = rows.iter_mut().find(|c| c.id == "large").unwrap();
    lane.named_only = true;
    lane.cpu_lane = true;
    let local = BusyLocal(vec![
        ("small", Availability::Fits, 0),
        ("large", Availability::Loaded, 3600),
    ]);
    let named = TaskRequest {
        named: Some("large"),
        ..TaskRequest::default()
    };
    let routed = route_noted(
        &rows,
        &RoutingSettings::default(),
        &fallback(),
        named,
        Some(&local),
    );
    assert_eq!(routed.model.model, "large");
    assert!(routed.notes.is_empty());
}
