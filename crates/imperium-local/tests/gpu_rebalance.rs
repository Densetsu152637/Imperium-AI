//! GPU offload rebalancing: a running model that started with layers on the CPU restarts with
//! more (or all) on the GPU once VRAM frees up, after its calls drained, and never moves layers
//! off the GPU. llama-server is replaced by in-process fakes and the free VRAM by the budget
//! the residency controller would set from its reading.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use imperium_api::LocalModels;
use imperium_config::LlamaCppSettings;
use imperium_local::gguf::GgufInfo;
use imperium_local::hardware::{Gpu, Hardware};
use imperium_local::residency::{Action, Reason};
use imperium_local::scan::{Format, LocalModel};
use imperium_local::supervisor::{
    GpuUpgrade, LaunchFuture, LaunchSpec, Launcher, Runtimes, Server, SlotFuture, SlotTransfer,
    StopFuture, Supervisor,
};

const GIB: u64 = 1024 * 1024 * 1024;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

#[derive(Debug, Default)]
struct Log {
    /// `(model, gpu layers)` of each launch, the layers as llama-server is told (999 for all).
    launched: Mutex<Vec<(String, u32)>>,
    stopped: Mutex<Vec<String>>,
    /// Launches asking for more than this many layers fail, as an out-of-memory start does.
    refuse_above: Mutex<Option<u32>>,
    refused_all: AtomicBool,
    /// A launch of every layer waits for [`Log::release`] while this is set.
    hold_full: AtomicBool,
    release: tokio::sync::Notify,
    /// In order: `save <model> <file>` and `restore <model> <file>` of slots.
    slot_ops: Mutex<Vec<String>>,
}

impl Log {
    fn layers(&self) -> Vec<u32> {
        lock(&self.launched).iter().map(|(_, n)| *n).collect()
    }
}

#[derive(Debug)]
struct FakeLauncher {
    log: Arc<Log>,
    /// Where slots are saved; none: they are not.
    slots: Option<tempfile::TempDir>,
}

struct Running {
    model: String,
    log: Arc<Log>,
}

impl Server for Running {
    fn base_url(&self) -> &str {
        "http://127.0.0.1:1"
    }

    fn stop(&self) -> StopFuture<'_> {
        Box::pin(async move { lock(&self.log.stopped).push(self.model.clone()) })
    }

    fn save_slot<'a>(&'a self, _slot: u32, file: &'a str) -> SlotFuture<'a> {
        Box::pin(async move {
            lock(&self.log.slot_ops).push(format!("save {} {file}", self.model));
            Ok(SlotTransfer {
                tokens: 10,
                bytes: 1024,
            })
        })
    }

    fn restore_slot<'a>(&'a self, _slot: u32, file: &'a str) -> SlotFuture<'a> {
        Box::pin(async move {
            lock(&self.log.slot_ops).push(format!("restore {} {file}", self.model));
            Ok(SlotTransfer {
                tokens: 10,
                bytes: 1024,
            })
        })
    }
}

fn layers_in(args: &[String]) -> u32 {
    let at = args.iter().position(|a| a == "--n-gpu-layers").unwrap();
    args[at + 1].parse().unwrap()
}

impl Launcher for FakeLauncher {
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        Box::pin(async move {
            let layers = layers_in(&spec.args());
            lock(&self.log.launched).push((spec.model_id.clone(), layers));
            if layers == 999 && self.log.hold_full.load(Ordering::SeqCst) {
                self.log.release.notified().await;
            }
            if lock(&self.log.refuse_above).is_some_and(|most| layers > most) {
                self.log.refused_all.store(true, Ordering::SeqCst);
                return Err("out of memory".into());
            }
            Ok(Box::new(Running {
                model: spec.model_id.clone(),
                log: Arc::clone(&self.log),
            }) as Box<dyn Server>)
        })
    }

    fn slot_dir(&self) -> Option<PathBuf> {
        self.slots.as_ref().map(|dir| dir.path().to_path_buf())
    }
}

/// A 6 GiB model of 8 layers.
fn model(id: &str) -> LocalModel {
    LocalModel {
        id: id.into(),
        path: PathBuf::from(format!("{id}.gguf")),
        parts: 1,
        size_bytes: 6 * GIB,
        info: GgufInfo {
            block_count: Some(8),
            embedding_length: Some(1024),
            head_count: Some(8),
            head_count_kv: Some(2),
            ..GgufInfo::default()
        },
        mmproj: None,
        repo: None,
        format: Format::Gguf,
    }
}

