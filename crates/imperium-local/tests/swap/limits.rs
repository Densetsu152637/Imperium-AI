use imperium_api::{Availability, LocalModels};
use imperium_config::LlamaCppSettings;
use imperium_local::supervisor::SwapDirection;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::helpers::*;

#[tokio::test(start_paused = true)]
async fn swap_limit_holds_a_call_until_the_minute_moves_on() {
    let (supervisor, log) = start(LlamaCppSettings {
        max_swaps_per_min: 1,
        ..settings()
    });
    call(&supervisor, &log, "emperor", "a/root", Duration::ZERO).await;
    call(&supervisor, &log, "worker", "b/root", Duration::ZERO).await;
    // One swap this minute: the router is told to look elsewhere, but an orchestrator coming
    // back to its own model waits for the window instead of losing its turn.
    assert_eq!(
        supervisor.availability("emperor"),
        Availability::Unavailable
    );
    let asked = tokio::time::Instant::now();
    let lease = supervisor.acquire("emperor", "a/root").await.unwrap();
    let waited = asked.elapsed();
    assert!(
        waited >= Duration::from_secs(59) && waited <= Duration::from_secs(61),
        "{waited:?}"
    );
    assert_eq!(supervisor.loaded()[0].model_id, "emperor");
    drop(lease);
}

#[tokio::test]
async fn swap_off_refuses_a_model_that_does_not_fit_beside_the_loaded_ones() {
    let (supervisor, log) = start(LlamaCppSettings {
        max_swaps_per_min: 0,
        ..settings()
    });
    call(&supervisor, &log, "emperor", "a/root", Duration::ZERO).await;
    assert_eq!(supervisor.availability("worker"), Availability::Unavailable);
    let error = supervisor.acquire("worker", "b/root").await.unwrap_err();
    assert!(error.contains("not enough memory for worker"), "{error}");
    assert_eq!(log.steps(), ["launch emperor"]);
}

#[tokio::test]
async fn swap_waits_are_capped_by_max_wait() {
    let (supervisor, log) = start(LlamaCppSettings {
        max_wait_s: 1,
        ..settings()
    });
    // Another session holds the worker for longer than the cap.
    let busy = supervisor.acquire("worker", "b/root").await.unwrap();
    let asked = Instant::now();
    let error = supervisor.acquire("emperor", "a/root").await.unwrap_err();
    assert!(error.contains("max_wait_s"), "{error}");
    let waited = asked.elapsed();
    assert!(
        waited >= Duration::from_secs(1) && waited < Duration::from_secs(3),
        "{waited:?}"
    );
    drop(busy);
    assert_eq!(log.steps(), ["launch worker"]);
}

#[tokio::test]
async fn swap_waits_for_the_old_server_to_exit_and_retries_a_failed_launch() {
    let (supervisor, log) = start(settings());
    call(&supervisor, &log, "emperor", "a/root", Duration::ZERO).await;
    log.launch_failures.store(1, Ordering::SeqCst);
    call(&supervisor, &log, "worker", "b/root", Duration::ZERO).await;
    assert_eq!(
        log.steps(),
        [
            "launch emperor",
            "stop emperor",
            "launch worker",
            "launch worker"
        ]
    );
}

#[tokio::test]
async fn swap_does_not_retry_a_launch_that_timed_out() {
    let (supervisor, log) = start(settings());
    call(&supervisor, &log, "emperor", "a/root", Duration::ZERO).await;
    log.launch_timeouts.store(1, Ordering::SeqCst);
    let error = supervisor.acquire("worker", "b/root").await.unwrap_err();
    assert!(error.contains("did not load in time"), "{error}");
    assert_eq!(
        log.steps(),
        ["launch emperor", "stop emperor", "launch worker"]
    );
}

#[tokio::test]
async fn swap_cache_keeps_a_waiting_orchestrators_slot_over_a_finished_subagents() {
    // Room on disk for two saved slots of 1 MiB; nothing is kept loaded for long.
    let (supervisor, log) = start(LlamaCppSettings {
        swap_cache_mb: 2,
        min_residency_s: 0,
        ..settings()
    });
    let root = "s/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    let waiting = supervisor.waiting("emperor", root);
    // The subagent swaps the orchestrator out (saving its slot) and is mid-turn when another
    // session's agent swaps the worker out (saving the subagent's slot too).
    let subagent = supervisor.attach("worker", "s/t1");
    call(&supervisor, &log, "worker", "s/t1", Duration::ZERO).await;
    // The subagent is asleep (an approval, say), so another session may take the worker's room.
    let subagent_asleep = supervisor.waiting("worker", "s/t1");
    let _other = supervisor.attach("helper", "x/root");
    call(&supervisor, &log, "helper", "x/root", Duration::ZERO).await;
    // The other agent falls asleep too (mid-turn, its model could not be taken from it), so
    // its slot is saved when the orchestrator comes back.
    let _other_asleep = supervisor.waiting("helper", "x/root");
    // The subagent finishes and the orchestrator wakes; saving the other agent's slot needs
    // room, and the finished subagent's file goes even though the orchestrator's is older.
    drop(subagent_asleep);
    drop(subagent);
    drop(waiting);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert_eq!(
        log.steps(),
        [
            "launch emperor",
            "save emperor 0",
            "stop emperor",
            "launch worker",
            "save worker 0",
            "stop worker",
            "launch helper",
            "save helper 0",
            "stop helper",
            "launch emperor",
            "restore emperor 0",
        ]
    );
    assert_eq!(log.file("save emperor"), log.file("restore emperor"));
}

