//! The polling loop: lists the failing pull requests of the watched repositories and hands each
//! new failing commit to Fix CI.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use imperium_config::GithubWatch;
use imperium_github::{FailingPr, GitHub};

use super::fix::fix_ci;
use super::{announce, review};
use crate::DaemonState;

/// Starts polling every watched repository. Returns immediately.
pub(crate) fn start(daemon: &Arc<DaemonState>, github: Arc<dyn GitHub>) {
    let settings = daemon.settings();
    let fix_ci_on = settings
        .github
        .autofix
        .responders
        .iter()
        .any(|r| r == "fix_ci");
    if !settings.github.autofix.enabled || settings.github.watch.is_empty() || !fix_ci_on {
        return;
    }
    let poll = Duration::from_secs(settings.github.autofix.poll_s.max(10));
    tokio::spawn(poll_loop(Arc::downgrade(daemon), github, poll));
}

async fn poll_loop(daemon: Weak<DaemonState>, github: Arc<dyn GitHub>, poll: Duration) {
    let mut failures = ListFailures::default();
    loop {
        let Some(state) = daemon.upgrade() else {
            return;
        };
        poll_watched(&state, &github, &mut failures).await;
        drop(state);
        tokio::time::sleep(poll).await;
    }
}

/// One pass over the watched repositories: starts Fix CI for each pull request whose latest
/// commit failed and was not handled yet. The handled commit and the attempt count are kept in
/// the review ledger, so a restart does not handle a commit again. A pull request bound to a
/// session with its auto-fix switch on is left to that session's wake.
pub(crate) async fn poll_watched(
    state: &Arc<DaemonState>,
    github: &Arc<dyn GitHub>,
    failures: &mut ListFailures,
) {
    for watch in state.settings().github.watch.clone() {
        let failing = match github.failing_prs(&watch.repo).await {
            Ok(failing) => {
                failures.succeeded(&watch.repo);
                failing
            }
            Err(error) => {
                tracing::warn!(repo = %watch.repo, %error, "could not list pull requests");
                if let Some(reason) = failures.failed(&watch.repo, &error) {
                    announce(state, &watch.repo, 0, "failed", None, reason);
                }
                continue;
            }
        };
        for pr in failing {
            if !take_failing(state, &watch, &pr) {
                continue;
            }
            let state = Arc::clone(state);
            let github = Arc::clone(github);
            let watch = watch.clone();
            tokio::spawn(async move { fix_ci(&state, github.as_ref(), &watch, &pr).await });
        }
    }
}

/// Whether Fix CI takes this failing commit now; tells the user when it stops.
fn take_failing(state: &Arc<DaemonState>, watch: &GithubWatch, pr: &FailingPr) -> bool {
    let ledger = state.pr_monitor().ledger();
    ledger.ensure(state);
    if ledger.is_bound(&watch.repo, pr.number) {
        // The bound session's wake handles it.
        return false;
    }
    if let Some(reason) = review::budget_spent(state) {
        if ledger.first_budget_stop(&watch.repo, pr.number) {
            announce(state, &watch.repo, pr.number, "stopped", None, reason);
        }
        return false;
    }
    let max = state.settings().github.autofix.max_attempts_per_pr;
    match ledger.take_ci(
        state,
        &watch.repo,
        pr.number,
        &pr.head_sha,
        &watch.project,
        max,
    ) {
        review::CiTake::Taken => true,
        review::CiTake::Spent => {
            announce(
                state,
                &watch.repo,
                pr.number,
                "stopped",
                None,
                format!(
                    "{} failed again after {max} fix attempts; leaving it to you",
                    pr.checks.join(", ")
                ),
            );
            false
        }
        review::CiTake::Seen => false,
    }
}

/// How many polls in a row must fail before a failure that might pass is reported.
const REPORT_AFTER: u32 = 3;

/// Which repositories' listing failures were reported, so the user hears about a persistent
/// failure once (as an `autofix.event` with status `failed`) instead of a log line on every
/// poll, and again only after a poll succeeded in between.
#[derive(Debug, Default)]
pub(crate) struct ListFailures {
    consecutive: HashMap<String, u32>,
    reported: HashSet<String>,
}

impl ListFailures {
    /// Records a failed poll; returns the reason to tell the user when this one should be
    /// reported. A missing, refused or app-installation credential is reported at once, since
    /// waiting does not fix it; anything else after [`REPORT_AFTER`] failures in a row.
    fn failed(&mut self, repo: &str, error: &str) -> Option<String> {
        let count = self.consecutive.entry(repo.to_string()).or_insert(0);
        *count += 1;
        let persistent = imperium_github::is_credential_error(error) || *count >= REPORT_AFTER;
        if !persistent || !self.reported.insert(repo.to_string()) {
            return None;
        }
        let error: String = error.chars().take(300).collect();
        Some(format!(
            "auto-fix cannot list pull requests for {repo}: {error}. It tries again every poll and says nothing more until a poll works."
        ))
    }

    fn succeeded(&mut self, repo: &str) {
        self.consecutive.remove(repo);
        self.reported.remove(repo);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_failure_is_reported_once_until_a_poll_succeeds() {
        let mut failures = ListFailures::default();
        let error = "gh has no GitHub token; run `gh auth login`";
        let reason = failures.failed("o/r", error).expect("reported at once");
        assert!(
            reason.contains("o/r") && reason.contains("gh auth login"),
            "{reason}"
        );
        assert_eq!(failures.failed("o/r", error), None);
        assert_eq!(
            failures.failed("o/r", "GitHub rejected the token (401)"),
            None
        );
        // Another repository is reported on its own.
        assert!(failures.failed("o/other", error).is_some());
        failures.succeeded("o/r");
        assert!(failures.failed("o/r", error).is_some());
    }

    #[test]
    fn other_failures_are_reported_only_when_they_persist() {
        let mut failures = ListFailures::default();
        assert_eq!(failures.failed("o/r", "GitHub returned 502"), None);
        assert_eq!(failures.failed("o/r", "GitHub returned 502"), None);
        assert!(failures.failed("o/r", "GitHub returned 502").is_some());
        assert_eq!(failures.failed("o/r", "GitHub returned 502"), None);
        // A success in between starts the count again.
        failures.succeeded("o/r");
        assert_eq!(failures.failed("o/r", "GitHub returned 502"), None);
    }
}
