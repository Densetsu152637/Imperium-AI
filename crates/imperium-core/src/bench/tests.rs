use super::measure::Streamed;
use super::measure::prompt_result;
use super::measure::summarise;
use super::memory::Peak;
use super::store::read_saved;
use super::*;
use imperium_local::hardware::Gpu;

fn prompt(ttft_ms: f64, prompt_tokens: u32, completion_tokens: u32, speed: f64) -> BenchPrompt {
    BenchPrompt {
        name: "x".into(),
        prompt_tokens,
        completion_tokens,
        ttft_ms,
        prompt_tok_s: Some(1.0),
        gen_tok_s: Some(speed),
        prompt_tokens_estimated: false,
    }
}

#[test]
fn the_summary_is_a_median_and_two_weighted_rates() {
    let prompts = [
        prompt(100.0, 100, 11, 50.0),
        prompt(300.0, 600, 11, 25.0),
        prompt(200.0, 300, 11, 100.0),
    ];
    let (ttft, prompt_rate, gen_rate) = summarise(&prompts);
    assert_eq!(ttft, Some(200.0));
    // 1000 tokens over 0.6 s.
    assert!((prompt_rate.unwrap() - 1000.0 / 0.6).abs() < 1e-6);
    // 30 tokens over 10/50 + 10/25 + 10/100 = 0.7 s.
    assert!((gen_rate.unwrap() - 30.0 / 0.7).abs() < 1e-6);
    assert_eq!(summarise(&[]), (None, None, None));
}

