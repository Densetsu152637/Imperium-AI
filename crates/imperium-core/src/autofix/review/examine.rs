//! What one pass owes one pull request: reads its state, decides which work is due (review
//! feedback, a merge conflict or failing checks), takes it in the ledger and starts the wake.

use std::sync::Arc;

use imperium_github::{Check, GitHub, PrStatus};

use super::entry::{Cursor, Entry};
use super::feedback::{Arrival, Item, raise_review_hook, read_feedback};
use super::ledger::{Running, budget_spent};
use super::owner::{checkout_problem, owns, ready};
use super::wake::wake;
use super::work::{Place, Wake, Work, not_woken};
use crate::DaemonState;
use crate::autofix::{announce_with, conflict, tail};

/// The longest failure log a CI wake hands the session.
const LOG_CHARS: usize = 6000;

/// What a pass found due on a pull request, in the order the answers take precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Due {
    /// A merge conflict with the base branch.
    Conflict,
    /// A new failing head commit.
    Ci,
    /// New review feedback from people with write access.
    Review,
}

impl Due {
    /// The trigger the events name.
    fn trigger(self) -> &'static str {
        match self {
            Due::Conflict => "conflict",
            Due::Ci => "ci",
            Due::Review => "review",
        }
    }

    /// What is waiting, for the notice that the attempts are used up.
    fn waiting(self) -> &'static str {
        match self {
            Due::Conflict => "a merge conflict is",
            Due::Ci => "failing checks are",
            Due::Review => "review comments are",
        }
    }
}

/// The notices of one examination: each is sent once per run, naming the work that was due.
struct Notice<'a> {
    state: &'a DaemonState,
    repo: &'a str,
    number: u64,
    trigger: &'static str,
    ids: &'a [u64],
}

impl Notice<'_> {
    fn announce(&self, text: String) {
        announce_with(
            self.state,
            self.repo,
            self.number,
            "stopped",
            None,
            text,
            self.trigger,
            self.ids.to_vec(),
        );
    }

    /// Tells the user that work stops, the first time in this run.
    fn stop(&self, text: String) {
        if self
            .state
            .pr_monitor()
            .ledger()
            .first_stop(self.repo, self.number)
        {
            self.announce(text);
        }
    }

    /// Tells the user that today's budget stops the work, the first time today.
    fn budget_stop(&self, reason: String) {
        if self
            .state
            .pr_monitor()
            .ledger()
            .first_budget_stop(self.repo, self.number)
        {
            self.announce(reason);
        }
    }
}

/// The failing checks of the head commit.
fn failed_checks(pr: &PrStatus) -> Vec<&Check> {
    pr.checks.iter().filter(|check| check.is_failed()).collect()
}

/// Which work is due. A merge conflict with the base branch comes when there is no review
/// feedback to answer first. GitHub works `mergeable` out lazily and says `UNKNOWN` until it
/// has: that decides nothing either way, so only a reported `CONFLICTING` on a head not taken
/// before counts. It goes before the checks, which GitHub does not run on a pull request that
/// conflicts. A new failing head commit comes when there is nothing else to answer first.
fn due_work(
    entry: &Entry,
    pr: &PrStatus,
    on: &dyn Fn(&str) -> bool,
    has_feedback: bool,
) -> Option<Due> {
    if has_feedback {
        return Some(Due::Review);
    }
    let head = Some(pr.head_sha.as_str());
    if on("resolve_conflicts")
        && pr.mergeable == "CONFLICTING"
        && entry.conflict_sha.as_deref() != head
    {
        return Some(Due::Conflict);
    }
    let ci_due = on("fix_ci") && !failed_checks(pr).is_empty() && entry.ci_sha.as_deref() != head;
    ci_due.then_some(Due::Ci)
}

/// Whether the work may go on: the attempts are not used up, today's budget is not spent and the
/// branch is in this repository (a pull request from a fork, or whose fork is gone, has its
/// branch somewhere the daemon does not push to). Tells the user once when it may not.
async fn may_wake(
    state: &Arc<DaemonState>,
    github: &Arc<dyn GitHub>,
    entry: &Entry,
    due: Due,
    max: u32,
    notice: &Notice<'_>,
) -> bool {
    let (repo, number) = (entry.repo.as_str(), entry.number);
    if entry.attempts >= max {
        notice.stop(format!(
            "new {} waiting, but {max} wakes did not end in a push you accepted; leaving it to you (turn auto-fix off and on to start over)",
            due.waiting()
        ));
        return false;
    }
    if let Some(reason) = budget_spent(state) {
        notice.budget_stop(reason);
        return false;
    }
    match github.pr_head_repo(repo, number).await {
        Ok(Some(head)) if head.eq_ignore_ascii_case(repo) => true,
        Ok(_) => {
            notice.stop("this pull request comes from a fork, whose branch auto-fix cannot push to; leaving it to you".to_string());
            false
        }
        Err(error) if imperium_github::is_unsupported(&error) => true,
        Err(error) => {
            tracing::warn!(%repo, pr = number, %error, "could not tell where the pull request's branch is");
            false
        }
    }
}

