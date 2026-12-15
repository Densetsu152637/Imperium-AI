//! Prompt cache, residency policy and budget tests.

use super::*;

#[tokio::test]
async fn the_prompt_cache_is_sized_from_the_ram_left_and_counted() {
    let with_ram = |ram_gib: u64| Hardware {
        ram_available_bytes: ram_gib * GIB,
        ..hardware()
    };
    let start = |ram_gib: u64, requested_mb: u64| {
        let launcher = Arc::new(FakeLauncher::default());
        let launch: Arc<dyn Launcher> = launcher.clone();
        let settings = LlamaCppSettings {
            cache_ram_mb: requested_mb,
            ..settings()
        };
        let supervisor = Supervisor::start(
            vec![model("a", 6)],
            settings,
            Runtimes::default(),
            &with_ram(ram_gib),
            launch,
        );
        (supervisor, launcher)
    };
    let cache_arg = |launcher: &FakeLauncher| {
        let launched = lock(&launcher.launched);
        let args = &launched[0].1;
        let at = args.iter().position(|arg| arg == "--cache-ram").unwrap();
        args[at + 1].clone()
    };
    // Plenty of RAM: the setting applies.
    let (roomy, launcher) = start(32, 8192);
    drop(roomy.acquire("a", "h").await.unwrap());
    assert_eq!(cache_arg(&launcher), "8192");
    assert_eq!(roomy.loaded()[0].ram_bytes, 8192 * 1024 * 1024);
    // Four GiB of RAM: capped to it.
    let (tight, launcher) = start(4, 8192);
    drop(tight.acquire("a", "h").await.unwrap());
    assert_eq!(cache_arg(&launcher), "4096");
    // The setting can turn it off.
    let (off, launcher) = start(32, 0);
    drop(off.acquire("a", "h").await.unwrap());
    assert_eq!(cache_arg(&launcher), "0");
}

#[tokio::test]
async fn the_prompt_cache_leaves_room_for_idle_models_that_stay_loaded() {
    // 12 GiB of RAM; two small models fit beside each other on the 10 GiB GPU.
    let hardware = Hardware {
        ram_available_bytes: 12 * GIB,
        ..hardware()
    };
    let launcher = Arc::new(FakeLauncher::default());
    let launch: Arc<dyn Launcher> = launcher.clone();
    let settings = LlamaCppSettings {
        cache_ram_mb: 8192,
        ..settings()
    };
    let supervisor = Supervisor::start(
        vec![model("first", 2), model("second", 2)],
        settings,
        Runtimes::default(),
        &hardware,
        launch,
    );
    // The first model's cache takes 8 GiB and it goes idle, but stays loaded.
    drop(supervisor.acquire("first", "h").await.unwrap());
    let lease = supervisor.acquire("second", "h").await.unwrap();
    let loaded = supervisor.loaded();
    assert_eq!(loaded.len(), 2, "the idle model was not unloaded");
    // Only 4 GiB of the 12 are left for the second model's cache, not the 8 GiB asked for.
    let launched = lock(&launcher.launched);
    let args = &launched[1].1;
    let at = args.iter().position(|arg| arg == "--cache-ram").unwrap();
    assert_eq!(args[at + 1], "4096");
    let committed: u64 = loaded.iter().map(|model| model.ram_bytes).sum();
    assert!(committed <= 12 * GIB, "{committed} bytes of RAM committed");
    drop(lease);
}

#[tokio::test]
async fn an_idle_model_gives_way_rather_than_a_newcomer_running_on_the_cpu() {
    // 32 GiB of RAM: beside idle "a", "b" would run part of its layers on the CPU, so "a"
    // is swapped out and "b" gets every layer on the GPU.
    let hardware = Hardware {
        ram_available_bytes: 32 * GIB,
        ..hardware()
    };
    let supervisor = Supervisor::start(
        vec![model("a", 4), model("b", 6)],
        settings(),
        Runtimes::default(),
        &hardware,
        Arc::new(FakeLauncher::default()),
    );
    drop(supervisor.acquire("a", "h").await.unwrap());
    let _b = supervisor.acquire("b", "h").await.unwrap();
    let loaded = supervisor.loaded();
    let vram: u64 = loaded.iter().map(|model| model.vram_bytes).sum();
    assert!(vram <= 10 * GIB, "{vram} bytes of VRAM committed");
    assert_eq!(loaded.len(), 1, "a was swapped out");
    assert_eq!(loaded[0].model_id, "b");
    assert!(loaded[0].all_layers_on_gpu);
    assert_eq!(loaded[0].ram_bytes, 0);
}

