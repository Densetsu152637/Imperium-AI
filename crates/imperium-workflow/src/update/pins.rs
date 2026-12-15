//! The records of what is pinned and what is pending, and the store that holds them.

use super::error::UpdateError;
use super::snapshot::Snapshot;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

/// An accepted version of a pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub url: String,
    /// The SHA-256 of the pack's content ([`Snapshot::hash`]).
    pub hash: String,
    /// The commit it was fetched at.
    pub commit: String,
    /// When it was accepted, in seconds since the Unix epoch.
    pub accepted: u64,
}

/// A fetched version waiting for the user's decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub url: String,
    pub hash: String,
    pub commit: String,
    pub fetched: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Pins {
    #[serde(default)]
    pub(super) packs: BTreeMap<String, Pin>,
}

/// A pinned pack that is ready to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedPack {
    pub name: String,
    pub dir: PathBuf,
    pub hash: String,
}

/// The pinned packs that passed their hash check, and what was skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pinned {
    pub packs: Vec<PinnedPack>,
    pub notices: Vec<String>,
}

/// A pinned version with its content.
#[derive(Debug, Clone)]
pub struct PinnedSnapshot {
    pub pin: Pin,
    pub snapshot: Snapshot,
}

#[derive(Debug, thiserror::Error)]
pub enum AcceptError {
    #[error("{0} has no pending update; run imperium pack check first")]
    NoPending(String),
    #[error(
        "that is not the pending version ({0}); read it with imperium pack diff and pass its hash"
    )]
    HashMismatch(String),
    #[error(
        "this update has changes that may loosen what agents must do (see the marked items); read them, then accept again with --allow-loosening"
    )]
    Loosening,
    #[error("the pending update is not a loadable pack: {0}")]
    NotAPack(String),
    #[error("the staged files no longer match their hash; run imperium pack check again")]
    Tampered,
    #[error(transparent)]
    Update(#[from] UpdateError),
}

/// How long a verified [`PackStore::pinned`] result is reused, so one session start (which asks
/// for the packs and for their personalities) and a settings screen hash the packs once.
pub(super) const PINNED_TTL: Duration = Duration::from_secs(2);

pub(super) static PINNED_CACHE: Mutex<BTreeMap<PathBuf, (Instant, Pinned)>> =
    Mutex::new(BTreeMap::new());

/// Pins and pending updates, under `<data>/packs/`.
#[derive(Debug, Clone)]
pub struct PackStore {
    pub(super) root: PathBuf,
}
