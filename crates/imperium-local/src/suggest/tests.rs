#![cfg_attr(not(unix), allow(unused_imports))]
use super::fit::{ExpertShare, Fit, fit, fit_moe, fit_with_kv};
use super::need::{LocalCapability, Need, Signals, detect, mentions_image};
use super::pick::{candidates_for, pick};
use super::recommend::{Ranked, Source, known_publisher, recommend};
use crate::hf::RepoFile;
use crate::hf::Weights;
use crate::planner::Budget;
use crate::planner::Experts;
use crate::planner::Footprint;
use crate::planner::place;
use imperium_config::SuggestionCandidate;

const GIB: u64 = 1024 * 1024 * 1024;

fn candidate(repo: &str, caps: &[&str], size: &str, context: u32) -> SuggestionCandidate {
    SuggestionCandidate {
        repo: repo.into(),
        capabilities: caps.iter().map(|c| c.to_string()).collect(),
        size: size.into(),
        context,
        mmproj: caps.contains(&"vision"),
    }
}

fn file(path: &str, size: u64) -> RepoFile {
    RepoFile {
        path: path.into(),
        size,
        sha256: None,
    }
}

/// A fake machine: `vram` GiB free on the GPU and `ram` GiB of RAM.
fn machine(vram: u64, ram: u64) -> Budget {
    Budget {
        vram_bytes: vram * GIB,
        ram_bytes: ram * GIB,
        unified: false,
    }
}

fn local(context: u64, vision: bool) -> LocalCapability {
    LocalCapability {
        context: Some(context),
        vision,
    }
}

#[test]
fn nothing_is_suggested_unless_local_models_are_wanted() {
    let signals = Signals {
        text: Some("look at shot.png"),
        ..Signals::default()
    };
    assert_eq!(detect(&signals), None);
}

#[test]
fn needs_are_detected_in_order() {
    let none: [LocalCapability; 0] = [];
    let prefer = Signals {
        prefer_local: true,
        local: &none,
        ..Signals::default()
    };
    assert_eq!(detect(&prefer).unwrap().need, Need::Local);

    let text_only = [local(8192, false)];
    let image = Signals {
        session_local: true,
        routed_local: true,
        local: &text_only,
        text: Some("What is in (screens/Home.PNG)?"),
        ..Signals::default()
    };
    assert_eq!(detect(&image).unwrap().need, Need::Vision);
    let with_vision = [local(8192, true)];
    assert_eq!(
        detect(&Signals {
            local: &with_vision,
            ..image
        }),
        None
    );

    let long = Signals {
        session_local: true,
        routed_local: true,
        local: &text_only,
        prompt_tokens: Some(9000),
        ..Signals::default()
    };
    let detected = detect(&long).unwrap();
    assert_eq!(
        (detected.need, detected.context_tokens),
        (Need::Context, Some(9000))
    );
    assert_eq!(
        detect(&Signals {
            prompt_tokens: Some(8000),
            ..long
        }),
        None
    );

    let fallback = Signals {
        prefer_local: true,
        routed_local: false,
        local: &text_only,
        ..Signals::default()
    };
    let detected = detect(&fallback).unwrap();
    assert_eq!(detected.need, Need::Local);
    assert!(detected.reason.contains("cloud"));
    // A local session model without a local preference is not a fallback.
    assert_eq!(
        detect(&Signals {
            prefer_local: false,
            session_local: true,
            ..fallback
        }),
        None
    );
}

#[test]
fn image_mentions_need_a_file_name() {
    assert!(mentions_image("see `a/b.jpeg`."));
    assert!(!mentions_image("convert to png please"));
    assert!(!mentions_image(".png"));
}