fn settings(gpu_rebalance: bool, swap_cache_mb: u64) -> LlamaCppSettings {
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
        slots: None,
        pool_tokens: None,
        initial_pool: imperium_config::ContextLimit::Tokens(imperium_config::INITIAL_POOL_TOKENS),
        flash_attn: "auto".into(),
        max_output_tokens: 256,
        models: BTreeMap::new(),
        max_thinking_tokens: 4096,
        ram_headroom_mb: 0,
        cache_ram_mb: 0,
        swap_cache_mb,
        min_residency_s: 0,
        max_swaps_per_min: 100,
        swap_gain: 2.0,
        gpu_rebalance,
        max_wait_s: 600,
        extra_args: Vec::new(),
    }
}

/// A supervisor with one model on a GPU of `vram_gib`, with plenty of RAM for the rest.
fn start(vram_gib: u64, gpu_rebalance: bool) -> (Arc<Supervisor>, Arc<Log>) {
    start_with(vec![model("a")], vram_gib, gpu_rebalance, false, 0)
}

/// A supervisor serving `models`, with slots saved to a folder when `slots`.
fn start_with(
    models: Vec<LocalModel>,
    vram_gib: u64,
    gpu_rebalance: bool,
    slots: bool,
    min_residency_s: u64,
) -> (Arc<Supervisor>, Arc<Log>) {
    let log = Arc::new(Log::default());
    let hardware = Hardware {
        gpus: vec![Gpu {
            name: "test".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 64 * GIB,
            vram_free_bytes: vram_gib * GIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 64 * GIB,
        cpu_cores: 8,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    };
    let launcher = Arc::new(FakeLauncher {
        log: Arc::clone(&log),
        slots: slots.then(|| tempfile::tempdir().unwrap()),
    });
    let supervisor = Supervisor::start(
        models,
        LlamaCppSettings {
            min_residency_s,
            ..settings(gpu_rebalance, if slots { 1024 } else { 0 })
        },
        Runtimes::default(),
        &hardware,
        launcher,
    );
    // These tests upgrade a model right after loading it; the dwell has a test of its own.
    supervisor.set_promote_dwell(Duration::ZERO);
    (supervisor, log)
}

/// What the controller does when the free VRAM it reads changes.
async fn free_vram(supervisor: &Supervisor, gib: u64) {
    let ram = supervisor.raw_budget().ram_bytes;
    supervisor
        .execute(
            Action::SetBudget {
                vram_bytes: gib * GIB,
                ram_bytes: ram,
            },
            Reason::Budget,
        )
        .await
        .unwrap();
}

/// [`Supervisor::rebalance_gpu`], then until a model it restarted is loaded again: the reload
/// runs in the background, so the controller's tick is not held up behind it.
async fn rebalance(supervisor: &Supervisor) -> Vec<GpuUpgrade> {
    let upgrades = supervisor.rebalance_gpu().await;
    for _ in 0..1000 {
        if !supervisor.loaded().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    upgrades
}

fn on_gpu(supervisor: &Supervisor) -> u32 {
    let loaded = supervisor.loaded();
    if loaded[0].all_layers_on_gpu {
        999
    } else {
        loaded[0].gpu_layers
    }
}

async fn partly_loaded(vram_gib: u64) -> (Arc<Supervisor>, Arc<Log>, u32) {
    started_partly(start(vram_gib, true)).await
}

async fn started_partly(
    (supervisor, log): (Arc<Supervisor>, Arc<Log>),
) -> (Arc<Supervisor>, Arc<Log>, u32) {
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    let layers = on_gpu(&supervisor);
    assert!(
        (1..8).contains(&layers),
        "the model should start with some layers on the GPU, not {layers}"
    );
    (supervisor, log, layers)
}

#[tokio::test]
async fn a_model_gets_all_its_layers_once_the_vram_frees_up() {
    let (supervisor, log, before) = partly_loaded(4).await;
    assert_eq!(log.layers(), vec![before]);

    free_vram(&supervisor, 32).await;
    let upgrades = rebalance(&supervisor).await;

    assert_eq!(upgrades.len(), 1);
    assert_eq!(
        (upgrades[0].from_layers, upgrades[0].to_layers),
        (before, 8)
    );
    assert_eq!(log.layers(), vec![before, 999]);
    assert_eq!(*lock(&log.stopped), vec!["a".to_string()]);
    let loaded = supervisor.loaded();
    assert!(loaded[0].all_layers_on_gpu, "{loaded:?}");
}

#[tokio::test(start_paused = true)]
async fn a_model_is_not_restarted_right_after_its_load() {
    let (supervisor, log) = start(4, true);
    supervisor.set_promote_dwell(imperium_local::elastic::GROW_DWELL);
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    free_vram(&supervisor, 32).await;
    assert!(rebalance(&supervisor).await.is_empty());
    assert_eq!(log.layers().len(), 1);

    tokio::time::advance(imperium_local::elastic::GROW_DWELL).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1);
    assert_eq!(log.layers().last(), Some(&999));
}

#[tokio::test]
async fn running_calls_finish_before_the_restart_and_new_ones_wait_without_failing() {
    let (supervisor, log, before) = partly_loaded(4).await;
    let running = supervisor.acquire("a", "s/one").await.unwrap();
    free_vram(&supervisor, 32).await;

    let upgrades = rebalance(&supervisor).await;
    assert_eq!(upgrades.len(), 1);
    // Its call is still running: the server is untouched and a new call waits.
    assert_eq!(log.layers(), vec![before]);
    assert!(lock(&log.stopped).is_empty());
    let waiting = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("a", "s/two").await.map(drop) })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished(), "a new call must wait for the drain");
    assert_eq!(log.layers(), vec![before]);

    drop(running);
    rebalance(&supervisor).await;
    waiting.await.unwrap().expect("the waiting call is served");
    assert_eq!(log.layers(), vec![before, 999]);
    assert!(supervisor.loaded()[0].all_layers_on_gpu);
}

