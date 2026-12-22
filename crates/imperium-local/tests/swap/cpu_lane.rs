use imperium_api::LocalModels;
use imperium_config::LlamaCppSettings;
use imperium_local::residency::Reason;
use imperium_local::supervisor::Supervisor;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use super::helpers::*;

#[tokio::test]
async fn a_waiting_root_gives_its_kv_cells_to_its_subagents_on_the_same_model() {
    // Slots enough for the root and its three subagents: what they share is the KV pool.
    let (supervisor, log) = start(LlamaCppSettings {
        slots: Some(4),
        ..quick()
    });
    let moves = record_moves(&supervisor);
    let root = "s/root";
    let turn = supervisor.attach("emperor", root);
    let (_, slot) = call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert_eq!(slot, Some(0));
    // The root waits for three subagents on its own model: the first of them to take a slot
    // has the root's prompt saved and its cells freed.
    let waiting = supervisor.waiting("emperor", root);
    let subagents: Vec<_> = (1..=3)
        .map(|n| {
            let (supervisor, log) = (Arc::clone(&supervisor), Arc::clone(&log));
            tokio::spawn(async move {
                let holder = format!("s/t{n}");
                call(
                    &supervisor,
                    &log,
                    "emperor",
                    &holder,
                    Duration::from_millis(20),
                )
                .await
            })
        })
        .collect();
    logged(&log, "erase emperor 0").await;
    for subagent in subagents {
        subagent.await.unwrap();
    }
    assert!(supervisor.suspended(root));
    let steps = log.steps();
    let saved = steps.iter().position(|s| s == "save emperor 0").unwrap();
    let erased = steps.iter().position(|s| s == "erase emperor 0").unwrap();
    assert!(saved < erased, "{steps:?}");
    // Woken (its subagents are done, or a steer): its prompt is restored before its call.
    drop(waiting);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert!(
        log.steps().iter().any(|s| s.starts_with("restore emperor")),
        "{:?}",
        log.steps()
    );
    assert!(!supervisor.suspended(root));
    assert_eq!(log.files(), Vec::<String>::new());
    // Each move says why: the root yielded its cells, and its call brought them back.
    assert_eq!(
        reason_of(&moves, "save_slot", "emperor").await,
        Reason::Yield
    );
    assert_eq!(
        reason_of(&moves, "restore_slot", "emperor").await,
        Reason::Call
    );
    assert_eq!(reason_of(&moves, "load", "emperor").await, Reason::Call);
    drop(turn);
}

#[tokio::test]
async fn a_subagent_swaps_its_waiting_root_out_rather_than_run_on_the_cpu() {
    // With RAM to spare the worker could run beside the emperor, part of it on the CPU; the
    // root on the emperor only waits for it, so the emperor gives way.
    let (supervisor, log) = start_with_ram(quick(), 32);
    let moves = record_moves(&supervisor);
    let root = "s/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    let waiting = supervisor.waiting("emperor", root);
    let lease = supervisor.acquire("worker", "s/t1").await.unwrap();
    let loaded = supervisor.loaded();
    assert_eq!(loaded.len(), 1, "{loaded:?}");
    assert_eq!(loaded[0].model_id, "worker");
    assert!(loaded[0].all_layers_on_gpu);
    assert_eq!(
        log.steps()[1..4],
        ["save emperor 0", "stop emperor", "launch worker"]
    );
    // The waiting root yielded the GPU to its subagent: the subagent gets more of its layers
    // on the GPU without it, and the root's slot was saved for the same reason.
    let yielded = reason_of(&moves, "unload", "emperor").await;
    assert_eq!(yielded, Reason::MoreGpu);
    assert_eq!(reason_of(&moves, "save_slot", "emperor").await, yielded);
    drop(lease);
    // A steering message wakes the root: its model is loaded again and its prompt restored
    // ahead of its call, ahead of the idle subagent's model, as a resume.
    drop(waiting);
    LocalModels::resume(supervisor.as_ref(), "emperor", root)
        .await
        .unwrap();
    assert!(log.steps().contains(&"restore emperor 0".to_string()));
    assert_eq!(supervisor.loaded()[0].model_id, "emperor");
    assert_eq!(reason_of(&moves, "load", "emperor").await, Reason::Call);
    // The recorder runs in a task of its own.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let reloads: Vec<Reason> = lock(&moves)
        .iter()
        .filter(|m| m.action.model() == Some("emperor") && m.action.name() != "unload")
        .map(|m| m.reason)
        .collect();
    assert!(
        reloads.ends_with(&[Reason::Resume, Reason::Resume]),
        "{reloads:?}"
    );
    assert_eq!(
        lock(&moves)
            .iter()
            .find(|m| m.action.name() == "unload" && m.action.model() == Some("worker"))
            .map(|m| m.reason),
        Some(Reason::MoreGpu),
        "the idle subagent's model gives way to the resuming root"
    );
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
}

