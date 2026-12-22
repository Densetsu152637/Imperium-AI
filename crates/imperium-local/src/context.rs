//! How much context a local model's agents get and how big its KV cache is.
//!
//! llama.cpp reserves the whole KV cache (`--ctx-size`) when the server starts and cannot grow
//! it in place. Reserved but empty cells cost memory, not bandwidth (attention reads only the
//! filled ones), so what is kept small is the reservation:
//!
//! - The **ceiling** is the most one agent may use: the least of what the model was trained
//!   for, the configured limit (`auto` sets none), and the largest pool that fits beside the
//!   weights without pushing layers off the GPU. Compaction is planned against it.
//! - The **pool** is what the server reserves. By default (`runtime.llamacpp.initial_pool =
//!   "auto"`) it starts at the ceiling, so one agent never makes it grow and a long conversation
//!   never restarts the model; only several agents filling it together grow it, up to what
//!   fits. With a numeric `initial_pool` it starts there (or at what the first call needs) and,
//!   when a call needs more, grows by doubling, capped at the ceiling. A grown pool takes a restart, made between calls; the supervisor shrinks it back
//!   when the model is unloaded.

use imperium_config::{ModelLaunch, NO_CONTEXT_LIMIT};

/// The ceiling of an `auto` context when the model does not say what it was trained for.
pub const UNKNOWN_TRAINED_CONTEXT: u32 = 32_768;
/// Pools grow to multiples of this many tokens.
pub const GROW_ALIGN: u32 = 1024;
/// Smallest pool the fit search considers.
pub const MIN_FIT_TOKENS: u32 = 1024;
/// The fewest tokens a model's pool and context are cut to so its layers stay on the GPU (or
/// its context, if smaller): below this an agent cannot work, and layers go to the CPU instead.
pub const MIN_WORKING_CONTEXT: u32 = 8192;
/// Largest pool the fit search considers.
const MAX_FIT_TOKENS: u32 = 1 << 24;
/// Tokens of reply a call is assumed to need when replies are not capped.
pub const UNCAPPED_REPLY_TOKENS: u32 = 8192;

/// Tokens a call needs in the pool: its prompt, the reply it may generate, and what it may think
/// beyond the reply cap (`extra_reply`). `None` when the prompt is unknown, so the need cannot be
/// told.
pub fn demand(prompt_tokens: Option<u32>, max_output_tokens: u32, extra_reply: u32) -> Option<u32> {
    let reply = reply_tokens(max_output_tokens).saturating_add(extra_reply);
    prompt_tokens.map(|prompt| prompt.saturating_add(reply))
}

/// Tokens a reply is reserved: the cap `max_output_tokens`, or [`UNCAPPED_REPLY_TOKENS`] when
/// replies are not capped (0).
pub fn reply_tokens(max_output_tokens: u32) -> u32 {
    if max_output_tokens > 0 {
        max_output_tokens
    } else {
        UNCAPPED_REPLY_TOKENS
    }
}

/// The upper end of the fit search for `launch`: every slot at the full context (its own limit
/// and what the model was trained for, assumed for an `auto` context of a model that does not
/// say), or its pool if larger. No pool is ever worth more than that.
pub fn search_limit(launch: &ModelLaunch, trained: Option<u64>) -> u32 {
    trained_cap(launch, trained)
        .min(launch.context)
        .saturating_mul(launch.slots.max(1))
        .max(launch.pool_tokens)
        .clamp(MIN_FIT_TOKENS, MAX_FIT_TOKENS)
}

fn trained_cap(launch: &ModelLaunch, trained: Option<u64>) -> u32 {
    match trained {
        Some(trained) => u32::try_from(trained).unwrap_or(u32::MAX).max(1),
        None if launch.context_auto => UNKNOWN_TRAINED_CONTEXT,
        None => NO_CONTEXT_LIMIT,
    }
}

