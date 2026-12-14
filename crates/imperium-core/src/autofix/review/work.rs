//! What a wake answers, where it runs, and what it carries.

use std::sync::Arc;

use super::entry::Entry;
use super::feedback::Item;
use super::ledger::RACED_LIMIT;
use crate::DaemonState;
use crate::autofix::announce_with;

/// What a wake answers.
pub(super) enum Work {
    /// New review feedback from people with write access.
    Review(Vec<Item>),
    /// The head commit's failed checks, with the first one's details URL and log.
    Ci {
        checks: Vec<String>,
        url: String,
        log: String,
    },
    /// The pull request conflicts with its base branch: merge `origin/<base>` into it.
    Conflict { base: String },
}

impl Work {
    pub(super) fn trigger(&self) -> &'static str {
        match self {
            Work::Review(_) => "review",
            Work::Ci { .. } => "ci",
            Work::Conflict { .. } => "conflict",
        }
    }
}

/// Where a wake runs.
pub(super) enum Place {
    /// The session that owns the pull request, in its own folder.
    Owner(Arc<imperium_engine::Session>),
    /// A new unattended session in the pull request's worktree, and why.
    Replacement(String),
}

pub(super) struct Wake {
    pub(super) entry: Entry,
    /// The entry as it was before the work was taken, for [`Ledger::give_back`].
    pub(super) before: Entry,
    pub(super) branch: String,
    /// The commit GitHub reported as the pull request's head when the work was taken.
    pub(super) head: String,
    pub(super) work: Work,
    pub(super) ids: Vec<u64>,
    pub(super) place: Place,
}

/// Counts a pass that could not wake the owning session, and tells the user at every
/// [`RACED_LIMIT`]th in a row: the work is not taken and is looked at again.
pub(super) fn not_woken(
    state: &DaemonState,
    repo: &str,
    number: u64,
    session_id: &str,
    trigger: &str,
    ids: &[u64],
) {
    let times = state.pr_monitor().ledger().note_raced(repo, number);
    if times.is_multiple_of(RACED_LIMIT) {
        tracing::warn!(%repo, pr = number, times, "the session could not be woken");
        announce_with(
            state,
            repo,
            number,
            "failed",
            Some(session_id.to_string()),
            format!(
                "the session could not be woken {times} times in a row (it was busy, had subagents working or paused, or was capped by another wake); it is tried again"
            ),
            trigger,
            ids.to_vec(),
        );
    }
}
