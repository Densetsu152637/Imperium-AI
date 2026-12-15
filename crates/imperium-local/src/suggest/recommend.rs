//! Ranking candidates into recommendations, with the reason for each.

use super::fit::{ExpertShare, Fit, fit_moe};
use super::pick::{projector_size, quant_rank};
use crate::hf::RepoFile;
use crate::hf::Variant;
use crate::hf::Weights;
use crate::hf::variants;
use crate::planner::Budget;
use crate::planner::Footprint;

/// Uploaders whose repositories are known: model makers and the main quantisers. Others are
/// recommended with `known_publisher` false, for the caller to check first.
pub const KNOWN_PUBLISHERS: &[&str] = &[
    "allenai",
    "bartowski",
    "CohereForAI",
    "deepseek-ai",
    "ggml-org",
    "google",
    "HuggingFaceTB",
    "ibm-granite",
    "lmstudio-community",
    "meta-llama",
    "microsoft",
    "mistralai",
    "moonshotai",
    "nvidia",
    "openai",
    "Qwen",
    "unsloth",
    "zai-org",
];

/// Whether `repo`'s owner is in [`KNOWN_PUBLISHERS`] (ignoring case).
pub fn known_publisher(repo: &str) -> bool {
    let owner = repo.split('/').next().unwrap_or_default();
    KNOWN_PUBLISHERS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(owner))
}

/// Where a recommendation came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The curated `[[models.suggestions]]`.
    Curated,
    /// A Hub search.
    Search,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Curated => "curated",
            Source::Search => "search",
        }
    }
}

/// A repository to rank, with its file listing.
#[derive(Debug, Clone)]
pub struct Ranked {
    pub repo: String,
    pub source: Source,
    /// Parameters, when the Hub says; otherwise guessed from a variant's size.
    pub parameters: Option<u64>,
    /// When it last changed (ISO 8601, which sorts as text).
    pub updated: Option<String>,
    pub downloads: u64,
    /// Count the projector toward the size (a vision model).
    pub mmproj: bool,
    pub files: Vec<RepoFile>,
    /// The KV layout read from one of its GGUF headers; without it the KV cache is the
    /// [`kv_allowance`] guess from the parameter count.
    pub kv: Option<crate::context::KvShape>,
    /// Downloads need a token with the repository's terms accepted (and this one has them).
    pub gated: bool,
    /// Its experts, when it is a mixture-of-experts model whose header was read.
    pub experts: Option<ExpertShare>,
}

/// One model to offer ([`recommend`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recommendation {
    pub repo: String,
    pub variant: String,
    pub weights: Weights,
    pub model_id: String,
    pub size_bytes: u64,
    pub fit: Fit,
    /// With [`Fit::GpuExpertsInRam`], the layers whose experts stay in RAM; else 0.
    pub cpu_moe_layers: u32,
    pub parameters: Option<u64>,
    pub source: Source,
    pub known_publisher: bool,
    pub reason: String,
}

/// KV bytes per token of context assumed per billion parameters when the model's layout is not
/// read, and the bounds of that guess. Grouped-query models of 7 to 14B use about 100 to 200
/// KiB a token at f16; the guess leans high so a recommendation is not too tight.
pub(super) const KV_PER_BILLION: u64 = 16 * 1024;
pub(super) const KV_PER_TOKEN_MIN: u64 = 32 * 1024;
pub(super) const KV_PER_TOKEN_MAX: u64 = 512 * 1024;

/// The KV cache allowed for `context` tokens of a model with `parameters` (or, unknown, a
/// fifth of its weights, as [`Footprint::estimate`] assumes).
pub fn kv_allowance(parameters: Option<u64>, weights_bytes: u64, context: u32) -> u64 {
    match parameters {
        Some(parameters) => {
            let per_token = (parameters / 1_000_000_000)
                .max(1)
                .saturating_mul(KV_PER_BILLION)
                .clamp(KV_PER_TOKEN_MIN, KV_PER_TOKEN_MAX);
            per_token.saturating_mul(u64::from(context))
        }
        None => Footprint::estimate(weights_bytes).kv_bytes,
    }
}