/// The largest pool in `lo..=hi` for which `fits` holds, assuming that once a pool does not fit
/// no larger one does; `lo` when none does. Found to [`GROW_ALIGN`] tokens.
pub fn largest_fitting(lo: u32, hi: u32, fits: impl Fn(u32) -> bool) -> u32 {
    if hi <= lo || !fits(lo) {
        return lo;
    }
    if fits(hi) {
        return hi;
    }
    // `fits(good)`, `!fits(bad)`.
    let (mut good, mut bad) = (lo, hi);
    while bad - good > GROW_ALIGN {
        let mid = good + (bad - good) / 2;
        if fits(mid) {
            good = mid;
        } else {
            bad = mid;
        }
    }
    good
}

/// `launch` with its context and pool sized for one model: `trained` is the context the model
/// was trained for, `fit` the largest pool that fits (see [`largest_fitting`]), `grown` the pool
/// the model's calls have asked for so far, and `slot_aware` whether the runtime shares one
/// pool between slots (llama.cpp) rather than sizing its own (vLLM).
///
/// The KV memory is what gives way first: a model whose weights fit on the GPU keeps every
/// layer there, and its pool (fixed by a setting or not) is cut to the tokens left, never below
/// [`MIN_WORKING_CONTEXT`] (or the context, if smaller). The context becomes the ceiling; a pool
/// no setting fixes starts at the larger of `grown` and its start (the ceiling when its start is
/// `auto`, [`ModelLaunch::pool_start_auto`], else the initial pool), capped at what fits ([`ModelLaunch::pool_max`]), which may be more than one context so several agents
/// fill it.
/// Slots never size the pool. A fixed pool that does not fit is cut and flagged
/// ([`ModelLaunch::pool_clamped`]).
pub fn size(
    launch: &ModelLaunch,
    trained: Option<u64>,
    fit: u32,
    grown: u32,
    slot_aware: bool,
) -> ModelLaunch {
    let mut sized = launch.clone();
    let wanted = launch.context.min(trained_cap(launch, trained)).max(1);
    // The most KV the memory takes, but always a working context.
    let room = fit.max(MIN_WORKING_CONTEXT.min(wanted));
    if launch.pool_fixed && slot_aware {
        // The pool is what a setting fixed, cut to what fits with the layers on the GPU; one
        // agent may use at most all of it.
        sized.pool_tokens = launch.pool_tokens.min(room).max(1);
        sized.pool_clamped = sized.pool_tokens < launch.pool_tokens;
        sized.pool_max = sized.pool_tokens;
        sized.context = wanted.min(sized.pool_tokens);
        return sized;
    }
    let initial = launch.pool_tokens.max(1);
    sized.context = wanted.min(room);
    sized.pool_clamped = false;
    if !slot_aware {
        // vLLM sizes its own KV cache; the pool only estimates its memory.
        sized.pool_tokens = if launch.pool_fixed {
            launch.pool_tokens
        } else {
            sized.context
        };
        sized.pool_max = sized.pool_tokens;
        return sized;
    }
    sized.pool_max = room;
    // An `auto` start is the ceiling, the most one agent may use, so no agent's call ever
    // restarts the model to grow the pool; a configured start grows on demand. Either way a
    // pool several agents grew together starts at that size, up to what fits, so the restart a
    // growth takes is never to the size the model already runs with.
    let start = if launch.pool_start_auto {
        sized.context
    } else {
        initial
    };
    sized.pool_tokens = start.max(grown).min(room);
    sized
}

/// The pool to restart with so a call needing `need` tokens fits, growing from `pool` by
/// doubling, rounded up to [`GROW_ALIGN`], capped at `ceiling`; `None` when `pool` already
/// holds it or cannot grow.
pub fn grow_target(pool: u32, need: u32, ceiling: u32) -> Option<u32> {
    if need <= pool || pool >= ceiling {
        return None;
    }
    let need = need.min(ceiling);
    let mut target = pool.max(GROW_ALIGN);
    while target < need {
        target = target.saturating_mul(2);
    }
    let aligned = target.div_ceil(GROW_ALIGN).saturating_mul(GROW_ALIGN);
    Some(aligned.min(ceiling)).filter(|&target| target > pool)
}