#[test]
fn candidates_match_the_need_and_context() {
    let list = vec![
        candidate("a/chat", &["chat", "tools"], "small", 32_768),
        candidate("a/coder", &["code", "chat"], "medium", 262_144),
        candidate("a/eyes", &["vision", "chat"], "small", 131_072),
    ];
    let repos = |need, tokens| {
        candidates_for(&list, need, tokens)
            .iter()
            .map(|c| c.repo.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(repos(Need::Vision, None), ["a/eyes"]);
    assert_eq!(repos(Need::Tools, None), ["a/chat"]);
    assert_eq!(repos(Need::Context, Some(100_000)), ["a/coder", "a/eyes"]);
    assert_eq!(repos(Need::Local, None), ["a/chat", "a/coder", "a/eyes"]);
}

fn listing() -> Vec<RepoFile> {
    vec![
        file("m-Q2_K.gguf", 3 * GIB),
        file("m-Q4_K_M.gguf", 5 * GIB),
        file("m-Q8_0.gguf", 9 * GIB),
        file("m-BF16.gguf", 16 * GIB),
    ]
}

#[test]
fn the_quantisation_that_fits_the_gpu_is_preferred() {
    let chat = candidate("a/m-GGUF", &["chat"], "small", 32_768);
    let listed = [(&chat, listing())];
    // 5 GiB weights + 1 GiB KV + 0.5 GiB overhead fit an 8 GiB GPU: Q4_K_M.
    let roomy = pick(&listed, machine(8, 32)).unwrap();
    assert_eq!((roomy.quant.as_str(), roomy.fit), ("Q4_K_M", Fit::Gpu));
    assert_eq!(roomy.model_id, "m-Q4_K_M");
    // Only Q2_K (4.1 GiB in all) fits a 5 GiB GPU entirely, so it beats a partial Q4_K_M.
    let small = pick(&listed, machine(5, 32)).unwrap();
    assert_eq!((small.quant.as_str(), small.fit), ("Q2_K", Fit::Gpu));
    // A tiny GPU: everything is partial, so the preferred quantisation wins.
    let tiny = pick(&listed, machine(1, 32)).unwrap();
    assert_eq!((tiny.quant.as_str(), tiny.fit), ("Q4_K_M", Fit::Partial));
    // No GPU: CPU only.
    let cpu = pick(&listed, machine(0, 32)).unwrap();
    assert_eq!((cpu.quant.as_str(), cpu.fit), ("Q4_K_M", Fit::Cpu));
    // Nothing fits at all.
    assert_eq!(pick(&listed, machine(0, 2)), None);
}

#[test]
fn larger_candidates_win_when_both_fit_and_projectors_count() {
    let small = candidate("a/small-GGUF", &["vision"], "small", 8192);
    let medium = candidate("a/medium-GGUF", &["vision"], "medium", 8192);
    let with_projector = |weights: u64| {
        vec![
            file("m-Q4_K_M.gguf", weights * GIB),
            file("mmproj-F16.gguf", GIB),
            file("mmproj-F32.gguf", 2 * GIB),
        ]
    };
    let listed = [(&small, with_projector(2)), (&medium, with_projector(5))];
    let roomy = pick(&listed, machine(12, 32)).unwrap();
    assert_eq!(roomy.repo, "a/medium-GGUF");
    assert_eq!(roomy.size_bytes, 6 * GIB);
    assert!(roomy.mmproj);
    // The medium one (6 GiB with its projector) no longer fits the GPU; the small one does.
    let tight = pick(&listed, machine(5, 32)).unwrap();
    assert_eq!((tight.repo.as_str(), tight.fit), ("a/small-GGUF", Fit::Gpu));
}

fn ranked(repo: &str, parameters: Option<u64>, updated: &str, files: Vec<RepoFile>) -> Ranked {
    Ranked {
        repo: repo.into(),
        source: Source::Search,
        parameters,
        updated: Some(updated.into()),
        downloads: 10,
        mmproj: false,
        files,
        kv: None,
        gated: false,
        experts: None,
    }
}

#[test]
fn recommendations_rank_fit_then_parameters_then_recency() {
    const B: u64 = 1_000_000_000;
    let candidates = [
        // 14B: Q4_K_M at 8.5 GiB only fits partly on an 8 GiB GPU.
        ranked(
            "acme/big-GGUF",
            Some(14 * B),
            "2026-01-01",
            vec![
                file("big-Q4_K_M.gguf", 17 * GIB / 2),
                file("big-Q8_0.gguf", 15 * GIB),
            ],
        ),
        // Two 4B models that fit on the GPU: the newer one first.
        ranked(
            "acme/old-GGUF",
            Some(4 * B),
            "2025-01-01",
            vec![file("old-Q4_K_M.gguf", 5 * GIB / 2)],
        ),
        ranked(
            "other/new-GGUF",
            Some(4 * B),
            "2026-06-01",
            vec![
                file("new-Q4_K_M.gguf", 5 * GIB / 2),
                file("new-Q8_0.gguf", 4 * GIB),
            ],
        ),
        // 7B on the GPU beats both 4B models.
        ranked(
            "Qwen/mid-GGUF",
            Some(7 * B),
            "2024-01-01",
            vec![file("mid-Q4_K_M.gguf", 9 * GIB / 2)],
        ),
        // Fits nowhere.
        ranked(
            "acme/huge-GGUF",
            Some(400 * B),
            "2026-12-01",
            vec![file("huge-Q4_K_M.gguf", 200 * GIB)],
        ),
    ];
    let picks = recommend(&candidates, machine(8, 32), 8192, 10);
    let order: Vec<_> = picks.iter().map(|p| p.repo.as_str()).collect();
    assert_eq!(
        order,
        [
            "Qwen/mid-GGUF",
            "other/new-GGUF",
            "acme/old-GGUF",
            "acme/big-GGUF"
        ]
    );
    assert_eq!(picks[0].fit, Fit::Gpu);
    assert_eq!(picks[3].fit, Fit::Partial);
    // The preferred quantisation among equal fits.
    assert_eq!(picks[1].variant, "Q4_K_M");
    assert!(picks[0].known_publisher && !picks[1].known_publisher);
    assert!(
        picks[1].reason.contains("not a publisher"),
        "{}",
        picks[1].reason
    );
    assert!(
        picks[0].reason.contains("8192 tokens"),
        "{}",
        picks[0].reason
    );
    assert_eq!(recommend(&candidates, machine(8, 32), 8192, 2).len(), 2);
    // A longer context leaves less room: the 7B no longer fits the GPU whole.
    let long = recommend(&candidates, machine(8, 32), 131_072, 10);
    assert_ne!(long[0].repo, "Qwen/mid-GGUF");
}

#[test]
fn a_header_s_kv_layout_replaces_the_parameter_guess() {
    // Qwen3-Coder-30B-A3B: 48 layers, 4 KV heads of 128, so 96 KiB a token at f16; the
    // guess from 30B parameters is five times that. Its Q4_K_M is about 17.3 GiB.
    const B: u64 = 1_000_000_000;
    let shape = crate::context::KvShape {
        embedding: None,
        vocab: None,
        full_elements: 48 * 4 * 256,
        window_elements: 0,
        window: None,
        exact: true,
        note: None,
    };
    assert_eq!(
        shape.bytes_per_token(crate::context::CacheType::F16).0,
        96 * 1024
    );
    let mut coder = ranked(
        "Qwen/Qwen3-Coder-30B-A3B-Instruct-GGUF",
        Some(30 * B),
        "2026-01-01",
        vec![file("c-Q4_K_M.gguf", 173 * GIB / 10)],
    );
    // 24 GiB card, 32K context: the guess (15 GiB of KV) pushes layers off the GPU.
    let guessed = recommend(std::slice::from_ref(&coder), machine(24, 64), 32_768, 1);
    assert_eq!(guessed[0].fit, Fit::Partial);
    coder.kv = Some(shape);
    let read = recommend(std::slice::from_ref(&coder), machine(24, 64), 32_768, 1);
    assert_eq!(read[0].fit, Fit::Gpu, "{}", read[0].reason);
    assert!(
        read[0].reason.contains("from its header"),
        "{}",
        read[0].reason
    );
    // A 16 GiB card holds its Q3_K_M whole at a modest context, with the header's KV.
    coder.files = vec![file("c-Q3_K_M.gguf", 138 * GIB / 10)];
    let small = recommend(std::slice::from_ref(&coder), machine(16, 64), 8192, 1);
    assert_eq!(small[0].fit, Fit::Gpu, "{}", small[0].reason);
}

#[test]
fn one_and_two_bit_builds_only_win_when_nothing_else_fits() {
    let candidate = ranked(
        "acme/m-GGUF",
        Some(14 * 1_000_000_000),
        "2026-01-01",
        vec![
            file("m-IQ2_XXS.gguf", 4 * GIB),
            file("m-Q2_K.gguf", 5 * GIB),
            file("m-Q4_K_M.gguf", 8 * GIB),
        ],
    );
    // An 8 GiB card fits the 2-bit builds whole; the 4-bit one only partly, and wins.
    let picked = recommend(std::slice::from_ref(&candidate), machine(8, 32), 4096, 1);
    assert_eq!(picked[0].variant, "Q4_K_M");
    assert_eq!(picked[0].fit, Fit::Partial);
    // With only 2-bit builds left, one is offered.
    let mut only_low = candidate.clone();
    only_low.files.truncate(2);
    let picked = recommend(std::slice::from_ref(&only_low), machine(8, 32), 4096, 1);
    assert_eq!(picked[0].variant, "Q2_K");
}

/// Qwen3-Coder-30B-A3B-Instruct UD-Q4_K_XL: about 17.7 GB, 48 layers each with 128 experts
/// (about 95% of the weights), 4 KV heads of 128, 2048 wide, a vocabulary of 151,936.
fn qwen3_coder() -> (u64, ExpertShare, crate::context::KvShape) {
    let share = ExpertShare {
        share_ppm: 950_000,
        first_layer: 0,
        layers: 48,
    };
    let shape = crate::context::KvShape {
        embedding: Some(2048),
        vocab: Some(151_936),
        full_elements: 48 * 4 * 256,
        window_elements: 0,
        window: None,
        exact: true,
        note: None,
    };
    (17_700_000_000, share, shape)
}

#[test]
fn a_mixture_of_experts_model_fits_with_its_experts_in_ram() {
    let (size, share, shape) = qwen3_coder();
    // 64K tokens of q8_0 KV cache on a 16 GiB GPU: about 3.2 GiB of cache, so the whole
    // model does not fit, but it does with the experts of the first layers in RAM.
    let kv = shape.bytes(65_536, crate::context::CacheType::Q8_0);
    assert_eq!(kv, 65_536 * 52_224);
    // The runtime's overhead at 64K: 256 MiB, 512 × 151,936 × 4 bytes of logits and
    // 65,536 × 2048 × 8 bytes of context buffers, about 1.55 GiB.
    let overhead = shape.overhead(65_536);
    assert_eq!(
        overhead,
        256 * 1024 * 1024 + 512 * 151_936 * 4 + 65_536 * 2048 * 8
    );
    let budget = machine(16, 64);
    assert_eq!(
        fit_with_kv(size, kv, overhead, Weights::Gguf, budget),
        Fit::Partial
    );
    let (fit, layers) = fit_moe(
        size,
        kv,
        overhead,
        Weights::Gguf,
        budget,
        share.experts(size),
    );
    assert_eq!(fit, Fit::GpuExpertsInRam);
    assert_eq!(layers, 16, "experts of 16 layers in RAM");
    // The flat 512 MiB the planner used before planned three fewer.
    let flat = crate::planner::RUNTIME_OVERHEAD_BYTES;
    let (_, before) = fit_moe(size, kv, flat, Weights::Gguf, budget, share.experts(size));
    assert_eq!(before, 13);
    // Fewer layers than that leave too much on the GPU.
    let experts = share.experts(size);
    let footprint = Footprint {
        kv_bytes: kv,
        overhead_bytes: overhead,
        experts: Experts {
            in_ram: imperium_config::CpuMoeLayers::Layers(layers - 1),
            ..experts
        },
        ..Footprint::estimate(size)
    };
    assert!(!place(footprint, budget).unwrap().all_layers_on_gpu);
    // On a 24 GiB GPU it fits whole; a dense model of the same size never gets the fit.
    assert_eq!(
        fit_moe(size, kv, overhead, Weights::Gguf, machine(24, 64), experts),
        (Fit::Gpu, 0)
    );
    assert_eq!(
        fit_moe(
            size,
            kv,
            overhead,
            Weights::Gguf,
            budget,
            Experts::default()
        ),
        (Fit::Partial, 0)
    );
    // vLLM folders never get it.
    assert_ne!(
        fit_moe(size, kv, overhead, Weights::Safetensors, budget, experts).0,
        Fit::GpuExpertsInRam
    );
    // It ranks between the GPU and a partial offload.
    assert!(Fit::Gpu < Fit::GpuExpertsInRam && Fit::GpuExpertsInRam < Fit::Partial);
    // And a recommendation says so.
    let mut coder = ranked(
        "unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF",
        Some(30_500_000_000),
        "2026-01-01",
        vec![file("Qwen3-Coder-30B-A3B-Instruct-UD-Q4_K_XL.gguf", size)],
    );
    coder.kv = Some(shape);
    coder.experts = Some(share);
    let picked = recommend(std::slice::from_ref(&coder), budget, 131_072, 1);
    assert_eq!(picked[0].fit, Fit::GpuExpertsInRam, "{}", picked[0].reason);
    assert!(picked[0].cpu_moe_layers > 0);
    assert!(
        picked[0].reason.contains("--n-cpu-moe"),
        "{}",
        picked[0].reason
    );
}

#[test]
fn the_total_budget_counts_all_memory_less_the_headroom() {
    let hardware = crate::hardware::Hardware {
        gpus: vec![crate::hardware::Gpu {
            name: "g".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 16 * GIB,
            vram_free_bytes: 2 * GIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 10 * GIB,
        cpu_cores: 8,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    };
    let total = Budget::total(&hardware, 4 * GIB);
    assert_eq!((total.vram_bytes, total.ram_bytes), (16 * GIB, 60 * GIB));
    assert_eq!(Budget::of(&hardware, 4 * GIB).vram_bytes, 2 * GIB);
}

#[test]
fn needs_read_back_from_tool_arguments() {
    assert_eq!(Need::parse("Vision"), Some(Need::Vision));
    assert_eq!(Need::parse("chat"), Some(Need::Local));
    assert_eq!(Need::parse("long-context"), Some(Need::Context));
    assert_eq!(Need::parse("telepathy"), None);
}
