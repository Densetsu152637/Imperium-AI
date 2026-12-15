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
