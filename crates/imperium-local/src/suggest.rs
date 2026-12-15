//! Model download suggestions: deciding when a session's best available model is poor for what
//! it needs, and which repository and quantisation from the curated list
//! (`[[models.suggestions]]`) to offer, sized to this machine. Both are pure functions over
//! what the caller gathered (local models, routing, the Hub's listings), so they are
//! deterministic and tested without hardware or a network.
//!
//! The rules are documented in docs/04-models-and-routing.md#model-download-suggestions.

mod fit;
mod need;
mod pick;
mod recommend;
#[cfg(test)]
mod tests;

pub use fit::{ExpertShare, Fit, fit, fit_moe, fit_with_kv};
pub use need::{Detected, LocalCapability, Need, Signals, detect, mentions_image};
pub use pick::{Pick, candidates_for, pick};
pub use recommend::{
    KNOWN_PUBLISHERS, Ranked, Recommendation, Source, guess_parameters, known_publisher,
    kv_allowance, recommend,
};
