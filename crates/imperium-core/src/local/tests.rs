use std::time::Duration;

use imperium_api::LocalModels;
use imperium_config::{Config, Layer, Source};
use imperium_local::gguf::GgufInfo;
use imperium_local::hardware::Gpu;
use imperium_local::scan::LocalModel;
use imperium_local::supervisor::{LaunchFuture, LaunchSpec, Launcher, Server};

use super::*;

#[test]
fn a_server_never_starts_docker_mode_vllm() {
    use imperium_local::vllm_env::{DEFAULT_COMMAND, Launch};
    let docker = || Launch::Docker {
        docker: PathBuf::from("docker"),
        image: "vllm/vllm-openai:v0.11.0".into(),
    };
    assert_eq!(
        vllm_launch(docker(), true),
        Launch::Command(PathBuf::from(DEFAULT_COMMAND))
    );
    assert_eq!(vllm_launch(docker(), false), docker());
    let command = Launch::Command(PathBuf::from("/opt/vllm/bin/vllm"));
    assert_eq!(vllm_launch(command.clone(), true), command);
}

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug)]
struct FakeLauncher;

struct FakeServer(String);

impl Server for FakeServer {
    fn base_url(&self) -> &str {
        &self.0
    }
}

impl Launcher for FakeLauncher {
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        Box::pin(async move {
            Ok(
                Box::new(FakeServer(format!("http://fake/{}/v1", spec.model_id)))
                    as Box<dyn Server>,
            )
        })
    }
}

