//! Hugging Face Hub downloads: listing a repository's files, choosing the ones a runtime needs
//! (a GGUF quantisation for llama.cpp, or a safetensors folder for vLLM), and downloading them
//! with resume and SHA256 checks into `<dir>/<owner>/<repo>/`, where the scanner finds them.

/// The public Hub; `HF_ENDPOINT` overrides it, as it does for `huggingface_hub`.
pub const DEFAULT_ENDPOINT: &str = "https://huggingface.co";
/// The quantisation chosen when a request names neither a quantisation nor a file.
pub const DEFAULT_QUANT: &str = "Q4_K_M";
/// The keychain secret read for a token when `HF_TOKEN` is not set.
pub const TOKEN_SECRET: &str = "huggingface";

#[cfg(test)]
pub(crate) mod fake;

mod download;
mod error;
mod header;
mod hub;
mod names;
mod search;
#[cfg(test)]
mod tests;
mod variants;

pub use download::Progress;
pub use error::HfError;
pub use header::{HEADER_CAP, HEADER_FIRST, HeaderError};
pub use hub::Hub;
pub use search::{Card, MAX_CARD_BYTES, MAX_SEARCH_LIMIT, ModelSummary, Search, SearchSort};
pub use variants::{
    Choice, RepoFile, Variant, Weights, choose, default_variant, projectors, variants,
};
