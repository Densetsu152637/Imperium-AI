//! Choosing a curated candidate and the variant of it that suits the machine.

use super::fit::{Fit, fit};
use super::need::Need;
use crate::hf::RepoFile;
use crate::hf::Variant;
use crate::hf::Weights;
use crate::hf::projectors;
use crate::hf::variants;
use crate::planner::Budget;
use imperium_config::SuggestionCandidate;

/// Quantisations in the order they are preferred among choices that fit equally well: a good
/// balance of size and quality first. Others come after, smallest first.
pub(super) const QUANT_PREFERENCE: &[&str] = &[
    "Q4_K_M", "Q5_K_M", "Q6_K", "Q8_0", "Q4_K_S", "IQ4_XS", "Q4_0", "Q5_K_S", "Q5_0", "Q3_K_M",
    "IQ3_M", "Q3_K_L", "Q3_K_S", "IQ3_XXS", "Q2_K",
];

/// How a choice ranks in [`pick`]: fit, size class, list order, quantisation, size; lower wins.
pub(super) type RankKey = (Fit, u8, usize, usize, u64);

pub(super) fn size_rank(size: &str) -> u8 {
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
pub(super) fn projector_size(files: &[RepoFile]) -> u64 {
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

pub(super) fn quant_rank(variant: &Variant) -> usize {
    QUANT_PREFERENCE
        .iter()
        .position(|quant| quant.eq_ignore_ascii_case(&variant.name))
        .unwrap_or(QUANT_PREFERENCE.len())
}
