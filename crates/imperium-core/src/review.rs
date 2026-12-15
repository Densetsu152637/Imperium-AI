//! The review pane: what a session changed since one of its checkpoints, file by
//! file as unified diff hunks. Accepting a hunk keeps it and stops showing it (it joins the
//! review's base, a commit on `refs/imperium/review/<session>`); rejecting one reverts it in the
//! working tree. Then the changed files are committed, or the branch is pushed and a pull
//! request opened with `gh`; both are permission-gated (`git_commit`, `open_pull_request`) and
//! ask by default.
//!
//! Like checkpoints, everything runs through [`crate::safe_git`]: contents are read as stored,
//! never through a repository's filters or diff drivers, and diffs are computed here. The
//! commit is the one step that uses git's porcelain (`add`, `commit`), with hooks and fsmonitor
//! off; a repository whose own config names filter drivers or a signing program is refused, so
//! nothing a repository's config names runs in the daemon.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use imperium_api::RuleAction;
use imperium_policy::permissions::Target;
use imperium_protocol::methods::{
    ReviewAction, ReviewFile, ReviewHunk, SessionReviewCommitParams, SessionReviewCommitResult,
    SessionReviewHunkParams, SessionReviewHunkResult, SessionReviewParams,
    SessionReviewPullRequestParams, SessionReviewPullRequestResult, SessionReviewResult,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};

use crate::checkpoints::{
    Entry, Files, blob, commit_files, commit_tree, differing, remove_file, safe_relative,
    write_file, write_tree,
};
use crate::safe_git::{self, command, run, run_with_input, text};
use crate::state::DaemonState;

mod actions;
mod commit;
mod diff;
mod pull_request;
pub(crate) use actions::act_on_hunk;
pub(crate) use actions::permitted;
pub(crate) use actions::review;
use actions::{find_repo, idle, set_base};
pub(crate) use commit::suggested_message;
use diff::{contents, file_id, hunk_id, hunks_of, result_mode, review_file, texts};

pub(crate) use commit::Step;
pub(crate) use commit::check_repository_config;
pub(crate) use commit::commit;

use pull_request::find_gh;
pub(crate) use pull_request::pull_request;
#[cfg(test)]
mod tests;

/// Where review bases live in a repository.
pub(crate) const REF_PREFIX: &str = "refs/imperium/review";

/// Lines of context around each change.
const CONTEXT: usize = 3;

/// A file bigger than this is shown as changed without its lines.
const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

/// The permission rule names for the two gated steps.
pub(crate) const COMMIT_TOOL: &str = "git_commit";
pub(crate) const PULL_REQUEST_TOOL: &str = "open_pull_request";

/// Which checkpoint a session's review compares against, and the base each repository's review
/// has reached by accepting hunks, kept beside the checkpoint records.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    since: u32,
    /// Repository root to its review base commit.
    bases: std::collections::BTreeMap<String, String>,
}

fn saved_path(state: &DaemonState, session_id: &str) -> PathBuf {
    crate::checkpoints::records_dir(state.data_dir(), session_id).join("review.json")
}

fn load(state: &DaemonState, session_id: &str, since: u32) -> Saved {
    std::fs::read_to_string(saved_path(state, session_id))
        .ok()
        .and_then(|text| serde_json::from_str::<Saved>(&text).ok())
        .filter(|saved| saved.since == since)
        .unwrap_or(Saved {
            since,
            bases: Default::default(),
        })
}

fn save(state: &DaemonState, session_id: &str, saved: &Saved) -> Result<(), String> {
    let path = saved_path(state, session_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(saved).map_err(|error| error.to_string())?;
    std::fs::write(path, text).map_err(|error| error.to_string())
}

/// The ref keeping the review base of the session's `index`th repository.
fn base_ref(session_id: &str, index: usize) -> String {
    if index == 0 {
        format!("{REF_PREFIX}/{session_id}")
    } else {
        format!("{REF_PREFIX}/{session_id}-{index}")
    }
}

/// One repository's review: the base's files and the working tree's.
struct RepoReview {
    top: PathBuf,
    base_commit: String,
    /// The files at the review's checkpoint.
    checkpoint: Files,
    /// The checkpoint with the accepted hunks applied.
    base: Files,
    /// The files the session's turns changed from the checkpoint on.
    touched: BTreeSet<String>,
    working: Files,
}

/// What a session's review starts from: its checkpoint, and each repository's base.
struct Context {
    since: u32,
    repos: Vec<RepoReview>,
    suggested_message: String,
    checkpoints: Vec<imperium_protocol::methods::SessionCheckpoint>,
}

fn context(
    state: &DaemonState,
    session_id: &str,
    since: Option<u32>,
) -> Result<Option<Context>, String> {
    let session = state
        .session(session_id)
        .ok_or_else(|| format!("no running session {session_id}"))?;
    let Some(checkpoints) = state.checkpoints_of(session_id) else {
        return Ok(None);
    };
    let list = checkpoints.list();
    // The session's start: its first checkpoint.
    let Some(chosen) = (match since {
        Some(number) => Some(
            list.iter()
                .find(|checkpoint| checkpoint.number == number)
                .ok_or_else(|| format!("no checkpoint {number}"))?,
        ),
        None => list.first(),
    }) else {
        return Ok(Some(Context {
            since: 0,
            repos: Vec::new(),
            suggested_message: String::new(),
            checkpoints: list,
        }));
    };
    let saved = load(state, session_id, chosen.number);
    let mut touched = checkpoints.touched_since(chosen.number);
    let mut repos = Vec::new();
    for repo in &chosen.repos {
        let top = PathBuf::from(&repo.root);
        let base_commit = saved
            .bases
            .get(&repo.root)
            .cloned()
            .unwrap_or_else(|| repo.commit.clone());
        let checkpoint = commit_files(&top, &repo.commit)?;
        let base = if base_commit == repo.commit {
            checkpoint.clone()
        } else {
            commit_files(&top, &base_commit)?
        };
        let working = checkpoints.working_files(&top)?;
        repos.push(RepoReview {
            top,
            base_commit,
            checkpoint,
            base,
            working,
            touched: touched.remove(&repo.root).unwrap_or_default(),
        });
    }
    let title = state.summary(&session).title;
    let mut context = Context {
        since: chosen.number,
        repos,
        suggested_message: String::new(),
        checkpoints: list.clone(),
    };
    context.suggested_message = suggested_message(&title, &changed_paths_all(&context));
    Ok(Some(context))
}

/// The paths that differ between a repository's base and working tree (submodules aside).
fn changed_paths(repo: &RepoReview) -> Vec<String> {
    session_paths(repo, &repo.base)
}

/// The files the session's turns changed that differ between `from` and the working tree.
fn session_paths(repo: &RepoReview, from: &Files) -> Vec<String> {
    differing(from, &repo.working)
        .into_iter()
        .filter(|path| repo.touched.contains(path))
        .collect()
}

/// Everything the session changed since the checkpoint, reviewed or not.
fn changed_paths_all(context: &Context) -> Vec<String> {
    context
        .repos
        .iter()
        .flat_map(|repo| session_paths(repo, &repo.checkpoint))
        .collect()
}