#[tokio::test]
async fn a_call_runs_on_the_cpu_only_beside_a_generating_agent_and_moves_to_the_gpu_after() {
    let (supervisor, _log) = start_with_ram(quick(), 32);
    let mut swaps = supervisor.swap_events();
    let moves = record_moves(&supervisor);
    // Another session generates on the emperor: the worker may run beside it, partly on the
    // CPU, rather than wait.
    let generating = supervisor.acquire("emperor", "a/root").await.unwrap();
    let lease = supervisor.acquire("worker", "b/root").await.unwrap();
    let worker = |supervisor: &Supervisor| {
        supervisor
            .loaded()
            .into_iter()
            .find(|m| m.model_id == "worker")
            .unwrap()
    };
    assert!(!worker(&supervisor).all_layers_on_gpu);
    assert_eq!(supervisor.loaded().len(), 2);
    drop(lease);
    drop(generating);
    // Just loaded, it is not restarted at once: this call runs on it as it is.
    drop(supervisor.acquire("worker", "b/root").await.unwrap());
    assert!(!worker(&supervisor).all_layers_on_gpu);
    tokio::time::pause();
    tokio::time::advance(imperium_local::elastic::GROW_DWELL).await;
    tokio::time::resume();
    // The GPU went idle: at its next call the worker is placed on the GPU (the idle emperor
    // gives way) instead of running on the CPU alone.
    let lease = tokio::time::timeout(
        Duration::from_secs(5),
        supervisor.acquire("worker", "b/root"),
    )
    .await
    .expect("the worker moves to the GPU")
    .unwrap();
    assert!(worker(&supervisor).all_layers_on_gpu);
    assert_eq!(supervisor.loaded().len(), 1);
    let mut reasons = Vec::new();
    while let Ok(event) = swaps.try_recv() {
        reasons.push((event.model_id, event.reason));
    }
    assert!(
        reasons.contains(&("worker".to_string(), "promote")),
        "{reasons:?}"
    );
    drop(lease);
    assert_eq!(reason_of(&moves, "unload", "worker").await, Reason::Promote);
    // The load after the restart says why it happened. The recorder runs in a task of its own.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(lock(&moves).iter().any(|m| {
        m.action.name() == "load"
            && m.detail
                .as_deref()
                .is_some_and(|d| d.starts_with("restarted to move it to the GPU"))
    }));
}

#[tokio::test]
async fn the_critic_gets_the_gpu_while_its_session_waits_on_it_and_nobody_else_works() {
    let (supervisor, log) = start_with_ram(quick(), 32);
    let moves = record_moves(&supervisor);
    supervisor.set_cpu_pinned(HashMap::from([(
        "helper".to_string(),
        imperium_local::supervisor::CpuLane::default(),
    )]));
    let root = "s/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    // The root waits for the critic's review and no other session works: the emperor is
    // swapped out (its slot saved) and the critic runs on the GPU.
    let waiting = supervisor.waiting("emperor", root);
    let review = supervisor.acquire("helper", "s/critic").await.unwrap();
    let loaded = supervisor.loaded();
    assert_eq!(loaded.len(), 1, "{loaded:?}");
    assert_eq!(loaded[0].model_id, "helper");
    assert!(!loaded[0].cpu_pinned && loaded[0].all_layers_on_gpu);
    assert!(log.steps().contains(&"save emperor 0".to_string()));
    assert_eq!(reason_of(&moves, "unload", "emperor").await, Reason::Critic);
    drop(review);
    // The root resumes with its prompt restored.
    drop(waiting);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert!(log.steps().contains(&"restore emperor 0".to_string()));
}

#[tokio::test]
async fn the_critic_stays_on_the_cpu_lane_while_another_session_works() {
    let (supervisor, log) = start_with_ram(quick(), 32);
    supervisor.set_cpu_pinned(HashMap::from([(
        "helper".to_string(),
        imperium_local::supervisor::CpuLane::default(),
    )]));
    let root = "s/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    let _waiting = supervisor.waiting("emperor", root);
    // Another session is mid-turn on the worker.
    let _other = supervisor.attach("worker", "other/root");
    let review = supervisor.acquire("helper", "s/critic").await.unwrap();
    let helper = supervisor
        .loaded()
        .into_iter()
        .find(|m| m.model_id == "helper")
        .unwrap();
    assert!(helper.cpu_pinned);
    assert_eq!(helper.gpu_layers, 0);
    assert!(
        supervisor.loaded().iter().any(|m| m.model_id == "emperor"),
        "the emperor stays"
    );
    drop(review);
}

#[tokio::test]
async fn a_stopped_agents_slot_is_released_at_once_and_comes_back_on_resume() {
    let (supervisor, log) = start(quick());
    let moves = record_moves(&supervisor);
    let root = "s/root";
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    // The session is stopped: the engine suspends the agent's slot explicitly.
    let stopped = supervisor.waiting("emperor", root);
    LocalModels::suspend(supervisor.as_ref(), "emperor", root).await;
    assert!(supervisor.suspended(root));
    assert_eq!(log.steps()[1..], ["save emperor 0", "erase emperor 0"]);
    // Resumed: the engine's near-empty call restores it before the agent goes on.
    drop(stopped);
    let lease = supervisor
        .acquire_with(
            "emperor",
            root,
            imperium_api::LocalRequest {
                prompt_tokens: Some(0),
                ..imperium_api::LocalRequest::default()
            },
        )
        .await
        .unwrap();
    assert!(log.steps().contains(&"restore emperor 0".to_string()));
    assert!(!supervisor.suspended(root));
    assert_eq!(
        reason_of(&moves, "save_slot", "emperor").await,
        Reason::Stopped
    );
    drop(lease);
}
