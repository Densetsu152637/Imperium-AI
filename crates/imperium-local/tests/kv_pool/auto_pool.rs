use imperium_api::LocalModels;
use imperium_config::LocalModelSettings;
use imperium_local::supervisor::SwapDirection;
use std::sync::Arc;
use std::time::Duration;

use super::helpers::*;

#[tokio::test]
async fn an_auto_context_is_what_the_model_was_trained_for_that_fits() {
    // Everything fits: an agent may use the whole trained context.
    let (supervisor, _) = start_auto(64);
    assert_eq!(supervisor.planned_context("a"), Some(262_144));
    // 2 GiB of VRAM leave about 0.5 GiB for the KV cache, 64k tokens at 8 KiB each: the
    // ceiling keeps every layer on the GPU.
    let (supervisor, _) = start_auto(2);
    let ceiling = supervisor.planned_context("a").unwrap();
    assert!((63_000..=65_536).contains(&ceiling), "{ceiling}");
    // A configured limit below it wins.
    supervisor.set_model_settings(only(
        "a",
        LocalModelSettings {
            context: Some(20_000.into()),
            ..LocalModelSettings::default()
        },
    ));
    assert_eq!(supervisor.planned_context("a"), Some(20_000));
}

#[tokio::test]
async fn the_kv_pool_grows_on_demand_and_starts_small_again_after_an_unload() {
    let (supervisor, log) = start_auto(64);
    let mut swaps = supervisor.swap_events();
    // Two agents mid-turn on the model, each with a small prompt: the pool starts small, and
    // one agent may use all of it (no per-slot cap).
    let first = supervisor.attach("a", "s/root");
    let second = supervisor.attach("a", "t/root");
    drop(
        supervisor
            .acquire_with("a", "s/root", small(100))
            .await
            .unwrap(),
    );
    drop(
        supervisor
            .acquire_with("a", "t/root", small(100))
            .await
            .unwrap(),
    );
    let args = log.args("a");
    assert!(
        args.contains("--ctx-size 16384 --kv-unified --parallel 16"),
        "{args}"
    );

    // A prompt beyond the pool restarts the model between calls with the pool doubled, though
    // both agents are mid-turn.
    let lease = tokio::time::timeout(
        Duration::from_secs(5),
        supervisor.acquire_with("a", "s/root", small(20_000)),
    )
    .await
    .expect("the model restarts with a larger pool")
    .unwrap();
    assert_eq!(log.launches("a"), 2);
    let args = log.args("a");
    assert!(
        args.contains("--ctx-size 32768 --kv-unified --parallel 16"),
        "{args}"
    );
    let loaded = supervisor.loaded();
    assert_eq!(
        (loaded[0].context, loaded[0].pool_tokens),
        (262_144, 32_768)
    );
    let event = tokio::time::timeout(Duration::from_secs(5), swaps.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (event.direction, event.reason),
        (SwapDirection::Out, "grow")
    );
    drop(lease);
    // A prompt that fits the grown pool takes no restart.
    drop(
        supervisor
            .acquire_with("a", "t/root", small(30_000))
            .await
            .unwrap(),
    );
    assert_eq!(log.launches("a"), 2);

    // Once the sessions are done and the model is unloaded, it starts small again ...
    drop((first, second));
    supervisor.unload_idle_now(Duration::ZERO).await;
    assert!(supervisor.loaded().is_empty());
    drop(
        supervisor
            .acquire_with("a", "s/root", small(100))
            .await
            .unwrap(),
    );
    assert!(log.args("a").contains("--ctx-size 16384 "));
    // ... and a first call with a long prompt loads it with the pool it needs at once.
    supervisor.unload_idle_now(Duration::ZERO).await;
    drop(
        supervisor
            .acquire_with("a", "s/root", small(100_000))
            .await
            .unwrap(),
    );
    assert!(log.args("a").contains("--ctx-size 131072 "));
    assert_eq!(log.launches("a"), 4);
}

/// The stall seen on 2026-12-20 (08:24 to 08:36): one call runs on the model, a second does not
/// fit beside it and flags the pool to grow, and from then on no call may start until the first
/// ends. When the running call's agent waits on a third call that would fit (a root waiting on
/// its subagent, a fan-out joining its branches), nothing ever moves. The growth is called off
/// once the running calls have not drained in time, and the call that fits goes on.
#[tokio::test(start_paused = true)]
async fn a_growth_never_waits_on_a_call_that_waits_on_it() {
    let (supervisor, log) = start_auto(64);
    let _root = supervisor.attach("a", "s/root");
    // The root's call: 9000 + 1000 of the 16384-token pool, held until its subagent answers.
    let root = supervisor
        .acquire_with("a", "s/root", small(9_000))
        .await
        .unwrap();
    assert_eq!(supervisor.loaded()[0].pool_tokens, 16_384);
    // A branch needing 7000 more does not fit beside it: the pool is flagged to grow.
    let grower = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move {
            supervisor
                .acquire_with("a", "s/root/p0", small(6_000))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!grower.is_finished());
    // The subagent the root waits on needs 3000, which fits beside the root's call.
    let subagent = tokio::time::timeout(
        Duration::from_secs(120),
        supervisor.acquire_with("a", "s/root/p1", small(2_000)),
    )
    .await
    .expect("the call that fits is not held back by a growth that cannot drain")
    .unwrap();
    // No restart happened: the model kept its pool.
    assert_eq!(log.launches("a"), 1);
    assert_eq!(supervisor.loaded()[0].pool_tokens, 16_384);
    assert!(!supervisor.loaded()[0].stale);
    // The root's call ends once its subagent answered; the branch then runs on the same pool.
    drop(subagent);
    drop(root);
    let grower = tokio::time::timeout(Duration::from_secs(60), grower)
        .await
        .expect("the branch runs once the tokens are free")
        .unwrap()
        .unwrap();
    assert_eq!(log.launches("a"), 1);
    drop(grower);
}

/// With the default `initial_pool = "auto"` the pool starts at the context ceiling: a long
/// conversation never restarts the model to grow it.
#[tokio::test]
async fn an_auto_initial_pool_starts_at_the_ceiling_and_never_grows() {
    let mut settings = settings();
    settings.context = imperium_config::ContextLimit::Auto;
    settings.initial_pool = imperium_config::ContextLimit::Auto;
    settings.max_output_tokens = 1000;
    let mut a = model("a", imperium_local::scan::Format::Gguf);
    a.size_bytes = GIB;
    a.info.context_length = Some(262_144);
    let (supervisor, log) = start_with(
        vec![a],
        settings,
        64,
        imperium_local::supervisor::Runtimes::default(),
    );
    drop(
        supervisor
            .acquire_with("a", "s/root", small(100))
            .await
            .unwrap(),
    );
    let loaded = supervisor.loaded();
    assert_eq!(
        (loaded[0].context, loaded[0].pool_tokens),
        (262_144, 262_144)
    );
    assert!(
        log.args("a").contains("--ctx-size 262144 "),
        "{}",
        log.args("a")
    );
    // Prompts far past the old 16384-token start take no restart.
    for prompt in [20_000, 60_000, 200_000] {
        drop(
            supervisor
                .acquire_with("a", "s/root", small(prompt))
                .await
                .unwrap(),
        );
    }
    assert_eq!(log.launches("a"), 1);
}
