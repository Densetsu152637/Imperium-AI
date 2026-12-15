//! Stage 2d: subagent-first model swapping on a GPU that holds one model at a time. An
//! orchestrator waiting for its subagents is swapped out with its slots saved, the subagents
//! run, and the orchestrator comes back with its slots restored. llama-server is replaced by
//! in-process fakes that record what they were asked to do; agents are played by the test
//! through the same calls the agent loop makes (attach for a turn, waiting in `await_tasks`, a
//! lease per model call).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use imperium_api::{AcquireError, Availability, LocalModels, LocalRequest, Priority};
use imperium_config::LlamaCppSettings;
use imperium_local::gguf::GgufInfo;
use imperium_local::hardware::{Gpu, Hardware};
use imperium_local::residency::{Action, Move, Reason};
use imperium_local::scan::{Format, LocalModel};
use imperium_local::supervisor::{
    LaunchError, LaunchFuture, LaunchSpec, Launcher, Runtimes, Server, SlotFuture, SlotTransfer,
    StopFuture, Supervisor, SwapDirection, SwapEvent,
};
use tokio::sync::Notify;

const GIB: u64 = 1024 * 1024 * 1024;
/// How long a fake server takes to start.
const LOAD: Duration = Duration::from_millis(20);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

/// What the fake servers did and saw.
#[derive(Debug, Default)]
struct Log {
    /// In order: `launch <model>`, `save <model> <slot> <file>`, `stop <model>`,
    /// `restore <model> <slot> <file>`.
    ops: Mutex<Vec<String>>,
    /// Leases held on each model right now.
    in_use: Mutex<HashMap<String, u32>>,
    /// Models stopped while a lease on them was held.
    stopped_in_use: Mutex<Vec<String>>,
    /// Launches that fail quickly before the next one succeeds.
    launch_failures: AtomicU32,
    /// Launches that time out before the next one succeeds.
    launch_timeouts: AtomicU32,
    /// The folder slots are saved to, as llama-server writes them.
    dir: OnceLock<PathBuf>,
    /// How long a save takes, in milliseconds.
    save_ms: AtomicU64,
    /// Raised when a save starts.
    saving: Notify,
    /// Restores never finish.
    hang_restores: AtomicBool,
    /// Raised when a restore starts.
    restoring: Notify,
    /// Launches and stops running right now, and the most there have been at once.
    active: AtomicU32,
    max_active: AtomicU32,
    /// Whether the latest server of each model has exited on its own.
    exited: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

/// Counts a launch or stop as running while it is held.
struct Active<'a>(&'a Log);

impl<'a> Active<'a> {
    fn new(log: &'a Log) -> Self {
        let now = log.active.fetch_add(1, Ordering::SeqCst) + 1;
        log.max_active.fetch_max(now, Ordering::SeqCst);
        Active(log)
    }
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Log {
    fn push(&self, op: String) {
        lock(&self.ops).push(op);
    }

    /// The latest server of `model` exits on its own.
    fn crash(&self, model: &str) {
        lock(&self.exited)[model].store(true, Ordering::SeqCst);
    }

    fn launches(&self) -> usize {
        self.steps()
            .iter()
            .filter(|step| step.starts_with("launch"))
            .count()
    }

    /// The operations without file names.
    fn steps(&self) -> Vec<String> {
        lock(&self.ops)
            .iter()
            .map(|op| op.split(' ').take(3).collect::<Vec<_>>().join(" "))
            .collect()
    }

    /// The slot files on disk.
    fn files(&self) -> Vec<String> {
        let mut files: Vec<String> = std::fs::read_dir(self.dir.get().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".slot"))
            .collect();
        files.sort();
        files
    }

    fn file(&self, prefix: &str) -> String {
        lock(&self.ops)
            .iter()
            .find(|op| op.starts_with(prefix))
            .and_then(|op| op.split(' ').nth(3))
            .unwrap_or_default()
            .to_string()
    }
}

#[derive(Debug)]
struct FakeLauncher {
    log: Arc<Log>,
    slots: tempfile::TempDir,
}

struct FakeServer {
    model: String,
    url: String,
    log: Arc<Log>,
    exited: Arc<AtomicBool>,
}

