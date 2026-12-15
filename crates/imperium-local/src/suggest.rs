//! Model download suggestions: deciding when a session's best available model is poor for what
//! it needs, and which repository and quantisation from the curated list
//! (`[[models.suggestions]]`) to offer, sized to this machine. Both are pure functions over
//! what the caller gathered (local models, routing, the Hub's listings), so they are
//! deterministic and tested without hardware or a network.
//!
//! The rules are documented in docs/04-models-and-routing.md#model-download-suggestions.

use imperium_config::SuggestionCandidate;

use crate::hf::{RepoFile, Variant, Weights, projectors, variants};
use crate::planner::{Budget, Experts, Footprint, place, place_on_gpu};

/// What a session lacks, which decides the kind of model suggested. At most one suggestion is
/// made per need per session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Need {
    /// A general local model: there is none, or routing falls back to a cloud model although
    /// local models are preferred.
    Local,
    /// Images: no local model has a vision projector.
    Vision,
    /// Reliable tool calling (asked for by the agent).
    Tools,
    /// Code (asked for by the agent).
    Code,
    /// More context than any local model reads.
    Context,
}

impl Need {
    pub fn as_str(self) -> &'static str {
        match self {
            Need::Local => "local",
            Need::Vision => "vision",
            Need::Tools => "tools",
            Need::Code => "code",
            Need::Context => "context",
        }
    }

    /// Reads a need as the `suggest_local_model` tool names it (`chat` is a general model).
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "local" | "chat" | "general" => Some(Need::Local),
            "vision" | "image" | "images" => Some(Need::Vision),
            "tools" | "tool_use" | "tool-use" => Some(Need::Tools),
            "code" | "coding" => Some(Need::Code),
            "context" | "long_context" | "long-context" => Some(Need::Context),
            _ => None,
        }
    }

    /// The capability a candidate must list to meet the need.
    fn capability(self) -> &'static str {
        match self {
            Need::Local | Need::Context => "chat",
            Need::Vision => "vision",
            Need::Tools => "tools",
            Need::Code => "code",
        }
    }
}

/// What a local model on disk can do, as far as suggestions care.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocalCapability {
    /// Its trained context length, when the header gives one.
    pub context: Option<u64>,
    /// It has a multimodal projector beside it.
    pub vision: bool,
}

/// What the caller knows about a session at the moment a model is needed.
#[derive(Debug, Clone, Copy, Default)]
pub struct Signals<'a> {
    /// `routing.prefer = "local"`.
    pub prefer_local: bool,
    /// The session's own model runs on this machine.
    pub session_local: bool,
    /// Routing an ordinary task (default tier, no tags) picks a local model.
    pub routed_local: bool,
    /// Every local model found in the model folders.
    pub local: &'a [LocalCapability],
    /// The user's message, when a turn starts.
    pub text: Option<&'a str>,
    /// The prompt size of the model call just made, when known.
    pub prompt_tokens: Option<u64>,
}

/// A need and why it was detected, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub need: Need,
    pub reason: String,
    /// For [`Need::Context`]: the tokens the model must read.
    pub context_tokens: Option<u64>,
}