fn hardware() -> Hardware {
    const GIB: u64 = 1024 * 1024 * 1024;
    Hardware {
        gpus: vec![Gpu {
            name: "RTX".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 24 * GIB,
            vram_free_bytes: 24 * GIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 64 * GIB,
        cpu_cores: 16,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    }
}

fn installed(root: &Path, release: &str, pack: &str) -> PathBuf {
    let server = root
        .join("llama-cpp")
        .join(release)
        .join(pack)
        .join("bin")
        .join("llama-server");
    std::fs::create_dir_all(server.parent().unwrap()).unwrap();
    std::fs::write(&server, "binary").unwrap();
    server
}

#[test]
fn the_fingerprint_follows_the_binary_in_use_not_just_the_pinned_release() {
    let hardware = hardware();
    let dir = tempfile::tempdir().unwrap();
    // An earlier release in use until the pinned one installs is not the pinned release.
    let earlier = installed(dir.path(), "b100", "linux-x64-cuda12");
    let (first, label) = fingerprint(&hardware, "llamacpp", "linux-x64-cuda12", &earlier);
    assert!(
        label.ends_with("llama.cpp b100 linux-x64-cuda12"),
        "{label}"
    );
    let other = installed(dir.path(), "b101", "linux-x64-cuda12");
    let (second, label) = fingerprint(&hardware, "llamacpp", "linux-x64-cuda12", &other);
    assert!(
        label.ends_with("llama.cpp b101 linux-x64-cuda12"),
        "{label}"
    );
    assert_ne!(first, second);
    // Nothing installed yet: the pinned release's build to come.
    let (pending, label) = fingerprint(
        &hardware,
        "llamacpp",
        "linux-x64-cuda12",
        &dir.path().join("none"),
    );
    assert!(label.contains(llama_cpp_ref()), "{label}");
    assert_ne!(pending, first);
}

#[test]
fn a_custom_or_detected_server_is_told_by_its_name_size_and_age() {
    let hardware = hardware();
    let dir = tempfile::tempdir().unwrap();
    let server = dir.path().join("my-llama-server");
    std::fs::write(&server, "one").unwrap();
    let (first, label) = fingerprint(&hardware, "llamacpp", "custom", &server);
    assert!(
        label.ends_with("llama.cpp custom my-llama-server"),
        "{label}"
    );
    assert_eq!(
        fingerprint(&hardware, "llamacpp", "custom", &server).0,
        first
    );
    // The same path, replaced by a different build.
    std::fs::write(&server, "a longer binary").unwrap();
    assert_ne!(
        fingerprint(&hardware, "llamacpp", "custom", &server).0,
        first
    );
    let (detected, label) = fingerprint(&hardware, "llamacpp", "detected", &server);
    assert!(label.contains("detected"), "{label}");
    assert_ne!(detected, first);
}

#[test]
fn the_fingerprint_follows_the_machine_not_its_free_memory() {
    const GIB: u64 = 1024 * 1024 * 1024;
    let mut hardware = Hardware {
        gpus: vec![Gpu {
            name: "RTX".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 24 * GIB,
            vram_free_bytes: 20 * GIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 30 * GIB,
        cpu_cores: 16,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    };
    let (first, label) = fingerprint(&hardware, "llamacpp", "cuda12", Path::new("missing"));
    assert_eq!(
        label,
        format!(
            "RTX 24 GB, 64 GB RAM, 16 cores, llama.cpp {} cuda12",
            imperium_local::runtime::llama_cpp_ref()
        )
    );
    hardware.gpus[0].vram_free_bytes = 2 * GIB;
    hardware.ram_available_bytes = GIB;
    assert_eq!(
        fingerprint(&hardware, "llamacpp", "cuda12", Path::new("missing")).0,
        first
    );
    assert_ne!(
        fingerprint(&hardware, "llamacpp", "vulkan", Path::new("missing")).0,
        first
    );
    // A vLLM model is not tied to a llama.cpp build.
    let (vllm, label) = fingerprint(&hardware, "vllm", "cuda12", Path::new("missing"));
    assert!(label.ends_with(", vLLM") && vllm != first, "{label}");
    assert_eq!(
        fingerprint(&hardware, "vllm", "vulkan", Path::new("missing")).0,
        vllm
    );
    hardware.cpu_cores = 8;
    assert_ne!(
        fingerprint(&hardware, "llamacpp", "cuda12", Path::new("missing")).0,
        first
    );
}

#[test]
fn the_peak_keeps_the_highest_reading_of_each_memory() {
    let process = |ram, vram| ProcessSample {
        pid: 1,
        name: "llama-server".into(),
        cpu_percent: 0.0,
        ram_bytes: ram,
        vram_bytes: vram,
    };
    let mut peak = Peak::default();
    peak.add(&process(5, None));
    peak.add(&process(9, Some(7)));
    peak.add(&process(6, Some(3)));
    assert_eq!(
        peak,
        Peak {
            ram: Some(9),
            vram: Some(7)
        }
    );
}

#[test]
fn the_fixed_prompts_grow_and_the_set_does_not_change() {
    let sizes: Vec<u32> = PROMPTS.iter().map(Prompt::estimate).collect();
    assert!(
        sizes[0] < 30 && sizes[0] < sizes[1] && sizes[1] * 3 < sizes[2],
        "{sizes:?}"
    );
    assert_eq!(
        PROMPTS.iter().map(|p| p.name).collect::<Vec<_>>(),
        ["short", "medium", "long"]
    );
}

#[test]
fn a_prompt_without_a_usage_report_claims_no_prompt_speed() {
    let streamed = Streamed {
        prompt_tokens: None,
        completion_tokens: None,
        chunks: 5,
        ttft: Duration::from_millis(200),
        generating: Duration::from_millis(400),
    };
    let measured = prompt_result(&PROMPTS[0], &streamed);
    assert_eq!(measured.prompt_tok_s, None);
    assert_eq!(measured.completion_tokens, 5);
    assert!((measured.gen_tok_s.unwrap() - 10.0).abs() < 1e-6);
    // And it is left out of the summary's prompt speed.
    let reported = Streamed {
        prompt_tokens: Some(100),
        completion_tokens: Some(5),
        ttft: Duration::from_millis(500),
        ..Streamed::default()
    };
    let with = prompt_result(&PROMPTS[1], &reported);
    let (_, rate, _) = summarise(&[measured, with]);
    assert!((rate.unwrap() - 200.0).abs() < 1e-6, "{rate:?}");
}

#[test]
fn an_unparseable_results_file_is_set_aside_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STORE_FILE);
    assert!(read_saved(&path).unwrap().is_empty());
    std::fs::write(&path, b"{ not json").unwrap();
    assert!(read_saved(&path).unwrap().is_empty());
    assert!(!path.exists());
    assert_eq!(
        std::fs::read(path.with_extension("json.bad")).unwrap(),
        b"{ not json"
    );
}

fn need(prompt: &super::prompts::Prompt) -> u64 {
    u64::from(prompt.estimate() + prompt.max_tokens) * 2
}

fn names(prompts: &[&super::prompts::Prompt]) -> Vec<&'static str> {
    prompts.iter().map(|prompt| prompt.name).collect()
}

#[test]
fn a_context_keeps_the_prompts_it_holds_twice_over() {
    use super::measure::usable_prompts;
    let [short, medium, long] = &super::prompts::PROMPTS;
    assert_eq!(
        names(&usable_prompts(None)),
        ["short", "medium", "long"],
        "no planned context keeps all"
    );
    assert_eq!(
        names(&usable_prompts(Some(need(long)))),
        ["short", "medium", "long"]
    );
    assert_eq!(
        names(&usable_prompts(Some(need(long) - 1))),
        ["short", "medium"]
    );
    assert_eq!(names(&usable_prompts(Some(need(medium) - 1))), ["short"]);
    assert_eq!(names(&usable_prompts(Some(need(short)))), ["short"]);
    assert!(usable_prompts(Some(need(short) - 1)).is_empty());
}

fn finished(action: Action, ok: bool, seconds: f64) -> imperium_local::residency::Move {
    imperium_local::residency::Move {
        action,
        reason: imperium_local::residency::Reason::Call,
        ok,
        detail: None,
        seconds,
        bytes: 0,
    }
}

#[test]
fn the_load_time_adds_the_successful_loads_of_that_model_only() {
    use super::measure::seconds_loading;
    let load = |model: &str| Action::Load {
        model: model.into(),
    };
    let (sender, mut moves) = tokio::sync::broadcast::channel(8);
    assert_eq!(seconds_loading(&mut moves, "m"), None);
    sender.send(finished(load("m"), true, 1.5)).unwrap();
    sender.send(finished(load("other"), true, 9.0)).unwrap();
    sender.send(finished(load("m"), false, 4.0)).unwrap();
    sender
        .send(finished(Action::Unload { model: "m".into() }, true, 7.0))
        .unwrap();
    sender.send(finished(load("m"), true, 2.0)).unwrap();
    assert_eq!(seconds_loading(&mut moves, "m"), Some(3.5));
    assert_eq!(seconds_loading(&mut moves, "m"), None, "read once");
}

#[test]
fn a_model_sits_on_the_gpu_in_part_or_on_the_cpu() {
    use super::measure::placement;
    use imperium_local::supervisor::LoadedStatus;
    let status = |gpu_layers: u32, all: bool| LoadedStatus {
        cpu_moe_layers: 0,
        model_id: "m".into(),
        runtime: "llamacpp".into(),
        base_url: String::new(),
        pid: None,
        slots: 1,
        slots_in_use: 0,
        queued: 0,
        gpu_layers,
        all_layers_on_gpu: all,
        vram_bytes: 0,
        ram_bytes: 0,
        idle_for: None,
        unload_in: None,
        claimed: false,
        cpu_pinned: false,
        context: 8192,
        pool_tokens: 8192,
        pool_reserved_tokens: 0,
        pool_elastic: false,
        squeezed: false,
        stale: false,
        draft: None,
        draft_notice: None,
        crashed: false,
    };
    assert_eq!(placement(Some(&status(32, true))), "gpu");
    assert_eq!(placement(Some(&status(10, false))), "partial");
    assert_eq!(placement(Some(&status(0, false))), "cpu");
    assert_eq!(placement(None), "cpu");
}

#[test]
fn the_request_is_pinned_to_the_leases_slot_for_llama_cpp_only() {
    use super::measure::request_body;
    let [short, ..] = &super::prompts::PROMPTS;
    let lease = |slot, cap| imperium_api::LocalLease::new("http://x/v1".into(), slot, cap, ());
    let body = request_body("m", "llamacpp", short, &lease(Some(2), Some(50)));
    assert_eq!(body["model"], "m");
    assert_eq!(body["max_tokens"], 50, "the lease's cap is lower");
    assert_eq!(body["id_slot"], 2);
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
    assert_eq!(body["seed"], 1);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["messages"][0]["content"], short.text());
    let uncapped = request_body("m", "vllm", short, &lease(Some(2), None));
    assert_eq!(uncapped["max_tokens"], short.max_tokens);
    assert!(uncapped.get("id_slot").is_none());
    assert!(uncapped.get("chat_template_kwargs").is_none());
}