impl Server for FakeServer {
    fn base_url(&self) -> &str {
        &self.url
    }

    fn exited(&self) -> Option<String> {
        self.exited
            .load(Ordering::SeqCst)
            .then(|| "the server exited (exit code: 1)".to_string())
    }

    fn save_slot<'a>(&'a self, slot: u32, file: &'a str) -> SlotFuture<'a> {
        Box::pin(async move {
            self.log.saving.notify_one();
            let save_ms = self.log.save_ms.load(Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(save_ms)).await;
            std::fs::write(self.log.dir.get().unwrap().join(file), b"kv").unwrap();
            self.log.push(format!("save {} {slot} {file}", self.model));
            Ok(SlotTransfer {
                tokens: 1000,
                bytes: 1024 * 1024,
            })
        })
    }

    fn erase_slot(&self, slot: u32) -> SlotFuture<'_> {
        Box::pin(async move {
            self.log.push(format!("erase {} {slot}", self.model));
            Ok(SlotTransfer::default())
        })
    }

    /// Takes a moment to exit, so a launch that does not wait for it would come first.
    fn stop(&self) -> StopFuture<'_> {
        Box::pin(async move {
            let _active = Active::new(&self.log);
            if lock(&self.log.in_use)
                .get(&self.model)
                .copied()
                .unwrap_or(0)
                > 0
            {
                lock(&self.log.stopped_in_use).push(self.model.clone());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            self.log.push(format!("stop {}", self.model));
        })
    }

    fn restore_slot<'a>(&'a self, slot: u32, file: &'a str) -> SlotFuture<'a> {
        Box::pin(async move {
            self.log.restoring.notify_one();
            if self.log.hang_restores.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            if !self.log.dir.get().unwrap().join(file).exists() {
                return Err(format!("no file {file}"));
            }
            self.log
                .push(format!("restore {} {slot} {file}", self.model));
            Ok(SlotTransfer {
                tokens: 1000,
                bytes: 1024 * 1024,
            })
        })
    }
}

impl Launcher for FakeLauncher {
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        Box::pin(async move {
            let _active = Active::new(&self.log);
            assert_eq!(
                spec.slot_save_path.as_deref(),
                Some(self.slots.path()),
                "llama-server is told where to save slots"
            );
            self.log.push(format!("launch {}", spec.model_id));
            tokio::time::sleep(LOAD).await;
            let failures = &self.log.launch_failures;
            if failures.load(Ordering::SeqCst) > 0 {
                failures.fetch_sub(1, Ordering::SeqCst);
                return Err("the server exited while loading".into());
            }
            let timeouts = &self.log.launch_timeouts;
            if timeouts.load(Ordering::SeqCst) > 0 {
                timeouts.fetch_sub(1, Ordering::SeqCst);
                return Err(LaunchError::timed_out(
                    "the model did not load in time".into(),
                ));
            }
            let exited = Arc::new(AtomicBool::new(false));
            lock(&self.log.exited).insert(spec.model_id.clone(), Arc::clone(&exited));
            Ok(Box::new(FakeServer {
                model: spec.model_id.clone(),
                url: format!("http://fake/{}/v1", spec.model_id),
                log: Arc::clone(&self.log),
                exited,
            }) as Box<dyn Server>)
        })
    }

    fn slot_dir(&self) -> Option<PathBuf> {
        Some(self.slots.path().to_path_buf())
    }
}

fn model(id: &str) -> LocalModel {
    LocalModel {
        id: id.into(),
        path: PathBuf::from(format!("{id}.gguf")),
        parts: 1,
        size_bytes: 6 * GIB,
        info: GgufInfo {
            block_count: Some(32),
            embedding_length: Some(4096),
            head_count: Some(32),
            head_count_kv: Some(8),
            ..GgufInfo::default()
        },
        mmproj: None,
        repo: None,
        format: Format::Gguf,
    }
}

