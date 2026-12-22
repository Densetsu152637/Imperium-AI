//! How a model of a given size fits a machine: GPU, partial offload, experts in RAM or CPU.

use crate::hf::Weights;
use crate::planner::Budget;
use crate::planner::Experts;
use crate::planner::Footprint;
use crate::planner::place;
use crate::planner::place_on_gpu;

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

pub(super) fn fit_footprint(footprint: Footprint, weights: Weights, budget: Budget) -> Fit {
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