/// A KV cache's element type (`--cache-type-k` and `--cache-type-v`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheType {
    F16,
    Q8_0,
    Q4_0,
}

impl CacheType {
    pub const ALL: [CacheType; 3] = [CacheType::F16, CacheType::Q8_0, CacheType::Q4_0];

    /// Bytes per element: q8_0 and q4_0 store blocks of 32 with a 2-byte scale.
    pub fn element_bytes(self) -> f64 {
        match self {
            CacheType::F16 => 2.0,
            CacheType::Q8_0 => 34.0 / 32.0,
            CacheType::Q4_0 => 18.0 / 32.0,
        }
    }
}

/// How a model's KV cache grows with its context: elements (keys and values) each token adds
/// in the full-attention layers, and in the sliding-window layers, which keep at most
/// `window` tokens.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KvShape {
    pub full_elements: u64,
    pub window_elements: u64,
    pub window: Option<u64>,
    /// False when an attention kind not modelled was counted as full attention.
    pub exact: bool,
    /// What the estimate leaves out, when it is not exact.
    pub note: Option<String>,
    /// The embedding width and the vocabulary, which size the runtime's compute buffers
    /// ([`crate::planner::runtime_overhead`]); absent when the header does not say.
    #[serde(default)]
    pub embedding: Option<u64>,
    #[serde(default)]
    pub vocab: Option<u64>,
}

impl KvShape {
    /// Bytes per token of the full-attention layers and of the windowed ones.
    pub fn bytes_per_token(&self, cache: CacheType) -> (u64, u64) {
        let bytes = |elements: u64| (elements as f64 * cache.element_bytes()).ceil() as u64;
        (bytes(self.full_elements), bytes(self.window_elements))
    }

    /// The runtime's overhead beside the weights and the cache at `context` tokens.
    pub fn overhead(&self, context: u64) -> u64 {
        crate::planner::runtime_overhead(context, self.embedding, self.vocab)
    }

    /// The cache for `context` tokens.
    pub fn bytes(&self, context: u64, cache: CacheType) -> u64 {
        let (full, window) = self.bytes_per_token(cache);
        let windowed = self.window.map_or(context, |w| context.min(w));
        full.saturating_mul(context)
            .saturating_add(window.saturating_mul(windowed))
    }

    /// The shape a GGUF header describes. Sliding-window layers are counted from a per-layer
    /// pattern, a period (`sliding_window_pattern`), or the period llama.cpp fixes for the
    /// architecture; multi-head latent attention caches the latent and the rotary part once per
    /// layer (llama.cpp keeps the values as a view of it). A window with no known pattern, and
    /// state-space hybrids that do not say which layers hold attention are counted as full
    /// attention and marked not exact; one that gives `full_attention_interval` counts only
    /// those layers.
    pub fn from_gguf(info: &crate::gguf::GgufInfo) -> Result<KvShape, String> {
        let total_layers = info.block_count.ok_or("the header gives no layer count")?;
        // A hybrid model's linear-attention layers keep a small fixed state, not a cache.
        let layers = info.kv_layers().unwrap_or(total_layers);
        if let Some(rank) = info.kv_lora_rank {
            let rope = info.rope_dimension_count.unwrap_or(0);
            return Ok(KvShape {
                embedding: info.embedding_length,
                vocab: info.vocab_size,
                full_elements: layers.saturating_mul(rank + rope),
                window_elements: 0,
                window: None,
                exact: true,
                note: None,
            });
        }
        let heads = info.head_count.ok_or("the header gives no head count")?;
        let kv_heads = info.head_count_kv.unwrap_or(heads);
        let head_dim = info.embedding_length.map(|width| width / heads.max(1));
        let key = info
            .key_length
            .or(head_dim)
            .ok_or("the header gives no head size")?;
        let value = info.value_length.or(head_dim).unwrap_or(key);
        let per_layer = kv_heads.saturating_mul(key + value);
        let arch = info.architecture.as_deref().unwrap_or_default();
        let windowed = match (info.sliding_window, &info.sliding_window_layers) {
            (Some(_), Some(flags)) => {
                Some(flags.iter().take(layers as usize).filter(|f| **f).count() as u64)
            }
            (Some(_), None) => info
                .sliding_window_period
                .or_else(|| known_period(arch))
                .map(|period| windowed_layers(layers, period)),
            (None, _) => Some(0),
        };
        let mut shape = match windowed {
            Some(windowed) => KvShape {
                embedding: info.embedding_length,
                vocab: info.vocab_size,
                full_elements: (layers - windowed.min(layers)).saturating_mul(per_layer),
                window_elements: windowed.min(layers).saturating_mul(per_layer),
                window: (windowed > 0).then_some(info.sliding_window).flatten(),
                exact: true,
                note: None,
            },
            None => KvShape {
                embedding: info.embedding_length,
                vocab: info.vocab_size,
                full_elements: layers.saturating_mul(per_layer),
                window_elements: 0,
                window: None,
                exact: false,
                note: Some(
                    "some layers use a sliding window whose pattern the header does not give; \
                     counted as full attention"
                        .into(),
                ),
            },
        };
        if info.ssm && info.full_attention_interval.is_none() {
            shape.exact = false;
            shape.note = Some(
                "a hybrid model with state-space layers; every layer counted as attention".into(),
            );
        }
        Ok(shape)
    }