/// Where the wake runs. The ledger names an owner, but the daemon takes the session only if it
/// is bound to this pull request now and its folder is this repository's checkout: a changed or
/// forged file cannot aim a wake at another session. `None` when the session is busy, and the
/// user hears when that goes on.
async fn choose_place(
    state: &Arc<DaemonState>,
    entry: &Entry,
    pr: &PrStatus,
    notice: &Notice<'_>,
) -> Option<Place> {
    let (repo, number) = (entry.repo.as_str(), entry.number);
    let mut owner = None;
    if let Some(session) = entry.owner.as_deref().and_then(|id| state.load_session(id)) {
        // The check walks folders and runs git: not on an async worker.
        let (daemon, held, name) = (Arc::clone(state), Arc::clone(&session), repo.to_string());
        let owned = tokio::task::spawn_blocking(move || owns(&daemon, &held, &name, number))
            .await
            .unwrap_or(false);
        owner = owned.then_some(session);
    }
    let Some(session) = owner else {
        return Some(Place::Replacement(
            "the session that owned this pull request was deleted or archived, or is no longer bound to it"
                .to_string(),
        ));
    };
    if !ready(&session) {
        // Busy with the user's own turn, or with subagents (working or paused): the work is
        // looked at again on the next pass.
        not_woken(
            state,
            repo,
            number,
            session.id(),
            notice.trigger,
            notice.ids,
        );
        return None;
    }
    // The checkout of the repository the session works in (its own folder, or the one under
    // a parent folder the pull request's repository was found in).
    // A checkout gone since the check is not owned: the work goes to a replacement session.
    let dir = match crate::pr_monitor::work_folder(
        Arc::clone(&session),
        repo.to_string(),
        Some(pr.head_ref.clone()),
    )
    .await
    {
        Ok(dir) => std::path::PathBuf::from(dir),
        Err(reason) => return Some(Place::Replacement(reason)),
    };
    match checkout_problem(&dir, repo, &pr.head_ref, &pr.head_sha).await {
        Some(problem) => Some(Place::Replacement(problem)),
        None => Some(Place::Owner(session)),
    }
}

/// What the wake answers. A conflict needs a base branch name that can be used, or the work is
/// left to the user; a failing commit hands over the first failed check's log.
async fn build_work(
    github: &Arc<dyn GitHub>,
    due: Due,
    pr: &PrStatus,
    items: Vec<Item>,
    notice: &Notice<'_>,
) -> Option<Work> {
    match due {
        Due::Conflict if !conflict::usable_branch(&pr.base_ref) => {
            notice.stop(
                "the pull request's base branch name cannot be used; leaving it to you".to_string(),
            );
            None
        }
        Due::Conflict => Some(Work::Conflict {
            base: pr.base_ref.clone(),
        }),
        Due::Ci => {
            let failed = failed_checks(pr);
            let url = failed.first()?.details_url.clone();
            let log = match github.failure_log(notice.repo, &url).await {
                Ok(log) => tail(&log, LOG_CHARS),
                Err(error) => format!("(the log could not be read: {error})"),
            };
            Some(Work::Ci {
                checks: failed.iter().map(|check| check.name.clone()).collect(),
                url,
                log,
            })
        }
        Due::Review => Some(Work::Review(items)),
    }
}

/// From here the work is taken: the cursor passes the comments (or the failing commit is
/// recorded) and the attempt counts, so a restart or a failed wake does not handle it twice.
fn take_work(
    state: &Arc<DaemonState>,
    entry: &Entry,
    due: Due,
    head: &str,
    (cursor, ignored): (Cursor, u32),
) {
    let head = head.to_string();
    state
        .pr_monitor()
        .ledger()
        .update(state, &entry.repo, entry.number, |e| {
            e.cursor = cursor;
            match due {
                Due::Ci => e.ci_sha = Some(head),
                Due::Conflict => e.conflict_sha = Some(head),
                Due::Review => {}
            }
            e.attempts += 1;
            e.untrusted_handled = true;
            e.ignored = e.ignored.saturating_add(ignored);
        });
}

/// The pull request's status, when it is still open: one that is not is finished in the ledger,
/// and one that cannot be read is looked at again next pass.
async fn open_pull_request(
    state: &Arc<DaemonState>,
    github: &Arc<dyn GitHub>,
    entry: &Entry,
) -> Option<PrStatus> {
    let (repo, number) = (entry.repo.as_str(), entry.number);
    let pr = match github.pr_status(repo, number).await {
        Ok(pr) => pr,
        Err(error) => {
            tracing::warn!(%repo, pr = number, %error, "could not read the pull request for its comments");
            return None;
        }
    };
    if pr.state != "OPEN" {
        state.pr_monitor().ledger().finish(state, repo, number);
        return None;
    }
    Some(pr)
}

