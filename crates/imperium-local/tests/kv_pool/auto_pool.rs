use imperium_api::LocalModels;
use imperium_config::LocalModelSettings;
use imperium_local::supervisor::SwapDirection;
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