    /// The shape a Hugging Face `config.json` describes (its `text_config` for a multimodal
    /// model): `num_hidden_layers`, `num_key_value_heads`, `head_dim` (or `hidden_size /
    /// num_attention_heads`), `layer_types` for sliding-window layers, and `kv_lora_rank` with
    /// `qk_rope_head_dim` for latent attention.
    pub fn from_config(config: &serde_json::Value) -> Result<KvShape, String> {
        let config = config
            .get("text_config")
            .filter(|c| c.is_object())
            .unwrap_or(config);
        let number = |key: &str| config.get(key).and_then(serde_json::Value::as_u64);
        let layers = number("num_hidden_layers").ok_or("config.json gives no num_hidden_layers")?;
        if let Some(rank) = number("kv_lora_rank") {
            let rope = number("qk_rope_head_dim").unwrap_or(0);
            return Ok(KvShape {
                embedding: number("hidden_size"),
                vocab: number("vocab_size"),
                full_elements: layers.saturating_mul(rank + rope),
                window_elements: 0,
                window: None,
                exact: true,
                note: None,
            });
        }
        let heads =
            number("num_attention_heads").ok_or("config.json gives no num_attention_heads")?;
        let kv_heads = number("num_key_value_heads").unwrap_or(heads);
        let head_dim = match number("head_dim") {
            Some(dim) => dim,
            None => {
                number("hidden_size").ok_or("config.json gives no head_dim or hidden_size")?
                    / heads.max(1)
            }
        };
        let per_layer = kv_heads.saturating_mul(2 * head_dim);
        let window = number("sliding_window");
        let uses_window = window.is_some()
            && config
                .get("use_sliding_window")
                .and_then(serde_json::Value::as_bool)
                != Some(false);
        let types = config
            .get("layer_types")
            .and_then(serde_json::Value::as_array);
        let (windowed, exact) = match (uses_window, types) {
            (false, _) => (0, true),
            (true, Some(types)) => (
                types
                    .iter()
                    .take(layers as usize)
                    .filter(|kind| kind.as_str() == Some("sliding_attention"))
                    .count() as u64,
                true,
            ),
            (true, None) => (0, false),
        };
        Ok(KvShape {
            embedding: number("hidden_size"),
            vocab: number("vocab_size"),
            full_elements: (layers - windowed.min(layers)).saturating_mul(per_layer),
            window_elements: windowed.min(layers).saturating_mul(per_layer),
            window: (windowed > 0).then_some(window).flatten(),
            exact,
            note: (!exact).then(|| {
                "a sliding window with no per-layer types; counted as full attention".to_string()
            }),
        })
    }
}

