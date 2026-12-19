//! GitHub auto-fix: watches `[[github.watch]]` repositories for the user's pull requests with
//! failing checks and runs the Fix CI responder for each new failing commit. The fix is made by
//! a session in the pull request's own worktree, committed with an attribution trailer, and
//! pushed to the pull request's branch only after approval (`push = "ask"`, the default) —
//! never force-pushed, merged, or closed.
//!
//! The work is split by responsibility: [`poll`] finds the failing commits, [`fix`] runs the
//! session, [`deliver`] commits and pushes what it changed, [`targets`] vets what git may reach,
//! [`prompt`] builds the text other people's words appear in, and [`review`] wakes a session for
//! review comments.

use std::path::PathBuf;
use std::time::Duration;

use imperium_config::Settings;
use imperium_protocol::methods::{AUTOFIX_EVENT, AutofixEventParams};

use crate::DaemonState;

pub(crate) mod conflict;
mod deliver;
mod fix;
#[cfg(test)]
mod git_fixture;
mod poll;
mod prompt;
pub(crate) mod review;
mod targets;

pub use fix::fix_ci;
pub use prompt::{ci_config_paths, ci_prompt, push_approval};

pub(crate) use deliver::{Delivered, Delivery, deliver};
pub(crate) use fix::fix_ci_options;
pub(crate) use poll::start;
pub(crate) use prompt::{DATA_MARK, is_invisible, neutralise, nonce, replace_marker};
pub(crate) use targets::{
    check_fetch_target, check_push_target, prepare_worktree, repository_allows,
};

/// Tools the fix session may use without asking: file writes and edits in its own worktree.
/// `run_command` is deliberately absent: the CI log the session reads is third-party text, and
/// a command (with network access and the user's `gh` login in reach) could exfiltrate
/// credentials, so every command waits in the approval queue.
pub const FIX_TOOLS: [&str; 2] = ["write_file", "edit_file"];
/// Longest failure log handed to the session.
const LOG_CHARS: usize = 6000;
/// How long a Fix CI session may run.
const FIX_TIMEOUT: Duration = Duration::from_secs(1800);

/// The daemon's own worktree for a pull request of `repo`.
fn worktree_path(
    _settings: &Settings,
    data_dir: &std::path::Path,
    repo: &str,
    number: u64,
) -> PathBuf {
    data_dir
        .join("worktrees")
        .join(repo.replace('/', "__"))
        .join(format!("pr-{number}"))
}

/// The last `chars` characters of `text`.
fn tail(text: &str, chars: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(chars)).collect()
}

/// Tells clients how a CI fix of the pull request is going.
fn announce(
    state: &DaemonState,
    repo: &str,
    number: u64,
    status: &str,
    session_id: Option<String>,
    summary: String,
) {
    announce_with(
        state,
        repo,
        number,
        status,
        session_id,
        summary,
        "ci",
        Vec::new(),
    );
}

/// Like [`announce`], saying what started the work and, for a review, which comments did.
#[allow(clippy::too_many_arguments)]
fn announce_with(
    state: &DaemonState,
    repo: &str,
    number: u64,
    status: &str,
    session_id: Option<String>,
    summary: String,
    trigger: &str,
    comment_ids: Vec<u64>,
) {
    tracing::info!(%repo, pr = number, %status, %trigger, "auto-fix");
    state.announce(
        AUTOFIX_EVENT,
        AutofixEventParams {
            repo: repo.to_string(),
            pull_request: number,
            status: status.to_string(),
            session_id,
            summary,
            trigger: trigger.to_string(),
            comment_ids,
        },
    );
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn the_tail_keeps_the_last_characters() {
        assert_eq!(tail("abcdef", 3), "def");
        assert_eq!(tail("ab", 3), "ab");
        assert_eq!(tail("héllo", 4), "éllo");
    }

    #[test]
    fn the_worktree_of_a_pull_request_is_under_the_data_folder() {
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        assert_eq!(
            worktree_path(&settings, Path::new("data"), "o/r", 7),
            Path::new("data")
                .join("worktrees")
                .join("o__r")
                .join("pr-7")
        );
    }
}
