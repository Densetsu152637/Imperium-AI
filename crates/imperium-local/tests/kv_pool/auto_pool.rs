use imperium_api::LocalModels;
use imperium_config::LocalModelSettings;
use imperium_local::supervisor::SwapDirection;
use std::sync::Arc;
use std::sync::atomic::Ordering;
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

    // Once the sessions are done and the model is unloaded, and its grown pool is no longer
    // remembered, it starts small again ...
    supervisor.set_pool_memory(Duration::ZERO);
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

/// The same stall with the order fixed: the branch that does not fit has already called the
/// growth off and is waiting for tokens when the subagent's call comes. A waiting call holds
/// none of the tokens it cannot use yet, so the subagent's call, which fits, starts at once.
#[tokio::test(start_paused = true)]
async fn a_call_that_does_not_fit_holds_no_tokens_a_later_call_needs() {
    let (supervisor, log) = start_auto(64);
    let _root = supervisor.attach("a", "s/root");
    let root = supervisor
        .acquire_with("a", "s/root", small(9_000))
        .await
        .unwrap();
    let grower = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move {
            supervisor
                .acquire_with("a", "s/root/p0", small(6_000))
                .await
        })
    };
    // Past the drain bound: the branch has called the growth off and waits for tokens.
    tokio::time::sleep(Duration::from_secs(31)).await;
    assert!(!grower.is_finished());
    assert!(!supervisor.loaded()[0].stale);
    let subagent = tokio::time::timeout(
        Duration::from_secs(120),
        supervisor.acquire_with("a", "s/root/p1", small(2_000)),
    )
    .await
    .expect("a waiting call that does not fit holds no tokens the call that fits needs")
    .unwrap();
    assert_eq!(log.launches("a"), 1);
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

/// With `initial_pool = "auto"`, two agents whose calls together pass the context grow the
/// shared pool once, to a larger size: the restart is never to the size the model runs with
/// (the 2026-12-20 restart loop), and contention that fits the grown pool restarts nothing.
#[tokio::test]
async fn a_shared_growth_restarts_once_with_a_larger_pool() {
    let mut settings = settings();
    settings.context = imperium_config::ContextLimit::Auto;
    settings.initial_pool = imperium_config::ContextLimit::Auto;
    settings.max_output_tokens = 1000;
    let mut a = model("a", imperium_local::scan::Format::Gguf);
    a.size_bytes = GIB;
    a.info.context_length = Some(32_768);
    let (supervisor, log) = start_with(
        vec![a],
        settings,
        64,
        imperium_local::supervisor::Runtimes::default(),
    );
    let _first = supervisor.attach("a", "s/root");
    let _second = supervisor.attach("a", "t/root");
    let root = supervisor
        .acquire_with("a", "s/root", small(20_000))
        .await
        .unwrap();
    assert!(
        log.args("a").contains("--ctx-size 32768 "),
        "{}",
        log.args("a")
    );
    // 21000 + 16000 tokens pass the 32768-token pool: it is flagged to grow.
    let other = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire_with("a", "t/root", small(15_000)).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!other.is_finished());
    drop(root);
    let other = tokio::time::timeout(Duration::from_secs(10), other)
        .await
        .expect("the model restarts with the grown pool")
        .unwrap()
        .unwrap();
    assert_eq!(log.launches("a"), 2);
    assert!(
        log.args("a").contains("--ctx-size 65536 "),
        "{}",
        log.args("a")
    );
    assert_eq!(supervisor.loaded()[0].pool_tokens, 65_536);
    drop(other);
    // Contention that fits the grown pool takes no restart.
    let one = supervisor
        .acquire_with("a", "s/root", small(30_000))
        .await
        .unwrap();
    let two = tokio::time::timeout(
        Duration::from_secs(10),
        supervisor.acquire_with("a", "t/root", small(30_000)),
    )
    .await
    .expect("a call that fits the grown pool starts at once")
    .unwrap();
    drop((one, two));
    assert_eq!(log.launches("a"), 2);
    // No launch was to the size of the one before it.
    let sizes: Vec<String> = lock(&log.launched)
        .iter()
        .filter_map(|(_, args)| {
            let mut words = args.split(' ');
            words.find(|word| *word == "--ctx-size")?;
            words.next().map(str::to_string)
        })
        .collect();
    assert!(sizes.windows(2).all(|pair| pair[0] != pair[1]), "{sizes:?}");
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

/// An agent's first request (about 14k tokens of prompt, past the 16384-token starting pool
/// with its reply) loads the model once, at a pool that fits it.
#[tokio::test]
async fn a_first_request_past_the_starting_pool_loads_once() {
    let (supervisor, log) = start_agent();
    let _turn = supervisor.attach("a", "s/root");
    for _ in 0..3 {
        drop(
            supervisor
                .acquire_with("a", "s/root", small(14_000))
                .await
                .unwrap(),
        );
    }
    assert_eq!(log.launches("a"), 1);
    assert!(
        log.args("a").contains("--ctx-size 32768 "),
        "{}",
        log.args("a")
    );
}