/// The period llama.cpp sets in code for architectures whose headers name a window but no
/// pattern: every `period`-th layer has full attention.
fn known_period(arch: &str) -> Option<u64> {
    match arch {
        "gemma2" | "gpt-oss" => Some(2),
        "cohere2" => Some(4),
        "gemma3" => Some(6),
        _ => None,
    }
}

/// Layers with a window when every `period`-th layer (the last of each group) has full
/// attention, as llama.cpp lays them out; a period of 0 windows every layer.
fn windowed_layers(layers: u64, period: u64) -> u64 {
    if period == 0 {
        return layers;
    }
    (0..layers)
        .filter(|layer| layer % period < period - 1)
        .count() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{INITIAL_POOL_TOKENS, LlamaCppSettings};

    fn launch(context: Option<u32>, pool: Option<u32>) -> ModelLaunch {
        let mut launch = LlamaCppSettings {
            backend: "auto".into(),
            custom_path: None,
            find_existing: true,
            auto_install: false,
            update_external: "off".into(),
            check_updates: false,
            prefer_user_build: false,
            idle_unload_s: 900,
            context: context.map_or(imperium_config::ContextLimit::Auto, Into::into),
            parallel: 2,
            slots: None,
            pool_tokens: pool,
            initial_pool: imperium_config::ContextLimit::Tokens(
                imperium_config::INITIAL_POOL_TOKENS,
            ),
            cache_type: "f16".into(),
            flash_attn: "auto".into(),
            max_output_tokens: 8192,
            models: Default::default(),
            max_thinking_tokens: 4096,
            ram_headroom_mb: 0,
            cache_ram_mb: 0,
            swap_cache_mb: 0,
            min_residency_s: 30,
            max_swaps_per_min: 6,
            swap_gain: 2.0,
            gpu_rebalance: true,
            max_wait_s: 600,
            extra_args: Vec::new(),
        }
        .default_launch();
        launch.max_output_tokens = 8192;
        launch
    }

    #[test]
    fn the_ceiling_is_the_least_of_trained_configured_and_fit() {
        let auto = launch(None, None);
        // Trained for 256k, 128k fits: an agent may use 128k, and the pool starts small.
        let sized = size(&auto, Some(262_144), 131_072, 0, true);
        assert_eq!(
            (sized.context, sized.pool_tokens),
            (131_072, INITIAL_POOL_TOKENS)
        );
        // Everything fits: the trained context is the ceiling.
        assert_eq!(
            size(&auto, Some(262_144), u32::MAX, 0, true).context,
            262_144
        );
        // A configured limit below both wins.
        let fixed = launch(Some(65_536), None);
        assert_eq!(
            size(&fixed, Some(262_144), 131_072, 0, true).context,
            65_536
        );
        // A model that does not say what it was trained for gets a modest `auto` ceiling, and a
        // configured limit is taken as it is.
        assert_eq!(
            size(&auto, None, u32::MAX, 0, true).context,
            UNKNOWN_TRAINED_CONTEXT
        );
        assert_eq!(size(&fixed, None, u32::MAX, 0, true).context, 65_536);
        // When little fits, the pool and context are cut to what does, but never below a
        // working context (or the configured one, if smaller).
        let sized = size(&auto, Some(262_144), 2048, 0, true);
        assert_eq!(
            (sized.context, sized.pool_tokens),
            (MIN_WORKING_CONTEXT, MIN_WORKING_CONTEXT)
        );
        let small = launch(Some(4096), None);
        let sized = size(&small, Some(262_144), 2048, 0, true);
        assert_eq!((sized.context, sized.pool_tokens), (4096, 4096));
        let sized = size(&small, Some(262_144), u32::MAX, 0, true);
        assert_eq!((sized.context, sized.pool_tokens), (4096, 8192));
    }

    #[test]
    fn an_auto_start_is_the_ceiling_and_grows_no_further_for_one_agent() {
        let auto = ModelLaunch {
            pool_start_auto: true,
            ..launch(None, None)
        };
        // 128k fits: the pool starts at the 128k ceiling, not at the initial pool.
        let sized = size(&auto, Some(262_144), 131_072, 0, true);
        assert_eq!((sized.context, sized.pool_tokens), (131_072, 131_072));
        // More fits than one agent may use: the pool starts at the trained ceiling, and only
        // several agents together may grow it towards what fits.
        let sized = size(&auto, Some(32_768), 1 << 20, 0, true);
        assert_eq!((sized.pool_tokens, sized.pool_max), (32_768, 1 << 20));
        assert_eq!(grow_target(sized.pool_tokens, 40_000, sized.context), None);
        // What one agent asked for before makes no difference.
        assert_eq!(
            size(&auto, Some(262_144), 131_072, 65_536, true).pool_tokens,
            131_072
        );
        // A pool several agents grew together past the ceiling starts at that size, up to what
        // fits: the restart that grows it is never to the same size.
        let sized = size(&auto, Some(32_768), 1 << 20, 65_536, true);
        assert_eq!((sized.context, sized.pool_tokens), (32_768, 65_536));
        assert_eq!(
            size(&auto, Some(32_768), 49_152, 65_536, true).pool_tokens,
            49_152
        );
        // A fixed pool still wins.
        let fixed = ModelLaunch {
            pool_start_auto: false,
            ..launch(None, Some(40_960))
        };
        assert_eq!(
            size(&fixed, Some(262_144), 131_072, 0, true).pool_tokens,
            40_960
        );
    }

    #[test]
    fn a_fixed_pool_that_does_not_fit_is_cut_rather_than_moving_layers_off_the_gpu() {
        // 8 slots x 40960 tokens pinned, about 129k fit beside the weights.
        let pinned = launch(Some(40_960), Some(327_680));
        let sized = size(&pinned, Some(262_144), 129_024, 0, true);
        assert_eq!(
            (sized.context, sized.pool_tokens, sized.pool_clamped),
            (40_960, 129_024, true)
        );
        // Never below a working context, and untouched when it fits.
        let sized = size(&pinned, Some(262_144), 1024, 0, true);
        assert_eq!(sized.pool_tokens, MIN_WORKING_CONTEXT);
        let sized = size(&pinned, Some(262_144), u32::MAX, 0, true);
        assert_eq!((sized.pool_tokens, sized.pool_clamped), (327_680, false));
    }

    #[test]
    fn the_pool_grows_to_what_was_asked_up_to_the_ceiling() {
        let auto = launch(None, None);
        let sized = size(&auto, Some(262_144), 131_072, 65_536, true);
        assert_eq!(sized.pool_tokens, 65_536);
        let sized = size(&auto, Some(262_144), 131_072, 1 << 20, true);
        assert_eq!(sized.pool_tokens, 131_072, "capped at the ceiling");
        // A fixed pool never grows, and caps the ceiling.
        let fixed = launch(None, Some(32_768));
        let sized = size(&fixed, Some(262_144), 131_072, 65_536, true);
        assert_eq!((sized.context, sized.pool_tokens), (32_768, 32_768));
        // vLLM's pool is its context.
        let sized = size(&auto, Some(262_144), 131_072, 0, false);
        assert_eq!((sized.context, sized.pool_tokens), (131_072, 131_072));
    }

    #[test]
    fn growth_doubles_rounds_and_stops_at_the_ceiling() {
        assert_eq!(grow_target(16_384, 16_000, 131_072), None, "it fits");
        assert_eq!(grow_target(16_384, 20_000, 131_072), Some(32_768));
        assert_eq!(grow_target(16_384, 70_000, 131_072), Some(131_072));
        assert_eq!(grow_target(16_384, 40_000, 100_000), Some(65_536));
        assert_eq!(grow_target(16_384, 90_000, 100_000), Some(100_000));
        assert_eq!(
            grow_target(100_000, 120_000, 100_000),
            None,
            "at the ceiling"
        );
        // A pool not on the grid grows onto it.
        assert_eq!(grow_target(5000, 6000, 131_072), Some(10_240));
    }

    #[test]
    fn a_call_needs_its_prompt_and_its_reply() {
        assert_eq!(demand(Some(1000), 512, 0), Some(1512));
        assert_eq!(demand(Some(1000), 0, 0), Some(1000 + UNCAPPED_REPLY_TOKENS));
        assert_eq!(demand(Some(1000), 512, 300), Some(1812));
        assert_eq!(demand(None, 512, 300), None);
    }

    #[test]
    fn the_fit_search_finds_the_largest_pool_that_fits() {
        let found = largest_fitting(1024, 1 << 20, |t| t <= 300_000);
        assert!(found <= 300_000 && 300_000 - found <= GROW_ALIGN, "{found}");
        assert_eq!(largest_fitting(1024, 65_536, |_| true), 65_536);
        assert_eq!(largest_fitting(1024, 65_536, |_| false), 1024);
        let auto = launch(None, None);
        // Every slot (16 by default) at the full context, at most.
        assert_eq!(search_limit(&auto, Some(262_144)), 16 * 262_144);
        assert_eq!(search_limit(&auto, None), 16 * UNKNOWN_TRAINED_CONTEXT);
        assert_eq!(search_limit(&launch(Some(8192), None), None), 16 * 8192);
    }

    fn gguf(
        arch: &str,
        layers: u64,
        heads: u64,
        kv_heads: u64,
        width: u64,
    ) -> crate::gguf::GgufInfo {
        crate::gguf::GgufInfo {
            architecture: Some(arch.into()),
            block_count: Some(layers),
            head_count: Some(heads),
            head_count_kv: Some(kv_heads),
            embedding_length: Some(width),
            ..crate::gguf::GgufInfo::default()
        }
    }

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn a_grouped_query_model_caches_its_kv_heads_only() {
        // Llama 3.1 8B: 32 layers, 8 KV heads of 128: 128 KiB a token at f16, 1 GiB at 8K.
        let shape = KvShape::from_gguf(&gguf("llama", 32, 32, 8, 4096)).unwrap();
        assert!(shape.exact && shape.window.is_none());
        assert_eq!(shape.bytes_per_token(CacheType::F16), (131_072, 0));
        assert_eq!(shape.bytes(8192, CacheType::F16), GIB);
        // q8_0 and q4_0 blocks: 34 and 18 bytes per 32 elements.
        assert_eq!(shape.bytes_per_token(CacheType::Q8_0).0, 69_632);
        assert_eq!(shape.bytes_per_token(CacheType::Q4_0).0, 36_864);
    }

    #[test]
    fn a_model_without_grouped_query_attention_caches_every_head() {
        // Llama 2 7B: 32 layers, 32 heads of 128: 512 KiB a token, 2 GiB at 4K.
        let shape = KvShape::from_gguf(&gguf("llama", 32, 32, 32, 4096)).unwrap();
        assert_eq!(shape.bytes_per_token(CacheType::F16).0, 524_288);
        assert_eq!(shape.bytes(4096, CacheType::F16), 2 * GIB);
    }

    #[test]
    fn sliding_window_layers_hold_at_most_the_window() {
        // Gemma 3 27B: 62 layers, 16 KV heads of 128, a 1024-token window on five layers of
        // every six (the period llama.cpp fixes): 52 windowed layers, 10 full.
        let mut info = gguf("gemma3", 62, 32, 16, 5376);
        info.key_length = Some(128);
        info.value_length = Some(128);
        info.sliding_window = Some(1024);
        let shape = KvShape::from_gguf(&info).unwrap();
        assert!(shape.exact);
        assert_eq!(shape.window, Some(1024));
        assert_eq!(shape.bytes_per_token(CacheType::F16), (81_920, 425_984));
        assert_eq!(
            shape.bytes(8192, CacheType::F16),
            81_920 * 8192 + 425_984 * 1024
        );
        // Below the window every layer holds the whole context.
        assert_eq!(shape.bytes(512, CacheType::F16), (81_920 + 425_984) * 512);
        // A per-layer pattern in the header wins.
        info.sliding_window_layers = Some((0..62).map(|layer| layer % 2 == 0).collect());
        let shape = KvShape::from_gguf(&info).unwrap();
        assert_eq!(
            shape.bytes_per_token(CacheType::F16),
            (31 * 8192, 31 * 8192)
        );
        // A window with no pattern on an architecture llama.cpp gives none: full, an estimate.
        info.architecture = Some("newarch".into());
        info.sliding_window_layers = None;
        let shape = KvShape::from_gguf(&info).unwrap();
        assert!(!shape.exact && shape.note.is_some());
        assert_eq!(shape.bytes_per_token(CacheType::F16), (62 * 8192, 0));
    }

    #[test]
    fn latent_attention_caches_the_latent_and_the_rotary_part() {
        // DeepSeek V3: 61 layers, a 512 latent and 64 rotary dimensions.
        let mut info = gguf("deepseek2", 61, 128, 128, 7168);
        info.kv_lora_rank = Some(512);
        info.rope_dimension_count = Some(64);
        let shape = KvShape::from_gguf(&info).unwrap();
        assert!(shape.exact);
        assert_eq!(shape.bytes_per_token(CacheType::F16).0, 61 * 576 * 2);
        // A hybrid with state-space layers is an upper bound.
        let mut hybrid = gguf("granitehybrid", 40, 32, 8, 4096);
        hybrid.ssm = true;
        assert!(!KvShape::from_gguf(&hybrid).unwrap().exact);
        // One that says which layers hold attention is exact, and counts only those.
        hybrid.full_attention_interval = Some(4);
        let shape = KvShape::from_gguf(&hybrid).unwrap();
        assert!(shape.exact);
        assert_eq!(shape.full_elements, 10 * 8 * 2 * (4096 / 32));
        assert_eq!(
            shape.bytes_per_token(CacheType::Q8_0).0 * 16 / 17,
            shape.full_elements
        );
        assert!(KvShape::from_gguf(&crate::gguf::GgufInfo::default()).is_err());
    }

    #[test]
    fn config_json_gives_the_same_shape() {
        // Qwen3 8B: 36 layers, 8 KV heads of 128; its window is switched off.
        let qwen = serde_json::json!({
            "num_hidden_layers": 36, "num_attention_heads": 32, "num_key_value_heads": 8,
            "head_dim": 128, "hidden_size": 4096, "sliding_window": 4096,
            "use_sliding_window": false
        });
        let shape = KvShape::from_config(&qwen).unwrap();
        assert!(shape.exact);
        assert_eq!(shape.bytes_per_token(CacheType::F16), (147_456, 0));
        // No head_dim: hidden_size / heads.
        let plain = serde_json::json!({
            "num_hidden_layers": 32, "num_attention_heads": 32, "hidden_size": 4096
        });
        assert_eq!(
            KvShape::from_config(&plain)
                .unwrap()
                .bytes_per_token(CacheType::F16)
                .0,
            524_288
        );
        // Per-layer types, nested in text_config.
        let mixed = serde_json::json!({"text_config": {
            "num_hidden_layers": 4, "num_attention_heads": 8, "num_key_value_heads": 2,
            "head_dim": 64, "sliding_window": 128,
            "layer_types": ["sliding_attention", "full_attention",
                            "sliding_attention", "full_attention"]
        }});
        let shape = KvShape::from_config(&mixed).unwrap();
        assert_eq!(shape.window, Some(128));
        assert_eq!(
            shape.bytes_per_token(CacheType::F16),
            (2 * 256 * 2, 2 * 256 * 2)
        );
        // A window and no types: counted as full, an estimate.
        let unknown = serde_json::json!({
            "num_hidden_layers": 4, "num_attention_heads": 8, "head_dim": 64,
            "sliding_window": 128
        });
        assert!(!KvShape::from_config(&unknown).unwrap().exact);
        assert!(KvShape::from_config(&serde_json::json!({})).is_err());
    }
}
