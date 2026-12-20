//! How large a KV pool a mixture-of-experts model may have: the speed-versus-context trade.
//!
//! A MoE model keeps every layer on the GPU even when its experts do not fit: `--n-cpu-moe N`
//! leaves the experts of the first `N` layers in RAM, where the CPU runs them. Every token pays
//! for each expert layer left in RAM, so the number of such layers sets decode speed, and the
//! KV pool takes the VRAM those experts would use. Sizing the pool first and placing experts in
//! what is left (the plain rule for a dense model, whose layers all stay on the GPU) therefore
//! trades speed for context without saying so: a large ceiling pushes experts to the CPU and
//! the GPU idles while the CPU works.
//!
//! [`MoeContextPolicy::Speed`] (the default) prices that trade: the experts are placed first,
//! at [`MOE_MIN_CONTEXT`] tokens, and the
//! pool may grow only while no further expert layer moves to RAM. The ceiling is smaller than
//! the memory would allow with experts spilled; [`MoeContextPolicy::Context`] keeps that larger
//! ceiling (the rule before this module) for an owner who wants context over speed.

use crate::context::largest_fitting;
use crate::planner::Placement;

/// The context a MoE model's experts are placed for under [`MoeContextPolicy::Speed`]: enough
/// for an agent to work in (a system prompt, tool schemas, a file or two and the reply), far
/// above the bare minimum ([`crate::context::MIN_WORKING_CONTEXT`]) that dense models are cut
/// to. A model that cannot hold the experts it wants beside this much KV spills them to RAM,
/// as before: the context floor wins over expert residency, and speed wins above the floor.
pub const MOE_MIN_CONTEXT: u32 = 32_768;

/// What gives way when the KV pool and the experts of a MoE model compete for VRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MoeContextPolicy {
    /// The pool stops growing where the next token of context would move an expert layer to
    /// RAM: decode speed first.
    #[default]
    Speed,
    /// The pool grows as far as all layers stay on the GPU, spilling experts to RAM to make
    /// room for it: context first.
    Context,
}

/// The largest pool in `lo..=hi` that `place` accepts, keeping every layer on the GPU when the
/// model is wholly on it at `lo`.
///
/// With `keep_experts` (a MoE model under [`MoeContextPolicy::Speed`]) the pool must also leave
/// no more expert layers in RAM than at [`MOE_MIN_CONTEXT`] tokens (or `hi`
/// if smaller): the split the pool starts from, which later growth may not worsen. `place`
/// is the planner's placement of the model for a pool of that many tokens.
pub fn fit_pool(
    lo: u32,
    hi: u32,
    keep_experts: bool,
    place: impl Fn(u32) -> Option<Placement>,
) -> u32 {
    let Some(base) = place(lo) else {
        return lo;
    };
    let whole = base.all_layers_on_gpu;
    let experts_ram = if keep_experts {
        place(MOE_MIN_CONTEXT.min(hi).max(lo))
            .unwrap_or(base)
            .cpu_moe_layers
    } else {
        u32::MAX
    };
    largest_fitting(lo, hi, |tokens| {
        place(tokens)
            .is_some_and(|p| (!whole || p.all_layers_on_gpu) && p.cpu_moe_layers <= experts_ram)
    })
}