/// A pass that read comments but has nothing due: the cursor still moves past them (when it
/// did), the card's counts follow and the hook is told.
fn record_quiet_pass(
    state: &Arc<DaemonState>,
    entry: &Entry,
    (cursor, ignored): (Cursor, u32),
    arrived: &[Arrival],
) {
    if cursor == entry.cursor {
        return;
    }
    let (repo, number) = (entry.repo.as_str(), entry.number);
    state
        .pr_monitor()
        .ledger()
        .update(state, repo, number, |e| {
            e.cursor = cursor;
            e.ignored = e.ignored.saturating_add(ignored);
        });
    state.pr_monitor().announce_flags(state, repo, number);
    raise_review_hook(state, entry, arrived);
}

/// Examines one claimed pull request and, when work is due and allowed, takes it and starts its
/// wake in the background.
pub(super) async fn examine(
    state: &Arc<DaemonState>,
    github: &Arc<dyn GitHub>,
    entry: Entry,
    running: Running,
) {
    let ledger = state.pr_monitor().ledger();
    let (repo, number) = (entry.repo.clone(), entry.number);
    let Some(pr) = open_pull_request(state, github, &entry).await else {
        return;
    };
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
    let Some(due) = due_work(&entry, &pr, &on, !items.is_empty()) else {
        record_quiet_pass(state, &entry, (cursor, ignored), &arrived);
        return;
    };
    let ids: Vec<u64> = items.iter().map(|item| item.comment.id).collect();
    let notice = Notice {
        state,
        repo: &repo,
        number,
        trigger: due.trigger(),
        ids: &ids,
    };
    if !may_wake(
        state,
        github,
        &entry,
        due,
        settings.github.autofix.max_attempts_per_pr,
        &notice,
    )
    .await
    {
        return;
    }
    let Some(place) = choose_place(state, &entry, &pr, &notice).await else {
        return;
    };
    let Some(work) = build_work(github, due, &pr, items, &notice).await else {
        return;
    };
    take_work(state, &entry, due, &pr.head_sha, (cursor, ignored));
    state.pr_monitor().announce_flags(state, &repo, number);
    raise_review_hook(state, &entry, &arrived);
    let before = entry;
    let entry = ledger
        .entry(&repo, number)
        .unwrap_or_else(|| before.clone());
    tokio::spawn(wake(
        Arc::clone(state),
        Arc::clone(github),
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn status(mergeable: &str, conclusions: &[Option<&str>]) -> PrStatus {
        PrStatus {
            node_id: String::new(),
            number: 1,
            title: String::new(),
            url: String::new(),
            state: "OPEN".into(),
            is_draft: false,
            head_ref: "feat".into(),
            head_sha: "h1".into(),
            base_ref: "main".into(),
            is_in_merge_queue: false,
            review_decision: None,
            mergeable: mergeable.into(),
            merge_state: String::new(),
            auto_merge: None,
            checks: conclusions
                .iter()
                .enumerate()
                .map(|(at, conclusion)| Check {
                    name: format!("c{at}"),
                    status: "COMPLETED".into(),
                    conclusion: conclusion.map(str::to_string),
                    details_url: format!("u{at}"),
                })
                .collect(),
        }
    }

    fn entry() -> Entry {
        Entry::new("o/r", 1, PathBuf::new())
    }

    fn all(_: &str) -> bool {
        true
    }

    #[test]
    fn feedback_comes_before_a_conflict_and_a_conflict_before_failing_checks() {
        let pr = status("CONFLICTING", &[Some("FAILURE")]);
        assert_eq!(due_work(&entry(), &pr, &all, true), Some(Due::Review));
        assert_eq!(due_work(&entry(), &pr, &all, false), Some(Due::Conflict));
        let pr = status("MERGEABLE", &[Some("SUCCESS"), Some("FAILURE")]);
        assert_eq!(due_work(&entry(), &pr, &all, false), Some(Due::Ci));
    }

    #[test]
    fn nothing_is_due_for_unknown_mergeability_passing_checks_or_a_head_taken_before() {
        let mut taken = entry();
        taken.conflict_sha = Some("h1".into());
        taken.ci_sha = Some("h1".into());
        let pr = status("CONFLICTING", &[Some("FAILURE")]);
        assert_eq!(due_work(&taken, &pr, &all, false), None);
        let pr = status("UNKNOWN", &[Some("SUCCESS"), None]);
        assert_eq!(due_work(&entry(), &pr, &all, false), None);
        let pr = status("CONFLICTING", &[Some("FAILURE")]);
        assert_eq!(
            due_work(&entry(), &pr, &|name| name == "fix_ci", false),
            Some(Due::Ci)
        );
        assert_eq!(due_work(&entry(), &pr, &|_| false, false), None);
    }

    #[test]
    fn the_triggers_and_waiting_texts_are_fixed() {
        assert_eq!(
            [Due::Conflict, Due::Ci, Due::Review].map(Due::trigger),
            ["conflict", "ci", "review"]
        );
        assert_eq!(
            [Due::Conflict, Due::Ci, Due::Review].map(Due::waiting),
            [
                "a merge conflict is",
                "failing checks are",
                "review comments are"
            ]
        );
    }
}