fn model_row(
    id: &str,
    problem: Option<&str>,
    enabled: bool,
) -> imperium_protocol::methods::LocalModelRow {
    serde_json::from_value(json!({
        "id": id, "runtime": "llamacpp", "path": format!("/models/{id}.gguf"),
        "problem": problem, "architecture": null, "quantization": null, "parts": 1,
        "size_bytes": 1, "context_length": null, "required_bytes": 1, "placement": "gpu",
        "gpu_layers": null, "loaded": false, "slots": 1, "slots_in_use": 0, "queued": 0,
        "enabled": enabled, "own_enabled": enabled,
    }))
    .unwrap()
}

#[test]
fn a_run_measures_the_model_named_or_every_one_that_can_run_here() {
    use super::run::chosen_models;
    let rows = [
        model_row("a", None, true),
        model_row("broken", Some("no GPU"), true),
        model_row("off", None, false),
        model_row("b", None, true),
    ];
    assert_eq!(chosen_models(&rows, None).unwrap(), ["a", "b"]);
    assert_eq!(chosen_models(&rows, Some("  ")).unwrap(), ["a", "b"]);
    assert_eq!(chosen_models(&rows, Some("llamacpp:b")).unwrap(), ["b"]);
    let message = |wanted| chosen_models(&rows, Some(wanted)).unwrap_err().message;
    assert_eq!(
        message("nope"),
        "no local model \"nope\" in the model folders; see models.local"
    );
    assert_eq!(message("broken"), "broken cannot run here: no GPU");
    assert_eq!(
        message("off"),
        "off is turned off (\"Use this model\" in Settings → Models)"
    );
    assert_eq!(
        chosen_models(&[model_row("off", None, false)], None)
            .unwrap_err()
            .message,
        "There are no local models that can run here."
    );
}
