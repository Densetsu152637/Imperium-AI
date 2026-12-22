//! A model whose server exits while loading twice with the same cause is flagged unusable, and
//! the failure names another model. The server is a stub that exits on load.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use imperium_api::{LocalModels, UNUSABLE_MODEL_MARKER};
use imperium_config::LlamaCppSettings;
use imperium_local::gguf::GgufInfo;
use imperium_local::hardware::{Gpu, Hardware};
use imperium_local::scan::{Format, LocalModel};
use imperium_local::supervisor::{
    LaunchError, LaunchFuture, LaunchSpec, Launcher, Runtimes, Supervisor,
};

const GIB: u64 = 1024 * 1024 * 1024;
const CAUSE: &str = "check_tensor_dims: tensor 'per_layer_token_embd.weight' not found";

/// Every server exits on load; with `vary`, for a different cause each time.
#[derive(Debug)]
struct ExitsOnLoad {
    launches: AtomicU32,
    vary: bool,
}

impl Launcher for ExitsOnLoad {
    fn launch<'a>(&'a self, _spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        let number = self.launches.fetch_add(1, Ordering::SeqCst);
        let cause = if self.vary {
            format!("{CAUSE} ({number})")
        } else {
            CAUSE.to_string()
        };
        Box::pin(async move {
            Err(LaunchError::exited(
                format!("the model server exited while loading: {cause}"),
                cause,
            ))
        })
    }
}

fn model(id: &str, size_gib: u64) -> LocalModel {
    LocalModel {
        id: id.into(),
        path: PathBuf::from(format!("{id}.gguf")),
        parts: 1,
        size_bytes: size_gib * GIB,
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
        initial_pool: imperium_config::ContextLimit::Tokens(imperium_config::INITIAL_POOL_TOKENS),
        flash_attn: "auto".into(),
        max_output_tokens: 8192,
        max_thinking_tokens: 4096,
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

fn supervisor(vary: bool) -> Arc<Supervisor> {
    let hardware = Hardware {
        gpus: vec![Gpu {
            name: "test".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 24 * GIB,
            vram_free_bytes: 24 * GIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 64 * GIB,
        cpu_cores: 8,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    };
    Supervisor::start(
        vec![model("broken", 6), model("spare", 5)],
        settings(),
        Runtimes::default(),
        &hardware,
        Arc::new(ExitsOnLoad {
            launches: AtomicU32::new(0),
            vary,
        }),
    )
}

#[tokio::test]
async fn two_loads_with_the_same_cause_flag_the_model_and_name_another() {
    let supervisor = supervisor(false);

    let first = supervisor.acquire("broken", "s/root").await.unwrap_err();
    let first = first.to_string();
    assert!(first.contains(CAUSE), "{first}");
    assert!(!first.contains(UNUSABLE_MODEL_MARKER), "{first}");
    assert_eq!(supervisor.unusable_cause("broken"), None);

    let second = supervisor.acquire("broken", "s/root").await.unwrap_err();
    let second = second.to_string();
    assert!(second.contains(CAUSE), "{second}");
    assert!(second.contains(UNUSABLE_MODEL_MARKER), "{second}");
    assert!(second.contains("`spare`"), "{second}");
    assert_eq!(supervisor.unusable_cause("broken").as_deref(), Some(CAUSE));
    assert_eq!(supervisor.unusable_cause("spare"), None);

    // A replaced file is tried afresh.
    supervisor.set_models(vec![model("broken", 7), model("spare", 5)]);
    assert_eq!(supervisor.unusable_cause("broken"), None);
}

#[tokio::test]
async fn loads_that_fail_for_different_causes_do_not_flag_the_model() {
    let supervisor = supervisor(true);
    for _ in 0..3 {
        let error = supervisor.acquire("broken", "s/root").await.unwrap_err();
        assert!(
            !error.to_string().contains(UNUSABLE_MODEL_MARKER),
            "{error}"
        );
    }
    assert_eq!(supervisor.unusable_cause("broken"), None);
}
