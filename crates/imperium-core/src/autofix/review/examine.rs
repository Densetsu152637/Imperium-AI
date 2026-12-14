//! What one pass owes one pull request: reads its state, decides which work is due (review
//! feedback, a merge conflict or failing checks), takes it in the ledger and starts the wake.

use std::path::Path;
use std::sync::Arc;

use imperium_github::GitHub;

use super::entry::Entry;
use super::feedback::{raise_review_hook, read_feedback};
use super::ledger::{Running, budget_spent};
use super::owner::{checkout_problem, owns, ready};
use super::wake::wake;
use super::work::{Place, Wake, Work, not_woken};
use crate::DaemonState;
use crate::autofix::{announce_with, conflict, tail};

/// The longest failure log a CI wake hands the session.
const LOG_CHARS: usize = 6000;

/// Examines one claimed pull request and, when work is due and allowed, takes it and starts
/// its wake in the background.
pub(super) async fn examine(
    state: &Arc<DaemonState>,
    github: &Arc<dyn GitHub>,
    entry: Entry,
    running: Running,
) {
    let ledger = state.pr_monitor().ledger();
    let (repo, number) = (entry.repo.clone(), entry.number);
    let pr = match github.pr_status(&repo, number).await {
        Ok(pr) => pr,
        Err(error) => {
            tracing::warn!(%repo, pr = number, %error, "could not read the pull request for its comments");
            return;
        }
    };
    if pr.state != "OPEN" {
        ledger.finish(state, &repo, number);
        return;
    }
    let settings = state.settings();
    let on = |name: &str| {
        settings
            .github
            .autofix
            .responders
            .iter()
            .any(|responder| responder == name)
    };
    let (items, cursor, ignored, arrived) = if on("address_review") {
        match read_feedback(state, github, &entry).await {
            Some(found) => found,
            None => return,
        }
    } else {
        (Vec::new(), entry.cursor.clone(), 0, Vec::new())
    };
    // A merge conflict with the base branch, when there is no review feedback to answer first.
    // GitHub works `mergeable` out lazily and says `UNKNOWN` until it has: that decides
    // nothing either way, so only a reported `CONFLICTING` on a head not taken before counts.
    // It goes before the checks, which GitHub does not run on a pull request that conflicts.
    let conflict_due = items.is_empty()
        && on("resolve_conflicts")
        && pr.mergeable == "CONFLICTING"
        && entry.conflict_sha.as_deref() != Some(pr.head_sha.as_str());
    // A new failing head commit, when there is nothing else to answer first.
    let failed: Vec<&imperium_github::Check> =
        pr.checks.iter().filter(|check| check.is_failed()).collect();
    let ci_due = items.is_empty()
        && !conflict_due
        && on("fix_ci")
        && !failed.is_empty()
        && entry.ci_sha.as_deref() != Some(pr.head_sha.as_str());
    if items.is_empty() && !ci_due && !conflict_due {
        if cursor != entry.cursor {
            ledger.update(state, &repo, number, |e| {
                e.cursor = cursor;
                e.ignored = e.ignored.saturating_add(ignored);
            });
            state.pr_monitor().announce_flags(state, &repo, number);
            raise_review_hook(state, &entry, &arrived);
        }
        return;
    }
    let trigger = if conflict_due {
        "conflict"
    } else if ci_due {
        "ci"
    } else {
        "review"
    };
    let ids: Vec<u64> = items.iter().map(|item| item.comment.id).collect();
    let stop = |text: String| {
        if ledger.first_stop(&repo, number) {
            announce_with(
                state,
                &repo,
                number,
                "stopped",
                None,
                text,
                trigger,
                ids.clone(),
            );
        }
    };
    let max = settings.github.autofix.max_attempts_per_pr;
    if entry.attempts >= max {
        stop(format!(
            "new {} waiting, but {max} wakes did not end in a push you accepted; leaving it to you (turn auto-fix off and on to start over)",
            if conflict_due {
                "a merge conflict is"
            } else if ci_due {
                "failing checks are"
            } else {
                "review comments are"
            }
        ));
        return;
    }
    if let Some(reason) = budget_spent(state) {
        if ledger.first_budget_stop(&repo, number) {
            announce_with(
                state,
                &repo,
                number,
                "stopped",
                None,
                reason,
                trigger,
                ids.clone(),
            );
        }
        return;
    }
    // A pull request from a fork (or whose fork is gone) has its branch somewhere the daemon
    // does not push to.
    match github.pr_head_repo(&repo, number).await {
        Ok(Some(head)) if head.eq_ignore_ascii_case(&repo) => {}
        Ok(_) => {
            stop("this pull request comes from a fork, whose branch auto-fix cannot push to; leaving it to you".to_string());
            return;
        }
        Err(error) if imperium_github::is_unsupported(&error) => {}
        Err(error) => {
            tracing::warn!(%repo, pr = number, %error, "could not tell where the pull request's branch is");
            return;
        }
    }
    // The ledger names an owner, but the daemon takes the session only if it is bound to this
    // pull request now and its folder is this repository's checkout: a changed or forged file
    // cannot aim a wake at another session.
    let owner = entry
        .owner
        .as_deref()
        .and_then(|id| state.load_session(id))
        .filter(|session| owns(state, session, &repo, number));
    let place = match owner {
        None => Place::Replacement(
            "the session that owned this pull request was deleted or archived, or is no longer bound to it"
                .to_string(),
        ),
        Some(session) => {
            if !ready(&session) {
                // Busy with the user's own turn, or with subagents (working or paused): the work
                // is looked at again on the next pass, and the user hears when that goes on.
                not_woken(state, &repo, number, session.id(), trigger, &ids);
                return;
            }
            match checkout_problem(
                Path::new(session.project_dir()),
                &repo,
                &pr.head_ref,
                &pr.head_sha,
            )
            .await
            {
                Some(problem) => Place::Replacement(problem),
                None => Place::Owner(session),
            }
        }
    };
    let work = if conflict_due {
        if !conflict::usable_branch(&pr.base_ref) {
            stop(
                "the pull request's base branch name cannot be used; leaving it to you".to_string(),
            );
            return;
        }
        Work::Conflict {
            base: pr.base_ref.clone(),
        }
    } else if ci_due {
        let url = failed[0].details_url.clone();
        let log = match github.failure_log(&repo, &url).await {
            Ok(log) => tail(&log, LOG_CHARS),
            Err(error) => format!("(the log could not be read: {error})"),
        };
        Work::Ci {
            checks: failed.iter().map(|check| check.name.clone()).collect(),
            url,
            log,
        }
    } else {
        Work::Review(items)
    };
    // From here the work is taken: the cursor passes the comments (or the failing commit is
    // recorded) and the attempt counts, so a restart or a failed wake does not handle it twice.
    let head = pr.head_sha.clone();
    ledger.update(state, &repo, number, |e| {
        e.cursor = cursor;
        if ci_due {
            e.ci_sha = Some(head);
        } else if conflict_due {
            e.conflict_sha = Some(head);
        }
        e.attempts += 1;
        e.untrusted_handled = true;
        e.ignored = e.ignored.saturating_add(ignored);
    });
    state.pr_monitor().announce_flags(state, &repo, number);
    raise_review_hook(state, &entry, &arrived);
    let before = entry;
    let entry = ledger
        .entry(&repo, number)
        .unwrap_or_else(|| before.clone());
    let state = Arc::clone(state);
    let github = Arc::clone(github);
    tokio::spawn(wake(
        state,
        github,
        Wake {
            entry,
            before,
            branch: pr.head_ref,
            head: pr.head_sha,
            work,
            ids,
            place,
        },
        running,
    ));
}