/// Bits per weight of the usual quantisations, to guess a parameter count from a file size.
pub(super) fn bits_per_weight(quant: &str) -> f64 {
    match quant.to_ascii_uppercase().as_str() {
        "F32" | "FP32" => 32.0,
        "F16" | "BF16" | "FP16" | "SAFETENSORS" => 16.0,
        "Q8_0" | "FP8" => 8.5,
        "Q6_K" => 6.6,
        "Q5_K_M" | "Q5_K_S" | "Q5_0" | "Q5_1" => 5.6,
        "Q4_K_M" | "Q4_K_S" | "Q4_0" | "Q4_1" | "IQ4_NL" | "MXFP4" => 4.8,
        "IQ4_XS" => 4.3,
        "Q3_K_L" | "Q3_K_M" | "Q3_K_S" | "IQ3_M" | "IQ3_S" | "IQ3_XS" | "IQ3_XXS" => 3.9,
        "Q2_K" | "Q2_K_S" | "IQ2_M" | "IQ2_S" | "IQ2_XS" | "IQ2_XXS" => 3.0,
        _ => 5.0,
    }
}

/// Whether a quantisation keeps fewer than 3 bits a weight (`IQ1_*`, `IQ2_*`, `Q2_*`, `TQ*`).
pub(super) fn low_bit(quant: &str) -> bool {
    let quant = quant.to_ascii_uppercase();
    ["IQ1", "IQ2", "Q2_", "TQ1", "TQ2"]
        .iter()
        .any(|prefix| quant.starts_with(prefix))
}

/// A parameter count guessed from a variant's size and quantisation.
pub fn guess_parameters(size_bytes: u64, quant: &str) -> u64 {
    (size_bytes as f64 * 8.0 / bits_per_weight(quant)) as u64
}

pub(super) const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// How one variant sits on the machine: its size with the projector, its KV cache and its
/// parameter count, and how it fits.
pub(super) struct Sizing {
    size: u64,
    kv: u64,
    parameters: u64,
    fit: Fit,
    cpu_moe_layers: u32,
}

/// Sizes `variant` of `candidate` for a KV cache of `context` tokens; `None` when it does not fit.
pub(super) fn size_variant(
    candidate: &Ranked,
    variant: &Variant,
    extra: u64,
    context: u32,
    budget: Budget,
) -> Option<Sizing> {
    let size = variant.size_bytes() + extra;
    let parameters = candidate
        .parameters
        .unwrap_or_else(|| guess_parameters(variant.size_bytes(), &variant.name));
    let kv = match &candidate.kv {
        Some(shape) => shape.bytes(u64::from(context), crate::context::CacheType::F16),
        None => kv_allowance(Some(parameters), size, context),
    };
    let experts = candidate
        .experts
        .map(|share| share.experts(variant.size_bytes()))
        .unwrap_or_default();
    let overhead = candidate
        .kv
        .as_ref()
        .map_or(crate::planner::RUNTIME_OVERHEAD_BYTES, |shape| {
            shape.overhead(u64::from(context))
        });
    let (fit, cpu_moe_layers) = fit_moe(size, kv, overhead, variant.weights, budget, experts);
    (fit != Fit::None).then_some(Sizing {
        size,
        kv,
        parameters,
        fit,
        cpu_moe_layers,
    })
}