#[tokio::test]
async fn swap_parallel_sessions_batch_by_model() {
    let (supervisor, log) = start(settings());
    let events = record(&supervisor);
    let began = Instant::now();
    let sessions: Vec<_> = ["one", "two", "three"]
        .into_iter()
        .map(|session| {
            tokio::spawn(orchestrator(
                Arc::clone(&supervisor),
                Arc::clone(&log),
                session.into(),
            ))
        })
        .collect();
    let mut waits = Vec::new();
    for session in sessions {
        let session = tokio::time::timeout(Duration::from_secs(10), session)
            .await
            .expect("every session finishes");
        waits.extend(session.unwrap());
    }
    tokio::task::yield_now().await;
    let events = lock(&events);

    // Three sessions' six tasks run in one batch: one swap out and back each way.
    let out = swaps(&events, SwapDirection::Out);
    let back = swaps(&events, SwapDirection::In);
    assert!(
        out.len() <= 2 && back.len() <= 2,
        "out {out:?}, in {back:?}"
    );
    assert_eq!(out, ["emperor", "worker"]);
    assert_eq!(back, ["worker", "emperor"]);
    assert!(
        lock(&log.stopped_in_use).is_empty(),
        "stopped in use: {:?}",
        lock(&log.stopped_in_use)
    );

    // No call waited longer than one batch plus one swap.
    let at = |direction, model: &str| {
        events
            .iter()
            .find(|(_, event)| event.direction == direction && event.model_id == model)
            .map(|(at, _)| *at)
            .unwrap()
    };
    let emperor_batch = at(SwapDirection::Out, "emperor") - began;
    let worker_batch = at(SwapDirection::Out, "worker") - at(SwapDirection::In, "worker");
    let swap = events
        .iter()
        .map(|(_, event)| Duration::from_secs_f64(event.seconds))
        .max()
        .unwrap()
        + LOAD;
    let bound = emperor_batch.max(worker_batch) + swap + Duration::from_millis(100);
    let longest = waits.iter().max().unwrap();
    assert!(
        *longest <= bound,
        "longest wait {longest:?}, bound {bound:?} (batches {emperor_batch:?}, \
         {worker_batch:?})"
    );
}

#[tokio::test]
async fn swap_out_finishes_when_the_call_that_started_it_is_cancelled() {
    let (supervisor, log) = start(LlamaCppSettings {
        min_residency_s: 0,
        ..settings()
    });
    let root = "s/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    let waiting = supervisor.waiting("emperor", root);
    // The subagent's call is cancelled while the orchestrator's slot is being saved.
    log.save_ms.store(100, Ordering::SeqCst);
    let saving = log.saving.notified();
    let cancelled = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("worker", "s/t1").await.map(drop) })
    };
    saving.await;
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    // The next call for the worker loads it only once the orchestrator's server has exited.
    call(&supervisor, &log, "worker", "s/t1", Duration::ZERO).await;
    assert_eq!(
        log.steps(),
        [
            "launch emperor",
            "save emperor 0",
            "stop emperor",
            "launch worker"
        ]
    );
    // The save was recorded, so the orchestrator gets its slot back and the file is gone.
    assert_eq!(log.files().len(), 1);
    drop(waiting);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert_eq!(
        log.steps().last().map(String::as_str),
        Some("restore emperor 0")
    );
    assert_eq!(log.files(), Vec::<String>::new());
}

#[tokio::test]
async fn swap_cancelled_restore_leaves_no_file_behind() {
    let (supervisor, log) = start(LlamaCppSettings {
        min_residency_s: 0,
        ..settings()
    });
    let root = "s/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    let waiting = supervisor.waiting("emperor", root);
    call(&supervisor, &log, "worker", "s/t1", Duration::ZERO).await;
    assert_eq!(log.files().len(), 1, "the orchestrator's slot is saved");
    drop(waiting);
    // The orchestrator's call is cancelled while its slot is being restored.
    log.hang_restores.store(true, Ordering::SeqCst);
    let restoring = log.restoring.notified();
    let cancelled = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("emperor", root).await.map(drop) })
    };
    restoring.await;
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    assert_eq!(log.files(), Vec::<String>::new(), "the file is removed");
    // It is forgotten too: the next call reads its prompt again instead of restoring.
    log.hang_restores.store(false, Ordering::SeqCst);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert!(
        !log.steps().iter().any(|step| step.starts_with("restore")),
        "{:?}",
        log.steps()
    );
}

#[tokio::test]
async fn swap_restores_a_saved_slot_only_into_its_own_agent() {
    // One slot, so another agent can only take the one kept for the orchestrator.
    let (supervisor, log) = start(LlamaCppSettings {
        min_residency_s: 0,
        parallel: 1,
        slots: Some(1),
        ..settings()
    });
    let root = "s/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    let waiting = supervisor.waiting("emperor", root);
    call(&supervisor, &log, "worker", "s/t1", Duration::ZERO).await;
    // Another session's agent brings the model back and takes the slot kept for the
    // orchestrator: the orchestrator's saved prompt is not loaded into it.
    let (_, slot) = call(&supervisor, &log, "emperor", "x/root", Duration::ZERO).await;
    assert_eq!(slot, Some(0));
    assert!(
        !log.steps().iter().any(|step| step.starts_with("restore")),
        "{:?}",
        log.steps()
    );
    // The orchestrator gets its own prompt back when it calls.
    drop(waiting);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert_eq!(
        log.steps().last().map(String::as_str),
        Some("restore emperor 0")
    );
    assert_eq!(log.file("save emperor"), log.file("restore emperor"));
    assert_eq!(log.files(), Vec::<String>::new());
}
