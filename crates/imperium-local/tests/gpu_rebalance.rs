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
    LaunchFuture, LaunchSpec, Launcher, Runtimes, Server, StopFuture, Supervisor,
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
}

impl Log {
    fn layers(&self) -> Vec<u32> {
        lock(&self.launched).iter().map(|(_, n)| *n).collect()
    }
}

#[derive(Debug)]
struct FakeLauncher {
    log: Arc<Log>,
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

fn settings(gpu_rebalance: bool) -> LlamaCppSettings {
    LlamaCppSettings {
        backend: "auto".into(),
        custom_path: None,
        find_existing: true,
        auto_install: false,
        update_external: "off".into(),
        check_updates: false,
        idle_unload_s: 900,
        context: 4096.into(),
        parallel: 2,
        cache_type: "f16".into(),
        slots: None,
        pool_tokens: None,
        flash_attn: "auto".into(),
        max_output_tokens: 256,
        models: BTreeMap::new(),
        ram_headroom_mb: 0,
        cache_ram_mb: 0,
        swap_cache_mb: 0,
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
    });
    let supervisor = Supervisor::start(
        vec![model("a")],
        settings(gpu_rebalance),
        Runtimes::default(),
        &hardware,
        launcher,
    );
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

fn on_gpu(supervisor: &Supervisor) -> u32 {
    let loaded = supervisor.loaded();
    if loaded[0].all_layers_on_gpu {
        999
    } else {
        loaded[0].gpu_layers
    }
}

async fn partly_loaded(vram_gib: u64) -> (Arc<Supervisor>, Arc<Log>, u32) {
    let (supervisor, log) = start(vram_gib, true);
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
    let upgrades = supervisor.rebalance_gpu().await;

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

#[tokio::test]
async fn running_calls_finish_before_the_restart_and_new_ones_wait_without_failing() {
    let (supervisor, log, before) = partly_loaded(4).await;
    let running = supervisor.acquire("a", "s/one").await.unwrap();
    free_vram(&supervisor, 32).await;

    let upgrades = supervisor.rebalance_gpu().await;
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
    supervisor.rebalance_gpu().await;
    waiting.await.unwrap().expect("the waiting call is served");
    assert_eq!(log.layers(), vec![before, 999]);
    assert!(supervisor.loaded()[0].all_layers_on_gpu);
}

#[tokio::test(start_paused = true)]
async fn a_model_is_upgraded_at_most_once_every_five_minutes() {
    let (supervisor, log, before) = partly_loaded(3).await;

    free_vram(&supervisor, 5).await;
    let first = supervisor.rebalance_gpu().await;
    assert_eq!(first.len(), 1, "from {before} layers");
    let middle = on_gpu(&supervisor);
    assert!(middle > before && middle < 999, "{before} -> {middle}");

    free_vram(&supervisor, 32).await;
    assert!(supervisor.rebalance_gpu().await.is_empty());
    assert_eq!(log.layers().len(), 2);

    tokio::time::advance(Duration::from_secs(5 * 60 + 1)).await;
    assert_eq!(supervisor.rebalance_gpu().await.len(), 1);
    assert_eq!(log.layers().last(), Some(&999));
}

#[tokio::test]
async fn layers_are_never_moved_off_the_gpu_here() {
    let (supervisor, log, before) = partly_loaded(5).await;
    free_vram(&supervisor, 3).await;
    assert!(supervisor.rebalance_gpu().await.is_empty());
    assert_eq!(on_gpu(&supervisor), before);
    assert_eq!(log.layers(), vec![before]);

    // Nor when it already runs entirely on the GPU and the memory shrinks.
    free_vram(&supervisor, 32).await;
    assert_eq!(supervisor.rebalance_gpu().await.len(), 1);
    free_vram(&supervisor, 2).await;
    assert!(supervisor.rebalance_gpu().await.is_empty());
    assert!(supervisor.loaded()[0].all_layers_on_gpu);
}

#[tokio::test]
async fn nothing_moves_when_the_setting_is_off() {
    let (supervisor, log) = start(4, false);
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    free_vram(&supervisor, 32).await;
    assert!(supervisor.rebalance_gpu().await.is_empty());
    assert_eq!(log.layers().len(), 1);
    assert!(!supervisor.loaded()[0].all_layers_on_gpu);
}

#[tokio::test]
async fn a_refused_restart_falls_back_to_the_old_layer_count_and_waits_before_retrying() {
    let (supervisor, log, before) = partly_loaded(4).await;
    *lock(&log.refuse_above) = Some(before);
    free_vram(&supervisor, 32).await;

    let upgrades = supervisor.rebalance_gpu().await;
    assert_eq!(upgrades.len(), 1);
    assert!(log.refused_all.load(Ordering::SeqCst));
    // The refused start, then the one that works: the model runs as it did before.
    assert_eq!(log.layers().last(), Some(&before), "{:?}", log.layers());
    assert_eq!(supervisor.loaded().len(), 1);
    assert_eq!(on_gpu(&supervisor), before);

    // And it is not tried again at once.
    free_vram(&supervisor, 33).await;
    assert!(supervisor.rebalance_gpu().await.is_empty());
}

#[tokio::test]
async fn an_idle_model_that_already_has_every_layer_on_the_gpu_is_left_alone() {
    let (supervisor, log) = start(32, true);
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    free_vram(&supervisor, 40).await;
    assert!(supervisor.rebalance_gpu().await.is_empty());
    assert_eq!(log.layers().len(), 1);
}