#[tokio::test(start_paused = true)]
async fn a_model_is_upgraded_at_most_once_every_five_minutes() {
    let (supervisor, log, before) = partly_loaded(3).await;

    free_vram(&supervisor, 5).await;
    let first = rebalance(&supervisor).await;
    assert_eq!(first.len(), 1, "from {before} layers");
    let middle = on_gpu(&supervisor);
    assert!(middle > before && middle < 999, "{before} -> {middle}");

    free_vram(&supervisor, 32).await;
    assert!(rebalance(&supervisor).await.is_empty());
    assert_eq!(log.layers().len(), 2);

    tokio::time::advance(Duration::from_secs(5 * 60 + 1)).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1);
    assert_eq!(log.layers().last(), Some(&999));
}

#[tokio::test]
async fn layers_are_never_moved_off_the_gpu_here() {
    let (supervisor, log, before) = partly_loaded(5).await;
    free_vram(&supervisor, 3).await;
    assert!(rebalance(&supervisor).await.is_empty());
    assert_eq!(on_gpu(&supervisor), before);
    assert_eq!(log.layers(), vec![before]);

    // Nor when it already runs entirely on the GPU and the memory shrinks.
    free_vram(&supervisor, 32).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1);
    free_vram(&supervisor, 2).await;
    assert!(rebalance(&supervisor).await.is_empty());
    assert!(supervisor.loaded()[0].all_layers_on_gpu);
}

#[tokio::test]
async fn nothing_moves_when_the_setting_is_off() {
    let (supervisor, log) = start(4, false);
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    free_vram(&supervisor, 32).await;
    assert!(rebalance(&supervisor).await.is_empty());
    assert_eq!(log.layers().len(), 1);
    assert!(!supervisor.loaded()[0].all_layers_on_gpu);
}

#[tokio::test]
async fn a_refused_restart_falls_back_to_the_old_layer_count_and_waits_before_retrying() {
    let (supervisor, log, before) = partly_loaded(4).await;
    *lock(&log.refuse_above) = Some(before);
    free_vram(&supervisor, 32).await;

    let upgrades = rebalance(&supervisor).await;
    assert_eq!(upgrades.len(), 1);
    assert!(log.refused_all.load(Ordering::SeqCst));
    // The refused start, then the one that works: the model runs as it did before.
    assert_eq!(log.layers().last(), Some(&before), "{:?}", log.layers());
    assert_eq!(supervisor.loaded().len(), 1);
    assert_eq!(on_gpu(&supervisor), before);

    // And it is not tried again at once.
    free_vram(&supervisor, 33).await;
    assert!(rebalance(&supervisor).await.is_empty());
}