/// The sentence saying why a variant was recommended.
pub(super) fn recommendation_reason(
    candidate: &Ranked,
    sizing: &Sizing,
    known: bool,
    context: u32,
    budget: Budget,
) -> String {
    let Sizing {
        size,
        kv,
        parameters,
        fit,
        cpu_moe_layers,
    } = *sizing;
    format!(
        "{}: {:.1} GiB of weights and {} {:.1} GiB of KV cache for {context} tokens, \
         against {:.1} GiB of VRAM and {:.1} GiB of RAM; about {:.1}B parameters{}{}{}",
        match fit {
            Fit::Gpu => "fits on the GPU".to_string(),
            Fit::GpuExpertsInRam => format!(
                "fits on the GPU with the experts of its first {cpu_moe_layers} layers in RAM \
                 (--n-cpu-moe {cpu_moe_layers})"
            ),
            Fit::Partial => "fits with some layers on the CPU".to_string(),
            _ => "runs on the CPU only".to_string(),
        },
        size as f64 / GIB,
        if candidate.kv.is_some() {
            "(from its header)"
        } else {
            "an allowance of"
        },
        kv as f64 / GIB,
        budget.vram_bytes as f64 / GIB,
        budget.ram_bytes as f64 / GIB,
        parameters as f64 / 1e9,
        match candidate.source {
            Source::Curated => "; from the curated list",
            Source::Search => "",
        },
        if known {
            ""
        } else {
            "; the uploader is not a publisher Imperium knows: check the repository"
        },
        if candidate.gated {
            "; gated: the token in use has access"
        } else {
            ""
        },
    )
}

/// How a variant is preferred within its repository: a low-bit build last, then the better fit,
/// then [`QUANT_PREFERENCE`], then the smaller.
pub(super) type VariantKey = (bool, Fit, usize, u64);

/// The best variant of `candidate` that fits, with its preference key.
pub(super) fn best_variant(
    candidate: &Ranked,
    budget: Budget,
    context: u32,
) -> Option<(VariantKey, Recommendation)> {
    let extra = if candidate.mmproj {
        projector_size(&candidate.files)
    } else {
        0
    };
    let mut best: Option<(VariantKey, Recommendation)> = None;
    for variant in variants(&candidate.files) {
        if variant.weights == Weights::Safetensors && !cfg!(target_os = "linux") {
            continue;
        }
        let Some(sizing) = size_variant(candidate, &variant, extra, context, budget) else {
            continue;
        };
        // A 1- or 2-bit build loses much of the model: any fitting 3-bit or larger one wins.
        let key = (
            low_bit(&variant.name),
            sizing.fit,
            quant_rank(&variant),
            sizing.size,
        );
        if best.as_ref().is_some_and(|(best_key, _)| *best_key <= key) {
            continue;
        }
        let known = known_publisher(&candidate.repo);
        let reason = recommendation_reason(candidate, &sizing, known, context, budget);
        best = Some((
            key,
            Recommendation {
                repo: candidate.repo.clone(),
                variant: variant.name.clone(),
                weights: variant.weights,
                model_id: variant.model_id(&candidate.repo),
                size_bytes: sizing.size,
                fit: sizing.fit,
                cpu_moe_layers: sizing.cpu_moe_layers,
                parameters: Some(sizing.parameters),
                source: candidate.source,
                known_publisher: known,
                reason,
            },
        ));
    }
    best
}

/// Ranks `candidates` for a machine with `budget` (see [`Budget::total`]) and a KV cache of
/// `context` tokens, best first, at most `limit`, one variant per repository:
///
/// 1. how it fits (GPU, then partial offload, then CPU; never one that does not fit),
/// 2. more parameters (the capability proxy),
/// 3. more recently updated, then more downloads.
///
/// Each repository's variant is its best fit, then [`QUANT_PREFERENCE`], then the smaller.
/// Safetensors folders count only where vLLM runs (Linux): elsewhere GGUF only.
pub fn recommend(
    candidates: &[Ranked],
    budget: Budget,
    context: u32,
    limit: usize,
) -> Vec<Recommendation> {
    type Key = (
        Fit,
        std::cmp::Reverse<u64>,
        std::cmp::Reverse<String>,
        std::cmp::Reverse<u64>,
    );
    let mut ranked: Vec<(Key, Recommendation)> = Vec::new();
    for candidate in candidates {
        if ranked.iter().any(|(_, r)| r.repo == candidate.repo) {
            continue;
        }
        if let Some(((_, fit, _, _), recommendation)) = best_variant(candidate, budget, context) {
            let key = (
                fit,
                std::cmp::Reverse(recommendation.parameters.unwrap_or(0)),
                std::cmp::Reverse(candidate.updated.clone().unwrap_or_default()),
                std::cmp::Reverse(candidate.downloads),
            );
            ranked.push((key, recommendation));
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, recommendation)| recommendation)
        .collect()
}