fn settings() -> LlamaCppSettings {
    LlamaCppSettings {
        backend: "auto".into(),
        custom_path: None,
        find_existing: true,
        auto_install: false,
        update_external: "off".into(),
        check_updates: false,
        prefer_user_build: false,
        idle_unload_s: 900,
        context: 4096.into(),
        parallel: 2,
        cache_type: "f16".into(),
        slots: Some(2),
        pool_tokens: None,
        flash_attn: "auto".into(),
        max_output_tokens: 8192,
        models: Default::default(),
        ram_headroom_mb: 0,
        cache_ram_mb: 0,
        swap_cache_mb: 1024,
        min_residency_s: 30,
        max_swaps_per_min: 6,
        swap_gain: 2.0,
        gpu_rebalance: true,
        max_wait_s: 600,
        extra_args: Vec::new(),
    }
}

/// A 10 GiB GPU and no spare RAM: one of the two 6 GiB models at a time.
fn start(settings: LlamaCppSettings) -> (Arc<Supervisor>, Arc<Log>) {
    start_with_ram(settings, 0)
}

/// A 10 GiB GPU and `ram_gib` of spare RAM, so a model can also run partly on the CPU.
fn start_with_ram(settings: LlamaCppSettings, ram_gib: u64) -> (Arc<Supervisor>, Arc<Log>) {
    let log = Arc::new(Log::default());
    let slots = tempfile::tempdir().unwrap();
    log.dir.set(slots.path().to_path_buf()).unwrap();
    let launcher = Arc::new(FakeLauncher {
        log: Arc::clone(&log),
        slots,
    });
    let hardware = Hardware {
        gpus: vec![Gpu {
            name: "test".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 10 * GIB,
            vram_free_bytes: 10 * GIB,
            driver: None,
        }],
        ram_total_bytes: ram_gib * GIB,
        ram_available_bytes: ram_gib * GIB,
        cpu_cores: 8,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    };
    let supervisor = Supervisor::start(
        vec![model("emperor"), model("worker"), model("helper")],
        settings,
        Runtimes::default(),
        &hardware,
        launcher,
    );
    (supervisor, log)
}

/// One model call: takes a slot, works for `work`, and releases it. Returns how long the call
/// waited for its slot and which slot it got.
async fn call(
    supervisor: &Supervisor,
    log: &Log,
    model: &str,
    holder: &str,
    work: Duration,
) -> (Duration, Option<u32>) {
    let asked = Instant::now();
    let lease = supervisor
        .acquire(model, holder)
        .await
        .unwrap_or_else(|error| panic!("{holder} could not get {model}: {error}"));
    let waited = asked.elapsed();
    *lock(&log.in_use).entry(model.to_string()).or_default() += 1;
    tokio::time::sleep(work).await;
    *lock(&log.in_use).get_mut(model).unwrap() -= 1;
    let slot = lease.slot;
    drop(lease);
    (waited, slot)
}

/// A subagent's turn on the worker model: two calls with a tool run between them.
async fn subagent(supervisor: Arc<Supervisor>, log: Arc<Log>, holder: String) -> Vec<Duration> {
    let _turn = supervisor.attach("worker", &holder);
    let work = Duration::from_millis(20);
    let (first, _) = call(&supervisor, &log, "worker", &holder, work).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    let (second, _) = call(&supervisor, &log, "worker", &holder, work).await;
    vec![first, second]
}

/// Collects swap events with when they happened.
fn record(supervisor: &Supervisor) -> Arc<Mutex<Vec<(Instant, SwapEvent)>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut receiver = supervisor.swap_events();
    let sink = Arc::clone(&events);
    tokio::spawn(async move {
        while let Ok(event) = receiver.recv().await {
            lock(&sink).push((Instant::now(), event));
        }
    });
    events
}

/// Collects every move the supervisor reports.
fn record_moves(supervisor: &Supervisor) -> Arc<Mutex<Vec<Move>>> {
    let moves = Arc::new(Mutex::new(Vec::new()));
    let mut receiver = supervisor.moves();
    let sink = Arc::clone(&moves);
    tokio::spawn(async move {
        while let Ok(moved) = receiver.recv().await {
            lock(&sink).push(moved);
        }
    });
    moves
}