#[tokio::test]
async fn an_idle_model_that_already_has_every_layer_on_the_gpu_is_left_alone() {
    let (supervisor, log) = start(32, true);
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    free_vram(&supervisor, 40).await;
    assert!(rebalance(&supervisor).await.is_empty());
    assert_eq!(log.layers().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn calls_that_do_not_drain_put_the_upgrade_off_for_the_cooldown_and_then_longer() {
    let (supervisor, log, before) = partly_loaded(4).await;
    let _one = supervisor.acquire("a", "s/one").await.unwrap();
    free_vram(&supervisor, 32).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1);

    // The call outlives the drain: the upgrade is given up and new calls are served again.
    tokio::time::advance(Duration::from_secs(61)).await;
    assert!(rebalance(&supervisor).await.is_empty());
    let _two = tokio::time::timeout(Duration::from_secs(1), supervisor.acquire("a", "s/two"))
        .await
        .expect("admission is restored once the drain is given up")
        .unwrap();
    assert_eq!(log.layers(), vec![before]);

    // Not tried again after a minute, nor before the whole cooldown has passed.
    tokio::time::advance(Duration::from_secs(4 * 60)).await;
    assert!(
        rebalance(&supervisor).await.is_empty(),
        "inside the cooldown"
    );
    tokio::time::advance(Duration::from_secs(61)).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1, "after it");

    // Failing again doubles the wait.
    tokio::time::advance(Duration::from_secs(61)).await;
    assert!(rebalance(&supervisor).await.is_empty());
    tokio::time::advance(Duration::from_secs(9 * 60)).await;
    assert!(
        rebalance(&supervisor).await.is_empty(),
        "inside the doubled cooldown"
    );
    tokio::time::advance(Duration::from_secs(61)).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1, "after it");
    assert_eq!(log.layers(), vec![before], "the model never restarted");
}

#[tokio::test]
async fn an_upgrade_is_called_off_when_the_memory_is_gone_by_the_time_the_calls_drain() {
    let (supervisor, log, before) = partly_loaded(4).await;
    let running = supervisor.acquire("a", "s/one").await.unwrap();
    free_vram(&supervisor, 32).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1);
    let waiting = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("a", "s/two").await.map(drop) })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished());

    // Something else takes the memory while the calls drain.
    free_vram(&supervisor, 3).await;
    drop(running);
    rebalance(&supervisor).await;

    // No restart, not fewer layers: the model runs as it did, and the waiting call is served.
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the waiting call is released")
        .unwrap()
        .unwrap();
    assert_eq!(log.layers(), vec![before]);
    assert!(lock(&log.stopped).is_empty());
    assert_eq!(on_gpu(&supervisor), before);

    // It counts as an attempt: the memory coming back does not start another at once.
    free_vram(&supervisor, 32).await;
    assert!(rebalance(&supervisor).await.is_empty());
}

#[tokio::test]
async fn a_settings_change_while_the_calls_drain_does_not_strand_the_waiting_calls() {
    let (supervisor, log, before) = partly_loaded(4).await;
    let running = supervisor.acquire("a", "s/one").await.unwrap();
    free_vram(&supervisor, 32).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1);
    let waiting = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("a", "s/two").await.map(drop) })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;

    supervisor.set_model_settings(BTreeMap::new());
    drop(running);
    rebalance(&supervisor).await;

    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the waiting call is not left spinning")
        .unwrap()
        .unwrap();
    assert_eq!(log.layers(), vec![before, 999]);
    assert!(supervisor.loaded()[0].all_layers_on_gpu);
}

