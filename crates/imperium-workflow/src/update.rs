//! Policy pack updates: a pack fetched from a source the user configured is compared with the
//! version already pinned, shown as a diff in plain words, and applied only when the user
//! accepts it. Accepted versions are pinned by the SHA-256 of their content, which is checked
//! again every time a session loads the pack.
//!
//! This module holds the parts that need no network: reading a folder into a [`Snapshot`],
//! hashing it, the [`Diff`] between two snapshots, the user's source list ([`Sources`]) and the
//! on-disk [`PackStore`] of pins and pending updates. Fetching is the caller's job.

mod diff;
mod error;
mod findings;
mod pins;
mod snapshot;
mod sources;
mod store;
#[cfg(test)]
mod tests;

pub use diff::{Area, Change, Diff, FileChange, Finding};
pub use error::UpdateError;
pub use pins::{AcceptError, PackStore, Pending, Pin, Pinned, PinnedPack, PinnedSnapshot};
pub use snapshot::{
    MAX_FILE_BYTES, MAX_FILES, MAX_TOTAL_BYTES, MIN_HASH_PREFIX, Snapshot, valid_name,
};
pub use sources::{Source, Sources, check_revision, check_url};