/// A pool that grew and was then shrunk while idle comes back at the size it needed when the
/// next first call loads the model soon after, and at the starting size much later.
#[tokio::test(start_paused = true)]
async fn a_shrunk_pool_is_reloaded_at_the_remembered_size_for_a_while() {
    let (supervisor, log) = start_auto(64);
    let first_call = |supervisor: Arc<imperium_local::supervisor::Supervisor>| async move {
        drop(
            supervisor
                .acquire_with("a", "s/root", small(100))
                .await
                .unwrap(),
        );
    };
    drop(
        supervisor
            .acquire_with("a", "s/root", small(20_000))
            .await
            .unwrap(),
    );
    supervisor
        .execute(
            imperium_local::residency::Action::ResizePool {
                model: "a".into(),
                tokens: 16_384,
            },
            imperium_local::residency::Reason::Shrink,
        )
        .await
        .unwrap();
    // The shrink's own reload is not a call: it comes back small.
    assert!(log.args("a").contains("--ctx-size 16384 "));
    supervisor.unload_idle_now(Duration::ZERO).await;
    first_call(Arc::clone(&supervisor)).await;
    assert!(
        log.args("a").contains("--ctx-size 32768 "),
        "{}",
        log.args("a")
    );
    supervisor.unload_idle_now(Duration::ZERO).await;
    tokio::time::advance(imperium_local::elastic::REMEMBER_POOL_FOR).await;
    first_call(Arc::clone(&supervisor)).await;
    assert!(
        log.args("a").contains("--ctx-size 16384 "),
        "{}",
        log.args("a")
    );
}

/// A pool shrunk while the model stays loaded grows back to the remembered size in one restart.
#[tokio::test(start_paused = true)]
async fn a_shrunk_pool_still_loaded_grows_straight_back_to_the_remembered_size() {
    let (supervisor, log) = start_auto(64);
    drop(
        supervisor
            .acquire_with("a", "s/root", small(100_000))
            .await
            .unwrap(),
    );
    supervisor
        .execute(
            imperium_local::residency::Action::ResizePool {
                model: "a".into(),
                tokens: 16_384,
            },
            imperium_local::residency::Reason::Shrink,
        )
        .await
        .unwrap();
    assert_eq!(log.launches("a"), 2);
    drop(
        supervisor
            .acquire_with("a", "s/root", small(20_000))
            .await
            .unwrap(),
    );
    assert_eq!(log.launches("a"), 3);
    assert!(
        log.args("a").contains("--ctx-size 131072 "),
        "{}",
        log.args("a")
    );
}

/// A call that needs the remembered pool starts its hour over; loading it from memory alone
/// does not.
#[tokio::test(start_paused = true)]
async fn a_call_that_needs_the_remembered_pool_keeps_it_remembered() {
    let (supervisor, log) = start_auto(64);
    let call = |prompt: u32| {
        let supervisor = Arc::clone(&supervisor);
        async move {
            drop(
                supervisor
                    .acquire_with("a", "s/root", small(prompt))
                    .await
                    .unwrap(),
            );
        }
    };
    let minutes = |n: u64| tokio::time::advance(Duration::from_secs(n * 60));
    call(20_000).await;
    supervisor.unload_idle_now(Duration::ZERO).await;
    // Once on the load itself, once on the loaded model that already fits it.
    for loads_first in [false, true] {
        minutes(50).await;
        if loads_first {
            call(100).await;
        }
        call(20_000).await;
        minutes(5).await;
        supervisor.unload_idle_now(Duration::ZERO).await;
        minutes(15).await;
        call(100).await;
        assert!(
            log.args("a").contains("--ctx-size 32768 "),
            "{}",
            log.args("a")
        );
        supervisor.unload_idle_now(Duration::ZERO).await;
    }
    // Small calls only loaded it since: the hour runs out.
    minutes(45).await;
    call(100).await;
    assert!(
        log.args("a").contains("--ctx-size 16384 "),
        "{}",
        log.args("a")
    );
}

/// While a model restarts to grow its pool, the waiting call is told so, also while the new
/// server starts.
#[tokio::test]
async fn a_restart_names_the_growth_while_the_model_comes_back() {
    let (supervisor, log) = start_auto(64);
    drop(
        supervisor
            .acquire_with("a", "s/root", small(100))
            .await
            .unwrap(),
    );
    log.launch_ms.store(2_000, Ordering::SeqCst);
    let grower = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move {
            supervisor
                .acquire_with("a", "s/root", small(20_000))
                .await
                .map(drop)
        })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while log.launches("a") < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the model restarts");
    assert_eq!(
        supervisor.wait_reason("s/root"),
        Some(imperium_api::LocalWait::GrowingPool)
    );
    grower.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_refused_context_lowers_the_planned_window_for_every_agent() {
    let (supervisor, _) = start_auto(64);
    assert_eq!(supervisor.planned_context("a"), Some(262_144));
    // A limit above the plan, or none, changes nothing.
    supervisor.note_context_limit("a", 300_000);
    supervisor.note_context_limit("a", 0);
    assert_eq!(supervisor.planned_context("a"), Some(262_144));
    supervisor.note_context_limit("a", 20_736);
    assert_eq!(supervisor.planned_context("a"), Some(20_736));
    // A later, larger report does not raise it again.
    supervisor.note_context_limit("a", 30_000);
    assert_eq!(supervisor.planned_context("a"), Some(20_736));
    // A new plan (the settings changed the window) starts afresh.
    supervisor.set_model_settings(only(
        "a",
        LocalModelSettings {
            context: Some(40_000.into()),
            ..LocalModelSettings::default()
        },
    ));
    assert_eq!(supervisor.planned_context("a"), Some(40_000));
}