/// Decides whether a session needs a better local model, checking in this order:
///
/// 1. Nothing is suggested unless local models are wanted: `routing.prefer = "local"` or the
///    session's model is local.
/// 2. No local model at all: [`Need::Local`].
/// 3. The message names an image file (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.bmp`) and
///    no local model has a projector: [`Need::Vision`].
/// 4. The prompt is larger than every local model's context length: [`Need::Context`].
/// 5. `routing.prefer = "local"` but routing an ordinary task picks a cloud model (no local row
///    in the model table can run): [`Need::Local`].
pub fn detect(signals: &Signals<'_>) -> Option<Detected> {
    if !(signals.prefer_local || signals.session_local) {
        return None;
    }
    let found = |need: Need, reason: String| {
        Some(Detected {
            need,
            reason,
            context_tokens: None,
        })
    };
    if signals.local.is_empty() {
        return found(
            Need::Local,
            "local models are preferred but none is installed".into(),
        );
    }
    if signals.text.is_some_and(mentions_image) && !signals.local.iter().any(|m| m.vision) {
        return found(
            Need::Vision,
            "the message refers to an image and no local model can read images".into(),
        );
    }
    if let Some(tokens) = signals.prompt_tokens {
        let largest = signals.local.iter().filter_map(|m| m.context).max();
        if largest.is_some_and(|largest| tokens > largest) {
            return Some(Detected {
                need: Need::Context,
                reason: format!(
                    "the conversation ({tokens} tokens) is longer than any local model reads ({} tokens)",
                    largest.unwrap_or_default()
                ),
                context_tokens: Some(tokens),
            });
        }
    }
    if signals.prefer_local && !signals.routed_local {
        return found(
            Need::Local,
            "local models are preferred but routing falls back to a cloud model".into(),
        );
    }
    None
}

const IMAGE_EXTENSIONS: &[&str] = &[".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"];

/// Whether `text` names an image file: a word ending in an image extension.
pub fn mentions_image(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '(' | ')' | ','))
        .map(|word| word.trim_end_matches(['.', ':', ';', '!', '?']))
        .any(|word| {
            let lower = word.to_ascii_lowercase();
            IMAGE_EXTENSIONS
                .iter()
                .any(|ext| lower.len() > ext.len() && lower.ends_with(ext))
        })
}

/// How a model not on disk yet would load: on the GPU, split between GPU and RAM, on the CPU,
/// or not at all. Ordered best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    Gpu,
    /// Every layer on the GPU, with the expert tensors of the first layers in RAM (llama.cpp's
    /// `--n-cpu-moe`): mixture-of-experts GGUF models only.
    GpuExpertsInRam,
    Partial,
    Cpu,
    None,
}

impl Fit {
    pub fn as_str(self) -> &'static str {
        match self {
            Fit::Gpu => "gpu",
            Fit::GpuExpertsInRam => "gpu_experts_in_ram",
            Fit::Partial => "partial",
            Fit::Cpu => "cpu",
            Fit::None => "none",
        }
    }
}

/// How a model of `size_bytes` would load within `budget`, estimated from its size alone (the
/// KV cache as a fifth of the weights). vLLM needs the GPU and Linux.
pub fn fit(size_bytes: u64, weights: Weights, budget: Budget) -> Fit {
    fit_footprint(Footprint::estimate(size_bytes), weights, budget)
}

/// Like [`fit`], with a known KV cache of `kv_bytes` in place of the size-based guess.
/// `overhead_bytes` is the runtime's need beside the weights and the cache
/// ([`crate::planner::runtime_overhead`]).
pub fn fit_with_kv(
    size_bytes: u64,
    kv_bytes: u64,
    overhead_bytes: u64,
    weights: Weights,
    budget: Budget,
) -> Fit {
    let footprint = Footprint {
        kv_bytes,
        overhead_bytes,
        ..Footprint::estimate(size_bytes)
    };
    fit_footprint(footprint, weights, budget)
}

/// Like [`fit_with_kv`] for a mixture-of-experts GGUF with `experts` (their sizes; the
/// setting is ignored): when the whole model does not fit the GPU but it does with the experts
/// of the first layers in RAM, [`Fit::GpuExpertsInRam`] and that layer count (the fewest).
/// Otherwise the plain fit and 0. A dense model (no experts) and vLLM folders never get it.
pub fn fit_moe(
    size_bytes: u64,
    kv_bytes: u64,
    overhead_bytes: u64,
    weights: Weights,
    budget: Budget,
    experts: Experts,
) -> (Fit, u32) {
    let plain = fit_with_kv(size_bytes, kv_bytes, overhead_bytes, weights, budget);
    if plain == Fit::Gpu || weights != Weights::Gguf || experts.layers == 0 || budget.unified {
        return (plain, 0);
    }
    let footprint = Footprint {
        kv_bytes,
        overhead_bytes,
        experts: Experts {
            in_ram: imperium_config::CpuMoeLayers::Auto,
            ..experts
        },
        ..Footprint::estimate(size_bytes)
    };
    match place(footprint, budget) {
        Some(placed) if placed.all_layers_on_gpu && placed.cpu_moe_layers > 0 => {
            (Fit::GpuExpertsInRam, placed.cpu_moe_layers)
        }
        _ => (plain, 0),
    }
}