/// Whether the experts of a model with `expert_layers` layers of them are kept first when
/// sizing the pool under `policy`.
pub fn keeps_experts(policy: MoeContextPolicy, expert_layers: u32) -> bool {
    policy == MoeContextPolicy::Speed && expert_layers > 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::MIN_FIT_TOKENS;
    use crate::planner::{Budget, Experts, Footprint, RUNTIME_OVERHEAD_BYTES, place};
    use imperium_config::CpuMoeLayers;

    const GIB: u64 = 1024 * 1024 * 1024;
    const MB: u64 = 1_000_000;

    /// A 16 GB card with 15 GiB free (the desktop takes the rest) and 40 GB of RAM to spend.
    fn card_16gb() -> Budget {
        Budget {
            vram_bytes: 15 * GIB,
            ram_bytes: 40_000 * MB,
            unified: false,
        }
    }

    /// Qwen3-Coder-30B-A3B Q4_K_M: 48 layers of 128 experts, 17.0 GB of them and 0.7 GB besides;
    /// the KV cache takes 96 KiB a token (4 KV heads of 128, K and V at f16).
    fn qwen3_coder_30b(tokens: u32) -> Footprint {
        Footprint {
            weights_bytes: 17_700 * MB,
            kv_bytes: 98_304 * u64::from(tokens),
            layers: Some(48),
            max_gpu_layers: None,
            draft: Default::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
            experts: Experts {
                per_layer_bytes: 17_000 * MB / 48,
                first_layer: 0,
                layers: 48,
                in_ram: CpuMoeLayers::Auto,
            },
        }
    }

    /// Qwen4-35B-A3B Q3_K_M: 41 layers of 256 experts, 15.72 GB of them and 1.65 GB besides;
    /// 20 KiB of KV a token (10 attention layers).
    fn qwen4_35b(tokens: u32) -> Footprint {
        Footprint {
            weights_bytes: 17_370 * MB,
            kv_bytes: 20_480 * u64::from(tokens),
            layers: Some(41),
            max_gpu_layers: None,
            draft: Default::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
            experts: Experts {
                per_layer_bytes: 15_720 * MB / 41,
                first_layer: 0,
                layers: 41,
                in_ram: CpuMoeLayers::Auto,
            },
        }
    }

    fn placed(footprint: fn(u32) -> Footprint) -> impl Fn(u32) -> Option<Placement> {
        move |tokens| place(footprint(tokens), card_16gb())
    }

    fn ceiling(footprint: fn(u32) -> Footprint, keep_experts: bool) -> u32 {
        fit_pool(MIN_FIT_TOKENS, 262_144, keep_experts, placed(footprint))
    }

    fn experts_in_ram(footprint: fn(u32) -> Footprint, tokens: u32) -> u32 {
        placed(footprint)(tokens).expect("fits").cpu_moe_layers
    }

    #[test]
    fn the_context_first_ceiling_pushes_experts_to_ram() {
        // The rule before: the pool grows while all layers stay on the GPU, so the larger
        // pool is paid for in expert layers moved to the CPU.
        for footprint in [qwen3_coder_30b as fn(u32) -> Footprint, qwen4_35b] {
            let long = ceiling(footprint, false);
            let working = experts_in_ram(footprint, MOE_MIN_CONTEXT);
            assert!(
                experts_in_ram(footprint, long) > working,
                "{long} tokens costs experts: {} vs {working}",
                experts_in_ram(footprint, long)
            );
        }
    }

    #[test]
    fn the_speed_ceiling_keeps_the_experts_the_working_context_leaves_on_the_gpu() {
        for footprint in [qwen3_coder_30b as fn(u32) -> Footprint, qwen4_35b] {
            let working = experts_in_ram(footprint, MOE_MIN_CONTEXT);
            let fast = ceiling(footprint, true);
            assert!(fast >= MOE_MIN_CONTEXT, "a working context remains: {fast}");
            assert_eq!(experts_in_ram(footprint, fast), working, "at {fast} tokens");
            assert!(
                fast < ceiling(footprint, false),
                "speed gives up context: {fast} vs {}",
                ceiling(footprint, false)
            );
            // One alignment step more would move an expert layer to RAM.
            assert!(
                experts_in_ram(footprint, fast + 2 * crate::context::GROW_ALIGN) > working
                    || fast + 2 * crate::context::GROW_ALIGN > 262_144
            );
        }
    }

    #[test]
    fn a_model_whose_experts_all_fit_still_grows_until_one_would_move() {
        // 6 GiB of experts and weights leave the 15 GiB card room for a long pool with every
        // expert on the GPU; the ceiling is where the first would spill.
        let small = |tokens: u32| Footprint {
            weights_bytes: 6 * GIB,
            kv_bytes: 98_304 * u64::from(tokens),
            layers: Some(48),
            max_gpu_layers: None,
            draft: Default::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
            experts: Experts {
                per_layer_bytes: 5 * GIB / 48,
                first_layer: 0,
                layers: 48,
                in_ram: CpuMoeLayers::Auto,
            },
        };
        let place_small = |tokens| place(small(tokens), card_16gb());
        let fast = fit_pool(MIN_FIT_TOKENS, 262_144, true, place_small);
        let long = fit_pool(MIN_FIT_TOKENS, 262_144, false, place_small);
        assert_eq!(place_small(fast).unwrap().cpu_moe_layers, 0);
        assert!(fast > MOE_MIN_CONTEXT);
        assert!(long >= fast);
    }

    #[test]
    fn a_dense_model_is_sized_as_before() {
        let dense = |tokens: u32| Footprint {
            weights_bytes: 8 * GIB,
            kv_bytes: 131_072 * u64::from(tokens),
            layers: Some(32),
            max_gpu_layers: None,
            draft: Default::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
            experts: Experts::default(),
        };
        let place_dense = |tokens| place(dense(tokens), card_16gb());
        assert!(!keeps_experts(
            MoeContextPolicy::Speed,
            dense(0).experts.layers
        ));
        let ceiling = fit_pool(MIN_FIT_TOKENS, 262_144, false, place_dense);
        assert_eq!(
            ceiling,
            largest_fitting(MIN_FIT_TOKENS, 262_144, |t| {
                place_dense(t).is_some_and(|p| p.all_layers_on_gpu)
            })
        );
        assert!(ceiling > MOE_MIN_CONTEXT);
    }

    #[test]
    fn the_context_policy_leaves_the_rule_unchanged() {
        assert!(!keeps_experts(MoeContextPolicy::Context, 48));
        assert!(keeps_experts(MoeContextPolicy::Speed, 48));
        assert!(!keeps_experts(MoeContextPolicy::Speed, 0));
    }

    #[test]
    fn a_pool_that_does_not_fit_even_the_least_is_the_least() {
        assert_eq!(fit_pool(1024, 4096, true, |_| None), 1024);
    }
}
