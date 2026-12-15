//! What can go wrong talking to the Hub.

use super::TOKEN_SECRET;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum HfError {
    #[error("{0:?} is not a Hugging Face repository id; use owner/name")]
    InvalidRepo(String),
    #[error(
        "{repo} needs a Hugging Face token (it is gated or private): set HF_TOKEN, or store one with `imperium secret set {TOKEN_SECRET}`"
    )]
    TokenNeeded { repo: String },
    #[error("the Hugging Face token was refused for {repo}; check that it is valid")]
    TokenRefused { repo: String },
    #[error(
        "access to {repo} is restricted: accept its terms at {url} with the account the token belongs to"
    )]
    Forbidden { repo: String, url: String },
    #[error("{repo} at revision {revision} was not found{hint}")]
    NotFound {
        repo: String,
        revision: String,
        hint: &'static str,
    },
    #[error("{url}: {message}")]
    Http { url: String, message: String },
    #[error("the file listing of {repo} could not be read: {message}")]
    Listing { repo: String, message: String },
    #[error("{repo} lists an unsafe file path {path:?}")]
    UnsafePath { repo: String, path: String },
    #[error("{repo} has no GGUF or safetensors weights")]
    NoWeights { repo: String },
    #[error("no GGUF file in {repo} has quantisation {quant}; it has {}", .available.join(", "))]
    NoQuant {
        repo: String,
        quant: String,
        available: Vec<String>,
    },
    #[error("quantisation {quant} matches several file sets in {repo}; pick one with --file: {}", .candidates.join(", "))]
    Ambiguous {
        repo: String,
        quant: String,
        candidates: Vec<String>,
    },
    #[error("{repo} has no file {file:?}")]
    NoFile { repo: String, file: String },
    #[error("{file} is {actual} bytes, expected {expected}")]
    Size {
        file: String,
        expected: u64,
        actual: u64,
    },
    #[error("checksum mismatch for {file}: expected {expected}, got {actual}")]
    Checksum {
        file: String,
        expected: String,
        actual: String,
    },
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
}

pub(super) fn io(context: &Path) -> impl FnOnce(std::io::Error) -> HfError + '_ {
    move |error| HfError::Io(context.display().to_string(), error)
}