/// Waits until a move `action` (`load`, `unload`, `save_slot`, ...) of `model` was reported, and
/// returns its reason.
async fn reason_of(moves: &Mutex<Vec<Move>>, action: &str, model: &str) -> Reason {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let found = lock(moves)
                .iter()
                .find(|m| m.action.name() == action && m.action.model() == Some(model))
                .map(|m| m.reason);
            if let Some(reason) = found {
                return reason;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {action} of {model} in {:?}", lock(moves)))
}

fn swaps(events: &[(Instant, SwapEvent)], direction: SwapDirection) -> Vec<String> {
    events
        .iter()
        .filter(|(_, event)| event.direction == direction)
        .map(|(_, event)| event.model_id.clone())
        .collect()
}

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

/// Waits for `condition`, up to five seconds.
async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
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

/// An orchestrator: one call, two subagents on the worker model, a wait for them, one more
/// call. Returns how long each of its and its subagents' calls waited for a slot.
async fn orchestrator(
    supervisor: Arc<Supervisor>,
    log: Arc<Log>,
    session: String,
) -> Vec<Duration> {
    let root = format!("{session}/root");
    let _turn = supervisor.attach("emperor", &root);
    let work = Duration::from_millis(30);
    let mut waits = vec![call(&supervisor, &log, "emperor", &root, work).await.0];
    let tasks: Vec<_> = (1..=2)
        .map(|n| {
            tokio::spawn(subagent(
                Arc::clone(&supervisor),
                Arc::clone(&log),
                format!("{session}/t{n}"),
            ))
        })
        .collect();
    {
        let _waiting = supervisor.waiting("emperor", &root);
        for task in tasks {
            waits.extend(task.await.unwrap());
        }
    }
    waits.push(call(&supervisor, &log, "emperor", &root, work).await.0);
    waits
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

/// Waits until the log has `step`, for work done in the background.
async fn logged(log: &Log, step: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !log.steps().iter().any(|done| done == step) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {step:?} in {:?}", log.steps()));
}

fn quick() -> LlamaCppSettings {
    LlamaCppSettings {
        min_residency_s: 0,
        ..settings()
    }
}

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

fn restores(log: &Log) -> usize {
    log.steps()
        .iter()
        .filter(|step| step.starts_with("restore emperor"))
        .count()
}

#[tokio::test]
async fn a_resuming_agent_waits_for_its_own_slot_save_and_restores_what_it_wrote() {
    let (supervisor, log) = start(LlamaCppSettings {
        slots: Some(4),
        ..quick()
    });
    let root = "s/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    // The root waits for a subagent on its own model; saving its slot takes a while.
    log.save_ms.store(200, Ordering::SeqCst);
    let waiting = supervisor.waiting("emperor", root);
    drop(supervisor.acquire("emperor", "s/t1").await.unwrap());
    log.saving.notified().await;
    // A steering message wakes the root while its save is still being written: its call waits
    // for the save and restores it, rather than run without it and have a later call restore
    // the older context over what it built since.
    drop(waiting);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    let steps = log.steps();
    let saved = steps.iter().position(|s| s == "save emperor 0").unwrap();
    let erased = steps.iter().position(|s| s == "erase emperor 0").unwrap();
    let restored = steps
        .iter()
        .position(|s| s.starts_with("restore emperor"))
        .unwrap_or_else(|| panic!("the resumed call restores the save: {steps:?}"));
    assert!(saved < erased && erased < restored, "{steps:?}");
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert_eq!(restores(&log), 1, "{:?}", log.steps());
    assert_eq!(log.files(), Vec::<String>::new());
}

#[tokio::test]
async fn a_yield_planned_while_an_agent_waited_is_dropped_once_it_goes_on() {
    let (supervisor, log) = start(LlamaCppSettings {
        slots: Some(4),
        ..quick()
    });
    let root = "s/root";
    let _turn = supervisor.attach("emperor", root);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    let waiting = supervisor.waiting("emperor", root);
    // The subagent's call plans the root's yield; the root goes on before it runs.
    let subagent = supervisor.acquire("emperor", "s/t1").await.unwrap();
    drop(waiting);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !log.steps().iter().any(|s| s.starts_with("save")),
        "{:?}",
        log.steps()
    );
    drop(subagent);
    let (_, slot) = call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert_eq!(slot, Some(0), "its cached prompt is still in its slot");
    assert_eq!(restores(&log), 0);
}

#[tokio::test]
async fn a_call_that_must_not_load_is_refused_once_its_model_was_swapped_out() {
    let (supervisor, log) = start(quick());
    call(&supervisor, &log, "emperor", "s/root", Duration::ZERO).await;
    // A title finds the emperor loaded...
    assert_eq!(supervisor.availability("emperor"), Availability::Loaded);
    // ...another session's call swaps it out before the title's call...
    call(&supervisor, &log, "worker", "other/root", Duration::ZERO).await;
    let launches = log.launches();
    let title = LocalRequest {
        priority: Priority::Background,
        prompt_tokens: Some(512),
        uncapped: false,
    };
    // ...which is refused instead of loading the emperor back.
    let refused = supervisor
        .acquire_loaded("emperor", "s:title", title)
        .await
        .map(drop);
    assert_eq!(refused, Err(AcquireError::NotLoaded("emperor".into())));
    assert_eq!(log.launches(), launches);
    assert_eq!(supervisor.loaded()[0].model_id, "worker");
    // A model that is loaded serves it.
    let lease = supervisor
        .acquire_loaded("worker", "other:title", title)
        .await
        .unwrap();
    assert!(lease.slot.is_some());
}

#[tokio::test]
async fn a_crashed_server_is_unloaded_with_its_reason_and_loaded_again_by_the_next_call() {
    let (supervisor, log) = start(quick());
    let moves = record_moves(&supervisor);
    let root = "s/root";
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    // A running server is not unloaded as crashed.
    let unload = || Action::Unload {
        model: "emperor".into(),
    };
    assert!(supervisor.execute(unload(), Reason::Crashed).await.is_err());
    log.crash("emperor");
    assert!(supervisor.loaded()[0].crashed);
    // The next call gets no slot on the dead server; it waits until the server is unloaded,
    // then loads it again. A call that must not load is refused.
    let next = tokio::spawn({
        let (supervisor, log) = (Arc::clone(&supervisor), Arc::clone(&log));
        async move { call(&supervisor, &log, "emperor", root, Duration::ZERO).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!next.is_finished());
    assert_eq!(
        supervisor
            .acquire_loaded("emperor", "s:title", LocalRequest::default())
            .await
            .map(drop),
        Err(AcquireError::NotLoaded("emperor".into()))
    );
    supervisor.execute(unload(), Reason::Crashed).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), next)
        .await
        .expect("the call loads the model again")
        .unwrap();
    assert_eq!(log.launches(), 2);
    assert!(!supervisor.loaded()[0].crashed);
    let crashed = lock(&moves)
        .iter()
        .find(|m| m.action == unload())
        .cloned()
        .expect("the unload is reported");
    assert_eq!(crashed.reason, Reason::Crashed);
    assert!(crashed.detail.unwrap().contains("exited"));
    // Nothing could be saved from it.
    assert!(!log.steps().iter().any(|s| s.starts_with("save")));
}

#[tokio::test(start_paused = true)]
async fn a_server_that_keeps_crashing_is_loaded_again_only_after_a_backoff() {
    let (supervisor, log) = start(quick());
    let root = "s/root";
    let crash = || async {
        log.crash("emperor");
        supervisor
            .execute(
                Action::Unload {
                    model: "emperor".into(),
                },
                Reason::Crashed,
            )
            .await
            .unwrap();
    };
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    // The first crash: loaded again at once.
    crash().await;
    let crashed = tokio::time::Instant::now();
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert!(crashed.elapsed() < Duration::from_secs(1));
    // Again soon after: it stays down 5 s.
    crash().await;
    let crashed = tokio::time::Instant::now();
    let early =
        tokio::time::timeout(Duration::from_secs(4), supervisor.acquire("emperor", root)).await;
    assert!(early.is_err(), "loaded again during the backoff");
    assert_eq!(log.launches(), 2);
    call(&supervisor, &log, "emperor", root, Duration::ZERO).await;
    assert!(crashed.elapsed() >= Duration::from_secs(5));
    assert_eq!(log.launches(), 3);
}