#[tokio::test]
async fn saved_slots_come_back_after_an_upgrade() {
    let (supervisor, log, _) = started_partly(start_with(vec![model("a")], 4, true, true, 0)).await;
    let _turn = supervisor.attach("a", "s/root");
    drop(supervisor.acquire("a", "s/root").await.unwrap());

    free_vram(&supervisor, 32).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1);
    assert!(supervisor.loaded()[0].all_layers_on_gpu);
    assert_eq!(
        lock(&log.slot_ops).len(),
        1,
        "the slot is saved before the restart: {:?}",
        lock(&log.slot_ops)
    );
    assert!(lock(&log.slot_ops)[0].starts_with("save a "));

    drop(supervisor.acquire("a", "s/root").await.unwrap());
    let ops = lock(&log.slot_ops).clone();
    assert_eq!(ops.len(), 2, "{ops:?}");
    assert!(ops[1].starts_with("restore a "), "{ops:?}");
    assert_eq!(
        ops[0].split(' ').nth(2),
        ops[1].split(' ').nth(2),
        "the same file"
    );
}

#[tokio::test]
async fn the_vision_projector_counts_against_the_vram_an_upgrade_may_take() {
    let dir = tempfile::tempdir().unwrap();
    let projector = dir.path().join("mmproj-a-BF16.gguf");
    std::fs::File::create(&projector)
        .unwrap()
        .set_len(2 * GIB)
        .unwrap();
    let to_layers = |with: bool| {
        let projector = projector.clone();
        async move {
            let mut a = model("a");
            a.mmproj = with.then_some(projector);
            let (supervisor, _, _) = started_partly(start_with(vec![a], 5, true, false, 0)).await;
            free_vram(&supervisor, 8).await;
            let upgrades = rebalance(&supervisor).await;
            assert_eq!(upgrades.len(), 1, "with: {with}");
            (upgrades[0].to_layers, supervisor.loaded()[0].vram_bytes)
        }
    };
    let (plain, _) = to_layers(false).await;
    let (seeing, vram) = to_layers(true).await;
    assert_eq!(plain, 8, "without a projector everything fits in 8 GiB");
    assert!(seeing < 8, "the projector takes room too: {seeing} layers");
    assert!(vram <= 8 * GIB, "{vram} bytes planned, projector included");
}

#[tokio::test]
async fn an_upgrade_is_called_off_when_a_call_waits_to_load_another_model() {
    // b is so large that it fits only once a has gone: it waits while a is busy.
    let big = LocalModel {
        size_bytes: 63 * GIB,
        ..model("b")
    };
    let (supervisor, log, _before) =
        started_partly(start_with(vec![model("a"), big], 4, true, false, 600)).await;
    let running = supervisor.acquire("a", "s/one").await.unwrap();
    free_vram(&supervisor, 8).await;
    assert_eq!(rebalance(&supervisor).await.len(), 1);

    // A call for a model that is not loaded arrives while a's calls drain, and waits.
    let other = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("b", "s/two").await.map(drop) })
    };
    let again = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("a", "s/three").await.map(drop) })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!other.is_finished(), "the call for b waits");
    assert!(!again.is_finished(), "the call for a waits for the drain");

    drop(running);
    rebalance(&supervisor).await;

    // a is not restarted for the memory b may take, and the call waiting for it is served.
    tokio::time::timeout(Duration::from_secs(5), again)
        .await
        .expect("the waiting call is released")
        .unwrap()
        .unwrap();
    let launched = lock(&log.launched).clone();
    assert_eq!(
        launched
            .iter()
            .map(|(m, _)| m.as_str())
            .take(2)
            .collect::<Vec<_>>(),
        vec!["a", "b"],
        "the call waiting for b gets the memory, not a's upgrade: {launched:?}"
    );
    tokio::time::timeout(Duration::from_secs(5), other)
        .await
        .expect("the call for b is served")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn the_controller_is_not_held_up_while_an_upgraded_model_loads_again() {
    let (supervisor, log, _) = partly_loaded(4).await;
    log.hold_full.store(true, Ordering::SeqCst);
    free_vram(&supervisor, 32).await;

    // The reload waits (a slow start, a slot taken): the controller's look still returns, so
    // its tick can unload crashed and idle models meanwhile.
    let upgrades = tokio::time::timeout(Duration::from_secs(2), supervisor.rebalance_gpu())
        .await
        .expect("the look does not wait for the reload");
    assert_eq!(upgrades.len(), 1);
    assert!(supervisor.loaded().is_empty(), "still starting");

    log.release.notify_one();
    for _ in 0..1000 {
        if !supervisor.loaded().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(supervisor.loaded()[0].all_layers_on_gpu);
}
