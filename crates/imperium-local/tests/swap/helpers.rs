//! Fakes, fixtures and helpers shared by the test sections.

use imperium_api::LocalModels;
use imperium_config::LlamaCppSettings;
use imperium_local::gguf::GgufInfo;
use imperium_local::hardware::{Gpu, Hardware};
use imperium_local::residency::{Move, Reason};
use imperium_local::scan::{Format, LocalModel};
use imperium_local::supervisor::{
    LaunchError, LaunchFuture, LaunchSpec, Launcher, Runtimes, Server, SlotFuture, SlotTransfer,
    StopFuture, Supervisor, SwapDirection, SwapEvent,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

pub(crate) const GIB: u64 = 1024 * 1024 * 1024;
/// How long a fake server takes to start.
pub(crate) const LOAD: Duration = Duration::from_millis(20);

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

/// What the fake servers did and saw.
#[derive(Debug, Default)]
pub(crate) struct Log {
    /// In order: `launch <model>`, `save <model> <slot> <file>`, `stop <model>`,
    /// `restore <model> <slot> <file>`.
    pub(crate) ops: Mutex<Vec<String>>,
    /// Leases held on each model right now.
    pub(crate) in_use: Mutex<HashMap<String, u32>>,
    /// Models stopped while a lease on them was held.
    pub(crate) stopped_in_use: Mutex<Vec<String>>,
    /// Launches that fail quickly before the next one succeeds.
    pub(crate) launch_failures: AtomicU32,
    /// Launches that time out before the next one succeeds.
    pub(crate) launch_timeouts: AtomicU32,
    /// The folder slots are saved to, as llama-server writes them.
    pub(crate) dir: OnceLock<PathBuf>,
    /// How long a save takes, in milliseconds.
    pub(crate) save_ms: AtomicU64,
    /// Raised when a save starts.
    pub(crate) saving: Notify,
    /// Restores never finish.
    pub(crate) hang_restores: AtomicBool,
    /// Raised when a restore starts.
    pub(crate) restoring: Notify,
    /// Launches and stops running right now, and the most there have been at once.
    pub(crate) active: AtomicU32,
    pub(crate) max_active: AtomicU32,
    /// Whether the latest server of each model has exited on its own.
    pub(crate) exited: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

/// Counts a launch or stop as running while it is held.
pub(crate) struct Active<'a>(&'a Log);

impl<'a> Active<'a> {
    pub(crate) fn new(log: &'a Log) -> Self {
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
    pub(crate) fn push(&self, op: String) {
        lock(&self.ops).push(op);
    }

    /// The latest server of `model` exits on its own.
    pub(crate) fn crash(&self, model: &str) {
        lock(&self.exited)[model].store(true, Ordering::SeqCst);
    }

    pub(crate) fn launches(&self) -> usize {
        self.steps()
            .iter()
            .filter(|step| step.starts_with("launch"))
            .count()
    }

    /// The operations without file names.
    pub(crate) fn steps(&self) -> Vec<String> {
        lock(&self.ops)
            .iter()
            .map(|op| op.split(' ').take(3).collect::<Vec<_>>().join(" "))
            .collect()
    }

    /// The slot files on disk.
    pub(crate) fn files(&self) -> Vec<String> {
        let mut files: Vec<String> = std::fs::read_dir(self.dir.get().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".slot"))
            .collect();
        files.sort();
        files
    }

    pub(crate) fn file(&self, prefix: &str) -> String {
        lock(&self.ops)
            .iter()
            .find(|op| op.starts_with(prefix))
            .and_then(|op| op.split(' ').nth(3))
            .unwrap_or_default()
            .to_string()
    }
}

#[derive(Debug)]
pub(crate) struct FakeLauncher {
    pub(crate) log: Arc<Log>,
    pub(crate) slots: tempfile::TempDir,
}

pub(crate) struct FakeServer {
    pub(crate) model: String,
    pub(crate) url: String,
    pub(crate) log: Arc<Log>,
    pub(crate) exited: Arc<AtomicBool>,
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

pub(crate) fn model(id: &str) -> LocalModel {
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

pub(crate) fn settings() -> LlamaCppSettings {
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
        initial_pool: imperium_config::ContextLimit::Tokens(imperium_config::INITIAL_POOL_TOKENS),
        flash_attn: "auto".into(),
        max_output_tokens: 8192,
        models: Default::default(),
        max_thinking_tokens: 4096,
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
pub(crate) fn start(settings: LlamaCppSettings) -> (Arc<Supervisor>, Arc<Log>) {
    start_with_ram(settings, 0)
}

/// A 10 GiB GPU and `ram_gib` of spare RAM, so a model can also run partly on the CPU.
pub(crate) fn start_with_ram(
    settings: LlamaCppSettings,
    ram_gib: u64,
) -> (Arc<Supervisor>, Arc<Log>) {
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
pub(crate) async fn call(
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
pub(crate) async fn subagent(
    supervisor: Arc<Supervisor>,
    log: Arc<Log>,
    holder: String,
) -> Vec<Duration> {
    let _turn = supervisor.attach("worker", &holder);
    let work = Duration::from_millis(20);
    let (first, _) = call(&supervisor, &log, "worker", &holder, work).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    let (second, _) = call(&supervisor, &log, "worker", &holder, work).await;
    vec![first, second]
}

/// Collects swap events with when they happened.
pub(crate) fn record(supervisor: &Supervisor) -> Arc<Mutex<Vec<(Instant, SwapEvent)>>> {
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
pub(crate) fn record_moves(supervisor: &Supervisor) -> Arc<Mutex<Vec<Move>>> {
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
pub(crate) async fn reason_of(moves: &Mutex<Vec<Move>>, action: &str, model: &str) -> Reason {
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

pub(crate) fn swaps(events: &[(Instant, SwapEvent)], direction: SwapDirection) -> Vec<String> {
    events
        .iter()
        .filter(|(_, event)| event.direction == direction)
        .map(|(_, event)| event.model_id.clone())
        .collect()
}

/// Waits for `condition`, up to five seconds.
pub(crate) async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

/// An orchestrator: one call, two subagents on the worker model, a wait for them, one more
/// call. Returns how long each of its and its subagents' calls waited for a slot.
pub(crate) async fn orchestrator(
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

/// Waits until the log has `step`, for work done in the background.
pub(crate) async fn logged(log: &Log, step: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !log.steps().iter().any(|done| done == step) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {step:?} in {:?}", log.steps()));
}

pub(crate) fn quick() -> LlamaCppSettings {
    LlamaCppSettings {
        min_residency_s: 0,
        ..settings()
    }
}

pub(crate) fn restores(log: &Log) -> usize {
    log.steps()
        .iter()
        .filter(|step| step.starts_with("restore emperor"))
        .count()
}
