use imperium_api::LocalModels;
use imperium_config::LocalModelSettings;
use imperium_local::supervisor::SwapDirection;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::helpers::*;

#[tokio::test]
async fn per_model_settings_reach_the_launch_arguments() {
    let (supervisor, log) = start(settings());
    supervisor.set_model_settings(only(
        "a",
        LocalModelSettings {
            context: Some(2048.into()),
            pool_tokens: Some(16384),
            slots: Some(4),
            cache_type_k: Some("q8_0".into()),
            cache_type_v: Some("q8_0".into()),
            extra_args: Some(vec!["--n-cpu-moe".into(), "8".into()]),
            ..LocalModelSettings::default()
        },
    ));
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    let args = log.args("a");
    assert!(
        args.contains(
            "--ctx-size 16384 --kv-unified --kv-unified-per-slot 2048 --parallel 4 \
             --no-cache-idle-slots"
        ),
        "{args}"
    );
    assert!(
        args.contains("--cache-type-k q8_0 --cache-type-v q8_0 --flash-attn auto"),
        "{args}"
    );
    assert!(args.ends_with("--n-cpu-moe 8"), "{args}");
    let loaded = supervisor.loaded();
    assert_eq!(
        (loaded[0].slots, loaded[0].pool_tokens, loaded[0].context),
        (4, 16384, 2048)
    );
    // A model without settings of its own gets the defaults: the pool is context x parallel,
    // and each slot is capped at the default context.
    drop(supervisor.acquire("b", "s/root").await.unwrap());
    let args = log.args("b");
    assert!(
        args.contains(
            "--ctx-size 8192 --kv-unified --kv-unified-per-slot 4096 --parallel 16 \
             --no-cache-idle-slots"
        ),
        "{args}"
    );
}

#[tokio::test]
async fn a_stale_model_restarts_only_when_free() {
    let (supervisor, log) = start(settings());
    let mut swaps = supervisor.swap_events();
    drop(supervisor.acquire("a", "first/root").await.unwrap());
    let more_slots = only(
        "a",
        LocalModelSettings {
            slots: Some(3),
            ..LocalModelSettings::default()
        },
    );

    // Free: nobody uses it, so it restarts with reason `config`, and the next call gets the
    // new shape.
    supervisor.set_model_settings(more_slots.clone());
    assert!(supervisor.loaded()[0].stale);
    supervisor.unload_stale_now().await;
    assert!(supervisor.loaded().is_empty());
    let event = tokio::time::timeout(Duration::from_secs(5), swaps.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (event.direction, event.model_id.as_str(), event.reason),
        (SwapDirection::Out, "a", "config")
    );
    drop(supervisor.acquire("a", "first/root").await.unwrap());
    assert!(log.args("a").contains("--parallel 3"));
    assert_eq!(log.launches("a"), 2);

    // Claimed by another session: it stays, and a newcomer waits without launching anything.
    let turn = supervisor.attach("a", "first/root");
    drop(supervisor.acquire("a", "first/root").await.unwrap());
    supervisor.set_model_settings(only(
        "a",
        LocalModelSettings {
            slots: Some(5),
            ..LocalModelSettings::default()
        },
    ));
    supervisor.unload_stale_now().await;
    assert_eq!(supervisor.loaded().len(), 1, "a claimed model is kept");
    let newcomer = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("a", "second/root").await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!newcomer.is_finished());
    assert_eq!(log.launches("a"), 2, "the newcomer did not spin or launch");
    // Dropping the claim lets it restart, and the newcomer loads the new shape.
    drop(turn);
    supervisor.unload_stale_now().await;
    let lease = tokio::time::timeout(Duration::from_secs(5), newcomer)
        .await
        .expect("the newcomer loads once the model is free")
        .unwrap()
        .unwrap();
    assert!(log.args("a").contains("--parallel 5"));
    assert_eq!(log.launches("a"), 3);
    drop(lease);

    // Changing settings never waits for a load in flight.
    log.launch_ms.store(400, Ordering::SeqCst);
    let loading = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("b", "third/root").await })
    };
    while log.launches("b") == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let began = Instant::now();
    supervisor.set_model_settings(more_slots);
    assert!(began.elapsed() < Duration::from_millis(100));
    drop(loading.await.unwrap().unwrap());
}

#[tokio::test]
async fn settings_changed_during_a_load_restart_the_model_once_it_is_free() {
    let (supervisor, log) = start(settings());
    log.launch_ms.store(400, Ordering::SeqCst);
    let loading = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("a", "first/root").await })
    };
    while log.launches("a") == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    supervisor.set_model_settings(only(
        "a",
        LocalModelSettings {
            slots: Some(3),
            extra_args: Some(vec!["--n-cpu-moe".into(), "4".into()]),
            ..LocalModelSettings::default()
        },
    ));
    let lease = loading.await.unwrap().unwrap();
    // It started with the shape the load planned, arguments included, and is stale.
    let args = log.args("a");
    assert!(args.contains("--parallel 16"), "{args}");
    assert!(!args.contains("--n-cpu-moe"), "{args}");
    assert!(supervisor.loaded()[0].stale);
    drop(lease);
    log.launch_ms.store(0, Ordering::SeqCst);
    supervisor.unload_stale_now().await;
    assert!(supervisor.loaded().is_empty());
    drop(supervisor.acquire("a", "first/root").await.unwrap());
    let args = log.args("a");
    assert!(args.contains("--parallel 3"), "{args}");
    assert!(args.ends_with("--n-cpu-moe 4"), "{args}");
    assert_eq!(log.launches("a"), 2);

    // The output cap only sizes reservations: it applies without a restart.
    supervisor.set_model_settings(only(
        "a",
        LocalModelSettings {
            slots: Some(3),
            extra_args: Some(vec!["--n-cpu-moe".into(), "4".into()]),
            max_output_tokens: Some(1000),
            ..LocalModelSettings::default()
        },
    ));
    assert!(!supervisor.loaded()[0].stale);
    let lease = supervisor
        .acquire_with("a", "first/root", small(100))
        .await
        .unwrap();
    assert_eq!(lease.max_tokens, Some(1000));
    assert_eq!(log.launches("a"), 2);
}