#[tokio::test]
async fn the_prompt_cache_shrinks_so_two_models_share_the_ram() {
    // No GPU and 12 GiB of RAM: two 4 GiB models fit together, but not beside an 8 GiB
    // prompt cache.
    let hardware = Hardware {
        gpus: Vec::new(),
        ram_available_bytes: 12 * GIB,
        ..hardware()
    };
    let launcher = Arc::new(FakeLauncher::default());
    let settings = LlamaCppSettings {
        cache_ram_mb: 8192,
        ..settings()
    };
    let supervisor = Supervisor::start(
        vec![model("first", 3), model("second", 3)],
        settings,
        Runtimes::default(),
        &hardware,
        launcher.clone(),
    );
    drop(supervisor.acquire("first", "h").await.unwrap());
    // The first model's cache takes the RAM the second needs, so it is restarted.
    drop(supervisor.acquire("second", "h").await.unwrap());
    drop(supervisor.acquire("first", "h").await.unwrap());
    let loaded = supervisor.loaded();
    assert_eq!(
        loaded.len(),
        2,
        "both models stay loaded with smaller caches"
    );
    let committed: u64 = loaded.iter().map(|model| model.ram_bytes).sum();
    assert!(committed <= 12 * GIB, "{committed} bytes of RAM committed");
    // Settled after one restart: using either again loads nothing.
    drop(supervisor.acquire("second", "h").await.unwrap());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn the_runtime_never_unloads_on_its_own() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = Supervisor::start(
        vec![model("a", 6)],
        LlamaCppSettings {
            idle_unload_s: 0,
            ..settings()
        },
        Runtimes::default(),
        &hardware(),
        Arc::clone(&launcher) as Arc<dyn Launcher>,
    );
    drop(supervisor.acquire("a", "holder").await.unwrap());
    // Idle past `idle_unload_s` many times over: only the residency controller may unload
    // it, and none runs here.
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(supervisor.loaded().len(), 1);
    // Told to, it unloads, and says why.
    let mut moves = supervisor.moves();
    supervisor
        .execute(Action::Unload { model: "a".into() }, Reason::Idle)
        .await
        .unwrap();
    assert!(supervisor.loaded().is_empty());
    let moved = moves.try_recv().unwrap();
    assert_eq!(
        (moved.action, moved.reason, moved.ok),
        (Action::Unload { model: "a".into() }, Reason::Idle, true)
    );
}

/// Counts the decisions it is asked for, and decides as the arbiter does.
#[derive(Debug, Default)]
struct Counting {
    decisions: AtomicUsize,
}

impl ResidencyPolicy for Counting {
    fn decide(&self, ask: &LoadAsk<'_>) -> Decision {
        self.decisions.fetch_add(1, Ordering::SeqCst);
        Standard.decide(ask)
    }
}

#[tokio::test]
async fn every_load_asks_the_installed_policy_and_reports_its_reason() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(Arc::clone(&launcher));
    let policy = Arc::new(Counting::default());
    supervisor.set_policy(Arc::clone(&policy) as Arc<dyn ResidencyPolicy>);
    let mut moves = supervisor.moves();
    drop(supervisor.acquire("a", "holder").await.unwrap());
    drop(supervisor.acquire("b", "holder").await.unwrap());
    assert_eq!(policy.decisions.load(Ordering::SeqCst), 2);
    let mut seen = Vec::new();
    while let Ok(moved) = moves.try_recv() {
        seen.push((
            moved.action.name(),
            moved.action.model().map(str::to_string),
            moved.reason,
        ));
    }
    assert_eq!(
        seen,
        [
            ("load", Some("a".to_string()), Reason::Call),
            // "b" does not fit beside "a" (no RAM to spill into).
            ("unload", Some("a".to_string()), Reason::Room),
            ("load", Some("b".to_string()), Reason::Call),
        ]
    );
}

#[tokio::test]
async fn the_budget_is_replaced_when_told_and_reported() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(Arc::clone(&launcher));
    let mut moves = supervisor.moves();
    let smaller = Budget {
        vram_bytes: 4 * GIB,
        ..supervisor.budget()
    };
    assert!(supervisor.set_budget(smaller, Reason::Budget));
    assert!(!supervisor.set_budget(smaller, Reason::Budget), "no change");
    assert_eq!(supervisor.budget(), smaller);
    // The ceilings stay sized against the memory measured at start.
    assert_eq!(supervisor.start_budget().vram_bytes, 10 * GIB);
    // A 6 GiB model no longer fits the GPU; with no RAM it does not fit at all.
    let error = supervisor.acquire("a", "holder").await.unwrap_err();
    assert!(error.contains("not enough memory"), "{error}");
    let moved = moves.try_recv().unwrap();
    assert_eq!(moved.action.name(), "set_budget");
    assert_eq!(moved.reason, Reason::Budget);
}