/// A Hub model's experts, from one variant's header: their share of the tensor bytes, and the
/// layers that have them. Another variant's experts are taken as the same share of its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct ExpertShare {
    /// Parts per million of the tensor bytes that are expert tensors.
    pub share_ppm: u32,
    pub first_layer: u32,
    pub layers: u32,
}

impl ExpertShare {
    /// The share a header's tensor table shows; `None` for a dense model or an unread table.
    pub fn of_info(info: &crate::gguf::GgufInfo) -> Option<Self> {
        let experts = Experts::of_info(info, imperium_config::CpuMoeLayers::Off);
        if experts.layers == 0 || info.tensor_bytes == 0 {
            return None;
        }
        let listed: u64 = info.expert_layer_bytes.iter().sum();
        let share = (u128::from(listed) * 1_000_000 / u128::from(info.tensor_bytes)).min(1_000_000);
        Some(ExpertShare {
            share_ppm: u32::try_from(share).unwrap_or(1_000_000),
            first_layer: experts.first_layer,
            layers: experts.layers,
        })
    }

    /// The experts of a variant of `size_bytes`.
    pub fn experts(&self, size_bytes: u64) -> Experts {
        let total = u128::from(size_bytes) * u128::from(self.share_ppm) / 1_000_000;
        Experts {
            per_layer_bytes: u64::try_from(total / u128::from(self.layers.max(1))).unwrap_or(0),
            first_layer: self.first_layer,
            layers: self.layers,
            in_ram: imperium_config::CpuMoeLayers::Off,
        }
    }
}

fn fit_footprint(footprint: Footprint, weights: Weights, budget: Budget) -> Fit {
    let placement = match weights {
        Weights::Gguf => place(footprint, budget),
        Weights::Safetensors if cfg!(target_os = "linux") => place_on_gpu(footprint, budget),
        Weights::Safetensors => None,
    };
    match placement {
        None => Fit::None,
        // Unified memory (Apple Silicon) runs every layer on the GPU.
        Some(p) if p.all_layers_on_gpu => Fit::Gpu,
        Some(p) if p.gpu_layers > 0 => Fit::Partial,
        Some(_) => Fit::Cpu,
    }
}

/// Quantisations in the order they are preferred among choices that fit equally well: a good
/// balance of size and quality first. Others come after, smallest first.
const QUANT_PREFERENCE: &[&str] = &[
    "Q4_K_M", "Q5_K_M", "Q6_K", "Q8_0", "Q4_K_S", "IQ4_XS", "Q4_0", "Q5_K_S", "Q5_0", "Q3_K_M",
    "IQ3_M", "Q3_K_L", "Q3_K_S", "IQ3_XXS", "Q2_K",
];

/// How a choice ranks in [`pick`]: fit, size class, list order, quantisation, size; lower wins.
type RankKey = (Fit, u8, usize, usize, u64);

fn size_rank(size: &str) -> u8 {
    match size {
        "large" => 0,
        "medium" => 1,
        _ => 2,
    }
}

/// The candidates that can meet `need`, in list order. For [`Need::Context`], only those
/// reading at least `context_tokens`.
pub fn candidates_for(
    list: &[SuggestionCandidate],
    need: Need,
    context_tokens: Option<u64>,
) -> Vec<&SuggestionCandidate> {
    list.iter()
        .filter(|c| c.capabilities.iter().any(|cap| cap == need.capability()))
        .filter(|c| context_tokens.is_none_or(|tokens| u64::from(c.context) >= tokens))
        .collect()
}

