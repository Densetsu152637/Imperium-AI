use imperium_api::{LocalModels, LocalRequest};
use imperium_config::LocalModelSettings;
use imperium_local::scan::Format;
use imperium_local::supervisor::Runtimes;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use super::helpers::*;

#[tokio::test]
async fn more_sessions_than_the_old_parallel_value_run_at_once() {
    // `parallel = 2` no longer caps anything: the default is 16 slots, and six small calls
    // fit the pool together.
    let (supervisor, _) = start(settings());
    let mut leases = Vec::new();
    for n in 0..6 {
        let holder = format!("session{n}/root");
        let lease = tokio::time::timeout(
            Duration::from_secs(5),
            supervisor.acquire_with("a", &holder, small(100)),
        )
        .await
        .expect("no session waits")
        .unwrap();
        assert!(
            lease.waited < Duration::from_millis(50),
            "{:?}",
            lease.waited
        );
        leases.push(lease);
    }
    let loaded = supervisor.loaded();
    assert_eq!((loaded[0].slots, loaded[0].slots_in_use), (16, 6));
    assert_eq!(loaded[0].queued, 0);
}

#[tokio::test]
async fn calls_beyond_a_models_slots_queue_and_all_complete() {
    let mut settings = settings();
    settings.models = only(
        "a",
        LocalModelSettings {
            slots: Some(2),
            ..LocalModelSettings::default()
        },
    );
    let (supervisor, _) = start(settings);
    let live = Arc::new(AtomicU32::new(0));
    let peak = Arc::new(AtomicU32::new(0));
    let callers: Vec<_> = (0..8)
        .map(|n| {
            let supervisor = Arc::clone(&supervisor);
            let (live, peak) = (Arc::clone(&live), Arc::clone(&peak));
            let model = if n < 5 { "a" } else { "b" };
            tokio::spawn(async move {
                let holder = format!("session{n}/root");
                let lease = supervisor.acquire_with(model, &holder, small(100)).await?;
                if model == "a" {
                    let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
                if model == "a" {
                    live.fetch_sub(1, Ordering::SeqCst);
                }
                drop(lease);
                Ok::<_, String>(())
            })
        })
        .collect();
    let observer = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move {
            for _ in 0..1000 {
                if supervisor
                    .loaded()
                    .iter()
                    .any(|m| m.model_id == "a" && m.queued == 3)
                {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            false
        })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        for caller in callers {
            caller.await.unwrap().expect("no call is rejected");
        }
    })
    .await
    .expect("all eight calls complete");
    assert!(
        observer.await.unwrap(),
        "three calls queued behind two slots"
    );
    assert_eq!(peak.load(Ordering::SeqCst), 2, "at most two leases on a");
}

#[tokio::test]
async fn a_full_pool_makes_calls_wait_not_fail() {
    let mut settings = settings();
    settings.models = BTreeMap::from([
        (
            "a".to_string(),
            LocalModelSettings {
                max_output_tokens: Some(3000),
                // Fixed, so it fills instead of growing.
                pool_tokens: Some(8192),
                ..LocalModelSettings::default()
            },
        ),
        (
            "c".to_string(),
            LocalModelSettings {
                max_output_tokens: Some(0),
                ..LocalModelSettings::default()
            },
        ),
    ]);
    let (supervisor, _) = start(settings);
    // The pool is 8192 tokens (4096 x parallel 2): two calls reserving 1000 + 3000 fill it.
    let first = supervisor
        .acquire_with("a", "s1/root", small(1000))
        .await
        .unwrap();
    assert_eq!(
        first.max_tokens,
        Some(3000),
        "the cap is the reservation less the prompt"
    );
    let second = supervisor
        .acquire_with("a", "s2/root", small(1000))
        .await
        .unwrap();
    assert_eq!(supervisor.loaded()[0].pool_reserved_tokens, 8000);
    let third = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire_with("a", "s3/root", small(1000)).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!third.is_finished(), "the third call waits for the pool");
    assert_eq!(supervisor.loaded()[0].queued, 1);
    drop(first);
    let third = tokio::time::timeout(Duration::from_secs(5), third)
        .await
        .expect("it runs once tokens are released")
        .unwrap()
        .expect("a full pool is a wait, not an error");
    drop((second, third));

    // An estimate that fills the context is clamped to it, and leaves no room to cap: the
    // request is sent uncapped, so the server's own over-context error would surface.
    for (prompt, expected) in [(100_000, None), (4096, None), (4095, Some(1))] {
        let lease = supervisor
            .acquire_with("a", "s4/root", small(prompt))
            .await
            .unwrap();
        assert_eq!(lease.max_tokens, expected, "prompt of {prompt} tokens");
        assert!(supervisor.loaded()[0].pool_reserved_tokens <= 4096);
    }

    // A call that thinks for longer reserves that beside the cap, as far as the context goes.
    for (extra_reply, expected) in [(300, 3300), (5000, 3596)] {
        let request = LocalRequest {
            extra_reply,
            ..small(500)
        };
        let lease = supervisor
            .acquire_with("a", "s4/root", request)
            .await
            .unwrap();
        assert_eq!(lease.max_tokens, Some(expected), "{extra_reply} more");
    }

    // No output cap reserves the whole context and sends no `max_tokens`.
    let uncapped = supervisor
        .acquire_with("c", "s5/root", small(100))
        .await
        .unwrap();
    assert_eq!(uncapped.max_tokens, None);
    let c = supervisor
        .loaded()
        .into_iter()
        .find(|m| m.model_id == "c")
        .unwrap();
    assert_eq!(c.pool_reserved_tokens, 4096);
    drop(uncapped);

    // A retry without the cap reserves the whole context too.
    let retry = supervisor
        .acquire_with(
            "a",
            "s6/root",
            LocalRequest {
                uncapped: true,
                ..small(100)
            },
        )
        .await
        .unwrap();
    assert_eq!(retry.max_tokens, None);
}

#[tokio::test]
async fn a_vllm_model_reserves_no_tokens_and_carries_no_cap() {
    let runtimes = Runtimes {
        vllm_available: true,
        ..Runtimes::default()
    };
    let (supervisor, log) = start_with(
        vec![model("hf", Format::Safetensors)],
        settings(),
        64,
        runtimes,
    );
    let mut leases = Vec::new();
    for n in 0..3 {
        let holder = format!("s{n}/root");
        leases.push(
            supervisor
                .acquire_with("hf", &holder, small(1_000_000))
                .await
                .unwrap(),
        );
    }
    assert!(leases.iter().all(|lease| lease.max_tokens.is_none()));
    assert_eq!(supervisor.loaded()[0].pool_reserved_tokens, 0);
    let args = log.args("hf");
    assert!(args.contains("--max-model-len 4096"), "{args}");
}
