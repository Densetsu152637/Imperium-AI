//! Sessions started on git worktrees: each environment folder inside a git repository is
//! replaced by a new worktree of that repository on a new branch, so the session's changes stay
//! apart from the checkout the user works in. Folders outside a repository are used as they are.
//!
//! Where they go is a [`Layout`] built from `[worktrees]` (`location`, `base` and the limits)
//! and an environment's own worktree folder: `<folder>/<repo name>/<branch>` for the latter,
//! and otherwise inside the repository in `.worktrees/<branch>` (added to the repository's
//! `.git/info/exclude` so it is never committed), under the data folder, beside the
//! repository, or at a custom path. Removing one keeps its branch.
//!
//! The limits count the worktrees the daemon made: those in the folders it makes them in or
//! that a session records, not those on a branch with a given prefix.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use imperium_config::{Settings, WorktreeLocation};
use imperium_protocol::methods::SessionWorktree;
use sha2::{Digest, Sha256};

mod clean;
mod create;
mod disk;
mod layout;
mod query;
pub(crate) use clean::has_populated_submodule;
pub(crate) use clean::registered_root;
pub(crate) use create::apply;
pub(crate) use create::create;
use create::start_point;
pub(crate) use disk::disk_use;
use disk::{forget_figure, tree_bytes};
pub(crate) use layout::Layout;
pub(crate) use layout::Place;
pub(crate) use layout::normalised;
pub(crate) use layout::within;
use layout::{custom_root, data_folder, plain};

pub(crate) use clean::Cleaned;
pub(crate) use clean::remove;
pub(crate) use clean::remove_one;
pub(crate) use clean::remove_unless_unmerged;

pub(crate) use query::base_tip;
pub(crate) use query::divergence;
pub(crate) use query::is_dirty;
pub(crate) use query::listed;
pub(crate) use query::merge_base;
#[cfg(test)]
mod tests;

/// Runs git in `dir` with nothing from the repository's config able to run (hooks and
/// fsmonitor off, no network; [`crate::safe_git`]), returning its trimmed output or its error
/// message.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    crate::safe_git::run(crate::safe_git::command(dir).args(args))
        .map(|out| crate::safe_git::text(&out))
}

/// Refuses a repository whose own config names programs a checkout would run (filter drivers;
/// the review's commit list): `worktree add` checks files out in the daemon.
fn check_filters(repo: &Path) -> Result<(), String> {
    crate::review::check_repository_config(repo, crate::review::Step::Checkout, "add the worktree")
}

/// The top folder of the repository `folder` is in, if it is in one.
pub(crate) fn repository(folder: &Path) -> Option<PathBuf> {
    let top = git(folder, &["rev-parse", "--show-toplevel"]).ok()?;
    // git prints forward slashes on Windows; compare canonical paths (written plainly, since
    // git does not take Windows' `\\?\` paths).
    let top = PathBuf::from(top).canonicalize().ok()?;
    Some(PathBuf::from(plain(&top)))
}

/// Whether `folder` looks like it is inside a git repository: it or a parent holds `.git`. A
/// cheap check for listings; starting worktrees asks git itself.
pub(crate) fn in_repository(folder: &Path) -> bool {
    folder.ancestors().any(|dir| dir.join(".git").exists())
}