fn model(id: &str, gib: u64) -> LocalModel {
    LocalModel {
        id: id.into(),
        path: PathBuf::from(format!("{id}.gguf")),
        parts: 1,
        size_bytes: gib * GIB,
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

fn settings(table: &str) -> Settings {
    Config::from_layers([
        Layer::defaults(),
        Layer::new(Source::User("u".into()), table.parse().unwrap()),
    ])
    .settings()
    .unwrap()
}

#[test]
fn cpu_lane_pins_come_from_the_model_table() {
    let settings = settings(
        r#"
        [[models.catalog]]
        id = "critic"
        spec = "llamacpp:qwen3-30b"
        location = "local"
        tier = "strong"
        placement = "cpu"
        parallel = 2
        context = 32768
        max_wait_s = 7200

        [[models.catalog]]
        id = "lane"
        spec = "llamacpp:consul"
        location = "local"
        tier = "strong"
        placement = "cpu"

        [[models.catalog]]
        id = "coder"
        spec = "llamacpp:coder"
        location = "local"
        tier = "standard"
        "#,
    );
    assert_eq!(
        cpu_pins(&settings),
        HashMap::from([
            (
                "qwen3-30b".to_string(),
                CpuLane {
                    slots: 2,
                    context: Some(32768),
                    max_wait_s: Some(7200),
                }
            ),
            ("consul".to_string(), CpuLane::default()),
        ])
    );
}

#[tokio::test]
async fn cpu_lane_listing_reports_the_lane_and_the_measured_speed() {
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
        cpu_cores: 16,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    };
    let settings = settings("");
    let supervisor = Supervisor::start(
        vec![model("coder", 6), model("critic", 18)],
        settings.runtime.llamacpp.clone(),
        Runtimes::default(),
        &hardware,
        Arc::new(FakeLauncher),
    );
    supervisor.set_cpu_pinned(HashMap::from([("critic".to_string(), CpuLane::default())]));
    let runtime = LocalRuntime {
        residency: ResidencyController::new(&supervisor, None),
        supervisor: Arc::clone(&supervisor),
        scanned: Mutex::new((Vec::new(), Vec::new())),
        hardware,
        server: Arc::new(Mutex::new(("cpu".into(), PathBuf::from("llama-server")))),
        launcher: None,
        vllm_available: VLLM_NATIVE,
        ncm_data: None,
        tuning: Arc::new(tune::Tuning::new(None)),
    };
    let row = |listing: &LocalModelListResult, id: &str| {
        listing
            .models
            .iter()
            .find(|row| row.id == id)
            .cloned()
            .unwrap()
    };

    let listing = runtime.listing();
    let (coder, critic) = (row(&listing, "coder"), row(&listing, "critic"));
    assert_eq!(coder.placement, "gpu");
    assert!(!coder.cpu_lane);
    assert_eq!(
        (critic.placement.as_str(), critic.gpu_layers),
        ("cpu", Some(0))
    );
    assert!(critic.cpu_lane);
    assert_eq!(critic.slots, 1, "a lane serves one call at a time");
    assert_eq!(
        coder.slots,
        settings.runtime.llamacpp.default_launch().slots,
        "a model without settings gets the default slots, not `parallel`"
    );
    // The default context is `auto`: a model whose header does not say what it was trained
    // for gets a modest ceiling, and the default `initial_pool = "auto"` starts the pool at
    // that ceiling, so one agent never makes it grow.
    assert!(coder.context_auto);
    assert_eq!(
        (coder.context, coder.pool_tokens, coder.pool_reserved_tokens),
        (
            Some(imperium_local::context::UNKNOWN_TRAINED_CONTEXT),
            imperium_local::context::UNKNOWN_TRAINED_CONTEXT,
            0
        )
    );
    assert_eq!((coder.tokens_per_s, critic.tokens_per_s), (None, None));

    // A call that finished on the lane: 120 tokens generated over 10 s.
    let lease = supervisor.acquire("critic", "reviewer").await.unwrap();
    supervisor.record_throughput("critic", 120, Duration::from_secs(10));
    drop(lease);
    let listing = runtime.listing();
    let critic = row(&listing, "critic");
    assert!(critic.loaded);
    assert_eq!(critic.tokens_per_s, Some(12.0));
    assert_eq!(row(&listing, "coder").tokens_per_s, None);
}

#[tokio::test]
async fn a_hugging_face_folder_without_vllm_gets_the_exact_unavailable_message() {
    let hardware = Hardware {
        gpus: Vec::new(),
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 64 * GIB,
        cpu_cores: 16,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    };
    let supervisor = Supervisor::start(
        Vec::new(),
        settings("").runtime.llamacpp.clone(),
        Runtimes::default(),
        &hardware,
        Arc::new(FakeLauncher),
    );
    let runtime = LocalRuntime {
        residency: ResidencyController::new(&supervisor, None),
        supervisor,
        scanned: Mutex::new((Vec::new(), Vec::new())),
        hardware,
        server: Arc::new(Mutex::new(("cpu".into(), PathBuf::from("llama-server")))),
        launcher: None,
        vllm_available: false,
        ncm_data: None,
        tuning: Arc::new(tune::Tuning::new(None)),
    };
    let mut folder = model("folder", 6);
    folder.format = Format::Safetensors;
    let expected = if cfg!(windows) {
        "vLLM, which serves Hugging Face folders, runs inside WSL2 on Windows: run `imperium runtime vllm setup --wsl`, or use a GGUF build of this model"
    } else {
        "vLLM, which serves Hugging Face folders, runs on Linux or WSL2 only; use a GGUF build of this model here"
    };
    assert_eq!(runtime.model_problem(&folder).as_deref(), Some(expected));

    // The listing flags a model whose refusals were removed, with the reason, and no other.
    for (id, flag) in [
        (
            "Qwen4-35B-A3B-abliterated-UD-Q3_K_XL",
            Some("the file name says \"abliterated\""),
        ),
        (
            "Qwen3.5-9B-Uncensored-HauhauCS-Aggressive-Q8_0",
            Some("the file name says \"uncensored\""),
        ),
        ("Qwen4-35B-A3B-UD-Q3_K_XL", None),
        ("Qwen3.5-9B-Q8_0", None),
    ] {
        let row = runtime.model_row(&model(id, 6), &[]);
        assert_eq!(row.refusals_removed.as_deref(), flag, "{id}");
    }
}