/// A repository and quantisation to offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub repo: String,
    pub quant: String,
    /// The local model id it will have once downloaded.
    pub model_id: String,
    /// The download's size, the projector included.
    pub size_bytes: u64,
    pub fit: Fit,
    pub mmproj: bool,
}

/// The projector `hf::choose` downloads with `mmproj`: the F16 one when there are several.
fn projector_size(files: &[RepoFile]) -> u64 {
    let found = projectors(files);
    found
        .iter()
        .find(|file| file.path.to_ascii_lowercase().contains("f16"))
        .or(found.first())
        .map_or(0, |file| file.size)
}

/// Chooses what to offer from `listed` (candidates with their Hub file listings): each
/// candidate's GGUF quantisations are sized against `budget`, and the best is taken by
/// fit (GPU, then partial offload, then CPU; never one that does not fit), then size class
/// (larger first), then the candidate's place in the list, then [`QUANT_PREFERENCE`], then
/// smaller size. A vision candidate's projector counts toward its size.
pub fn pick(listed: &[(&SuggestionCandidate, Vec<RepoFile>)], budget: Budget) -> Option<Pick> {
    let mut best: Option<(RankKey, Pick)> = None;
    for (order, (candidate, files)) in listed.iter().enumerate() {
        let extra = if candidate.mmproj {
            projector_size(files)
        } else {
            0
        };
        for variant in variants(files)
            .iter()
            .filter(|v| v.weights == Weights::Gguf)
        {
            let size = variant.size_bytes() + extra;
            let fit = fit(size, Weights::Gguf, budget);
            if fit == Fit::None {
                continue;
            }
            let key = (
                fit,
                size_rank(&candidate.size),
                order,
                quant_rank(variant),
                size,
            );
            if best.as_ref().is_none_or(|(best_key, _)| key < *best_key) {
                best = Some((
                    key,
                    Pick {
                        repo: candidate.repo.clone(),
                        quant: variant.name.clone(),
                        model_id: variant.model_id(&candidate.repo),
                        size_bytes: size,
                        fit,
                        mmproj: candidate.mmproj,
                    },
                ));
            }
        }
    }
    best.map(|(_, pick)| pick)
}

fn quant_rank(variant: &Variant) -> usize {
    QUANT_PREFERENCE
        .iter()
        .position(|quant| quant.eq_ignore_ascii_case(&variant.name))
        .unwrap_or(QUANT_PREFERENCE.len())
}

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
const KV_PER_BILLION: u64 = 16 * 1024;
const KV_PER_TOKEN_MIN: u64 = 32 * 1024;
const KV_PER_TOKEN_MAX: u64 = 512 * 1024;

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
fn bits_per_weight(quant: &str) -> f64 {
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
fn low_bit(quant: &str) -> bool {
    let quant = quant.to_ascii_uppercase();
    ["IQ1", "IQ2", "Q2_", "TQ1", "TQ2"]
        .iter()
        .any(|prefix| quant.starts_with(prefix))
}

/// A parameter count guessed from a variant's size and quantisation.
pub fn guess_parameters(size_bytes: u64, quant: &str) -> u64 {
    (size_bytes as f64 * 8.0 / bits_per_weight(quant)) as u64
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// How one variant sits on the machine: its size with the projector, its KV cache and its
/// parameter count, and how it fits.
struct Sizing {
    size: u64,
    kv: u64,
    parameters: u64,
    fit: Fit,
    cpu_moe_layers: u32,
}

/// Sizes `variant` of `candidate` for a KV cache of `context` tokens; `None` when it does not fit.
fn size_variant(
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
fn recommendation_reason(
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
type VariantKey = (bool, Fit, usize, u64);

/// The best variant of `candidate` that fits, with its preference key.
fn best_variant(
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
