use imperium_api::{Availability, LocalModels};
use imperium_config::LlamaCppSettings;
use imperium_local::supervisor::SwapDirection;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::helpers::*;

#[tokio::test]
async fn swap_out_an_awaiting_orchestrator_for_its_subagent_and_restore_it() {
    let (supervisor, log) = start(settings());
    let events = record(&supervisor);
    let root = "session/root";
    let _turn = supervisor.attach("emperor", root);
    let work = Duration::from_millis(10);
    let (_, slot) = call(&supervisor, &log, "emperor", root, work).await;
    // Its own session may swap the orchestrator out; nobody else may while it is mid-turn.
    assert!(matches!(
        supervisor.availability_for("worker", "session"),
        Availability::Swap { .. }
    ));

    // The orchestrator delegates; its subagent asks for the worker before it starts waiting.
    let subagent = tokio::spawn(subagent(
        Arc::clone(&supervisor),
        Arc::clone(&log),
        "session/t1".into(),
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        log.steps(),
        ["launch emperor"],
        "nothing is swapped out while the orchestrator is mid-turn"
    );
    let waiting = supervisor.waiting("emperor", root);
    subagent.await.unwrap();
    drop(waiting);
    let (_, slot_back) = call(&supervisor, &log, "emperor", root, work).await;

    assert_eq!(slot_back, slot, "the orchestrator gets its own slot back");
    assert_eq!(
        log.steps(),
        [
            "launch emperor",
            "save emperor 0",
            "stop emperor",
            "launch worker",
            // The subagent's turn is over, so its slot is not saved.
            "stop worker",
            "launch emperor",
            "restore emperor 0",
        ]
    );
    assert_eq!(
        log.file("save emperor"),
        log.file("restore emperor"),
        "the orchestrator's own saved slot is restored"
    );
    assert!(lock(&log.stopped_in_use).is_empty());
    tokio::task::yield_now().await;
    let events = lock(&events);
    assert_eq!(swaps(&events, SwapDirection::Out), ["emperor", "worker"]);
    assert_eq!(swaps(&events, SwapDirection::In), ["worker", "emperor"]);
    let back = &events.last().unwrap().1;
    assert_eq!(
        (back.slots, back.reason),
        (1, "swap"),
        "one saved slot waits for its agent"
    );
}

#[tokio::test]
async fn swap_never_evicts_a_model_in_use() {
    let (supervisor, log) = start(settings());
    let root = "session/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    let waiting = supervisor.waiting("emperor", root);
    // A subagent mid-call on the worker.
    let (started, mut working) = tokio::sync::oneshot::channel();
    let busy = {
        let supervisor = Arc::clone(&supervisor);
        let log = Arc::clone(&log);
        tokio::spawn(async move {
            let _turn = supervisor.attach("worker", "session/t1");
            let lease = supervisor.acquire("worker", "session/t1").await.unwrap();
            *lock(&log.in_use).entry("worker".into()).or_default() += 1;
            started.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            *lock(&log.in_use).get_mut("worker").unwrap() -= 1;
            drop(lease);
        })
    };
    (&mut working).await.unwrap();
    // The orchestrator wakes while the subagent is still mid-call: it waits for the call.
    drop(waiting);
    assert_eq!(
        supervisor.availability("emperor"),
        Availability::Unavailable
    );
    let (waited, _) = call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    busy.await.unwrap();
    assert!(waited >= Duration::from_millis(250), "waited {waited:?}");
    assert!(
        lock(&log.stopped_in_use).is_empty(),
        "stopped in use: {:?}",
        lock(&log.stopped_in_use)
    );
}

#[tokio::test]
async fn a_load_never_evicts_a_model_another_session_is_using() {
    // No residency: only the usage lock stands between the worker and the GPU.
    let (supervisor, log) = start(LlamaCppSettings {
        min_residency_s: 0,
        ..settings()
    });
    let agent = "first/root";
    let turn = supervisor.attach("emperor", agent);
    call(&supervisor, &log, "emperor", agent, Duration::ZERO).await;
    // Between the agent's calls, another session asks for the worker.
    let other = {
        let supervisor = Arc::clone(&supervisor);
        let log = Arc::clone(&log);
        tokio::spawn(async move {
            let _turn = supervisor.attach("worker", "second/root");
            call(
                &supervisor,
                &log,
                "worker",
                "second/root",
                Duration::from_millis(10),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(supervisor.loaded()[0].model_id, "emperor");
    assert_eq!(log.steps(), ["launch emperor"], "{:?}", log.steps());
    assert!(!other.is_finished(), "the worker waits for the GPU");
    // The agent's next call finds its model still loaded.
    call(&supervisor, &log, "emperor", agent, Duration::ZERO).await;
    drop(turn);
    tokio::time::timeout(Duration::from_secs(5), other)
        .await
        .expect("the worker loads once the emperor is released")
        .unwrap();
    assert_eq!(
        log.steps(),
        ["launch emperor", "stop emperor", "launch worker"]
    );

    // The same holds while a call lease is held, without any attach.
    let (supervisor, log) = start(LlamaCppSettings {
        min_residency_s: 0,
        ..settings()
    });
    let lease = supervisor.acquire("emperor", "first/root").await.unwrap();
    let other = {
        let supervisor = Arc::clone(&supervisor);
        let log = Arc::clone(&log);
        tokio::spawn(async move {
            call(&supervisor, &log, "worker", "second/root", Duration::ZERO).await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(log.steps(), ["launch emperor"]);
    drop(lease);
    tokio::time::timeout(Duration::from_secs(5), other)
        .await
        .expect("the worker loads once the lease is dropped")
        .unwrap();
    until("the worker is loaded", || {
        supervisor.loaded().iter().any(|m| m.model_id == "worker")
    })
    .await;
    assert!(lock(&log.stopped_in_use).is_empty());
}

#[tokio::test]
async fn idle_unload_spares_a_model_another_session_is_mid_turn_on() {
    let (supervisor, log) = start(settings());
    let turn = supervisor.attach("emperor", "first/root");
    call(&supervisor, &log, "emperor", "first/root", Duration::ZERO).await;
    // Past its first call and between calls: no lease held, but the turn is on.
    supervisor.unload_idle_now(Duration::ZERO).await;
    assert_eq!(log.steps(), ["launch emperor"], "{:?}", log.steps());
    assert_eq!(supervisor.loaded().len(), 1);
    drop(turn);
    supervisor.unload_idle_now(Duration::ZERO).await;
    assert_eq!(log.steps(), ["launch emperor", "stop emperor"]);
    assert!(supervisor.loaded().is_empty());
}

#[tokio::test]
async fn concurrent_loads_take_turns_and_all_finish() {
    // Three 6 GiB models on a 10 GiB GPU: one at a time, in turns.
    let (supervisor, log) = start(LlamaCppSettings {
        min_residency_s: 0,
        max_swaps_per_min: 100,
        ..settings()
    });
    let callers = [
        ("a", "emperor"),
        ("b", "worker"),
        ("c", "helper"),
        ("d", "emperor"),
        ("e", "worker"),
        ("f", "helper"),
    ];
    let handles: Vec<_> = callers
        .into_iter()
        .map(|(session, model)| {
            let supervisor = Arc::clone(&supervisor);
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let holder = format!("{session}/root");
                let _turn = supervisor.attach(model, &holder);
                let work = Duration::from_millis(15);
                call(&supervisor, &log, model, &holder, work).await;
                tokio::time::sleep(Duration::from_millis(5)).await;
                call(&supervisor, &log, model, &holder, work).await;
            })
        })
        .collect();
    tokio::time::timeout(Duration::from_secs(10), async {
        for handle in handles {
            handle.await.unwrap();
        }
    })
    .await
    .expect("every caller finishes");
    assert_eq!(
        log.max_active.load(Ordering::SeqCst),
        1,
        "a launch or stop ran beside another: {:?}",
        log.steps()
    );
    assert!(lock(&log.stopped_in_use).is_empty());
}
