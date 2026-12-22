//! The review-comment wake: new reviews, review comments and conversation comments on a pull
//! request whose session has its auto-fix switch on wake the session that owns it, and so does a
//! new failing commit (with `fix_ci` among the responders). The text comes from other people,
//! so:
//!
//! - only a user with write access to the repository wakes anything (the permission endpoint,
//!   cached for five minutes); everyone else's comments are counted on the card and wake nothing;
//! - the text reaches the session only inside the untrusted-data envelope Fix CI uses for logs,
//!   built here by the daemon, never by the model;
//! - the woken turn runs capped: the mode is the stricter of the session's and `ask`, and every
//!   call that is not a read asks (`Permissions::cap`), nothing is pre-approved, and the
//!   session's own mode comes back when the turn and its subagents end; a replacement session
//!   for review comments is capped for its whole life (`SessionOptions::capped`), and one for a
//!   failing commit runs as Fix CI does;
//! - the owning checkout is checked first (on the pull request's branch, not behind or diverged
//!   from `origin/<branch>`, clean); when it fails, or the session is deleted or archived, a new
//!   unattended session works in the pull request's own worktree instead;
//! - the daemon, not the model, commits, and a push always waits for the user's approval, even
//!   with `push = "auto"`;
//! - a reply to a review thread is posted only after the user approved its exact text (unless
//!   `github.autofix.comment = "auto"`), defanged, with a footer, and at most
//!   `comment_replies_per_hour` per pull request;
//! - wakes stop for the day once `github.autofix.budget_usd_per_day` is spent.
//!
//! What stays across restarts (the comment cursors, the failing commit handled last, the attempt
//! count, the notice that untrusted text was handled, the replies posted) lives in the
//! [`Ledger`], a file in the data folder, because the session's own record is gone when the
//! session is archived or deleted.
//!
//! The work is split by responsibility: [`entry`] and [`ledger`] hold the state, [`feedback`]
//! reads and vets the comments, [`examine`] decides what a pass owes each pull request,
//! [`owner`] and [`turn`] decide whether and how the owning session is woken, [`wake`] does one
//! wake, and [`replies`] posts the replies in the review threads.

use std::sync::Arc;
use std::time::Duration;

use imperium_github::GitHub;

use crate::DaemonState;

mod entry;
mod examine;
mod feedback;
mod ledger;
mod owner;
#[cfg(test)]
mod parent_folder_tests;
mod prompt;
mod replies;
#[cfg(feature = "testing")]
pub mod testing;
mod turn;
mod wake;
mod work;

pub(crate) use ledger::{CiTake, Ledger, budget_spent};
pub(crate) use turn::{in_time, untag_later};

/// One pass over the pull requests whose auto-fix switch is on: reads their new comments and
/// their head commit's checks, and wakes the owning session for comments from people with
/// write access (with `address_review` among `github.autofix.responders`), for a merge conflict
/// with the base branch (with `resolve_conflicts`) and for a new failing commit (with
/// `fix_ci`).
pub(crate) async fn pass(state: &Arc<DaemonState>, github: &Arc<dyn GitHub>, force: bool) {
    let ledger = state.pr_monitor().ledger();
    ledger.ensure(state);
    let settings = state.settings();
    let responders = &settings.github.autofix.responders;
    let on = |name: &str| responders.iter().any(|responder| responder == name);
    if !on("address_review") && !on("fix_ci") && !on("resolve_conflicts") {
        return;
    }
    let every = Duration::from_secs(settings.github.autofix.poll_s.max(10));
    for (entry, running) in ledger.claim(state, force, every) {
        examine::examine(state, github, entry, running).await;
    }
}
