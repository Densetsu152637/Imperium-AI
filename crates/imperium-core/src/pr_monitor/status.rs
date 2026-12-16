//! Building the wire status from what GitHub reported, and the text and session overlay helpers
//! around it.

use imperium_engine::Session;
use imperium_github::{Check, MergeSettings};
use imperium_protocol::methods::{
    PrAutoMerge, PrChecks, PrConflictState, PrMergeMethod, PrReview, PrState, PrStatus,
};
use imperium_protocol::session::SessionStatus;

use super::{NAME_CHARS, NAMES_SHOWN, TITLE_CHARS, now_ms};

/// The wire status for what GitHub reported. `settings` is `None` for a pull request that is
/// not open (its merge methods do not matter).
pub(super) fn build(
    repo: &str,
    number: u64,
    pr: &imperium_github::PrStatus,
    settings: Option<&Result<MergeSettings, String>>,
    archive_on_close: bool,
) -> PrStatus {
    let state = pr_state(pr);
    let allowed: Vec<PrMergeMethod> = match settings {
        Some(Ok(settings)) => settings.allowed().into_iter().map(method).collect(),
        _ => Vec::new(),
    };
    let reason = auto_merge_unavailable(state, pr, settings, allowed.is_empty());
    PrStatus {
        url: pr_url(repo, number),
        repo: repo.to_string(),
        number,
        title: clean(&pr.title, TITLE_CHARS),
        state,
        draft: pr.is_draft,
        head_sha: clean(&pr.head_sha, 64),
        base: clean(&pr.base_ref, NAME_CHARS),
        branch: clean(&pr.head_ref, NAME_CHARS),
        checks: count_checks(&pr.checks),
        review: review_state(pr.review_decision.as_deref()),
        mergeable: conflict_state(&pr.mergeable),
        merge_state: if pr.is_in_merge_queue {
            "queued".to_string()
        } else {
            clean(&pr.merge_state.to_ascii_lowercase(), 32)
        },
        allowed_methods: allowed,
        auto_fix: false,
        auto_merge: PrAutoMerge {
            enabled: pr.auto_merge.is_some(),
            method: pr.auto_merge.map(method),
            reason_unavailable: reason.map(str::to_string),
        },
        auto_archive_on_close: archive_on_close,
        untrusted_handled: false,
        ignored_comments: 0,
        updated_at: now_ms(),
        error: None,
    }
}

/// The state the card shows for what GitHub reported.
fn pr_state(pr: &imperium_github::PrStatus) -> PrState {
    match (pr.state.as_str(), pr.is_draft) {
        ("MERGED", _) => PrState::Merged,
        ("CLOSED", _) => PrState::Closed,
        (_, true) => PrState::Draft,
        _ => PrState::Open,
    }
}

/// Why the card disables the auto-merge switch, if it does.
fn auto_merge_unavailable(
    state: PrState,
    pr: &imperium_github::PrStatus,
    settings: Option<&Result<MergeSettings, String>>,
    no_method_allowed: bool,
) -> Option<&'static str> {
    match (state, settings) {
        (PrState::Merged, _) => Some("the pull request is merged"),
        (PrState::Closed, _) => Some("the pull request is closed"),
        (PrState::Draft, _) => {
            Some("GitHub refuses auto-merge on a draft; mark it ready for review")
        }
        _ if pr.is_in_merge_queue => Some("this pull request is in the merge queue"),
        (_, Some(Err(_))) => Some("this token cannot read the repository's merge settings"),
        (_, Some(Ok(s))) if !s.auto_merge => Some("the repository does not allow auto-merge"),
        (_, Some(Ok(_))) if no_method_allowed => Some("the repository allows no merge method"),
        _ => None,
    }
}

fn review_state(decision: Option<&str>) -> PrReview {
    match decision {
        Some("APPROVED") => PrReview::Approved,
        Some("CHANGES_REQUESTED") => PrReview::ChangesRequested,
        Some("REVIEW_REQUIRED") => PrReview::ReviewRequired,
        _ => PrReview::None,
    }
}

fn conflict_state(mergeable: &str) -> PrConflictState {
    match mergeable {
        "MERGEABLE" => PrConflictState::Mergeable,
        "CONFLICTING" => PrConflictState::Conflicting,
        _ => PrConflictState::Unknown,
    }
}

/// Counts the checks by outcome, naming the failing ones (cleaned, and at most `NAMES_SHOWN`).
pub(super) fn count_checks(checks: &[Check]) -> PrChecks {
    let mut counts = PrChecks {
        passed: 0,
        failed: 0,
        pending: 0,
        failing_names: Vec::new(),
    };
    for check in checks {
        let failed = check.is_failed()
            || matches!(
                check.conclusion.as_deref(),
                Some("CANCELLED" | "ACTION_REQUIRED" | "STALE")
            );
        if failed {
            counts.failed += 1;
            if counts.failing_names.len() < NAMES_SHOWN {
                counts.failing_names.push(clean(&check.name, NAME_CHARS));
            }
        } else if check.status == "COMPLETED"
            && matches!(
                check.conclusion.as_deref(),
                Some("SUCCESS" | "NEUTRAL" | "SKIPPED")
            )
        {
            counts.passed += 1;
        } else {
            counts.pending += 1;
        }
    }
    counts
}

/// Text from GitHub, safe to show: no control or direction-changing characters, and capped.
pub(super) fn clean(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !crate::autofix::is_invisible(*c))
        .take(max)
        .collect()
}

/// What a session shows for its pull request's state.
pub(super) fn apply_overlay(session: &Session, status: &PrStatus) {
    let detail = format!("{}#{}", status.repo, status.number);
    session.set_watch(match status.state {
        PrState::Open | PrState::Draft => Some((SessionStatus::Watching, detail)),
        PrState::Merged => Some((SessionStatus::Merged, detail)),
        PrState::Closed => None,
    });
}

/// The link the card shows, always built here and never taken from GitHub.
pub(super) fn pr_url(repo: &str, number: u64) -> String {
    format!("https://github.com/{repo}/pull/{number}")
}

/// The first characters of a commit id.
pub(super) fn short(sha: &str) -> String {
    sha.chars().take(8).collect()
}

/// The wire form of a merge method GitHub allows.
pub(super) fn method(method: imperium_github::MergeMethod) -> PrMergeMethod {
    match method {
        imperium_github::MergeMethod::Squash => PrMergeMethod::Squash,
        imperium_github::MergeMethod::Merge => PrMergeMethod::Merge,
        imperium_github::MergeMethod::Rebase => PrMergeMethod::Rebase,
    }
}

/// The merge method to ask GitHub for.
pub(super) fn github_method(method: PrMergeMethod) -> imperium_github::MergeMethod {
    match method {
        PrMergeMethod::Squash => imperium_github::MergeMethod::Squash,
        PrMergeMethod::Merge => imperium_github::MergeMethod::Merge,
        PrMergeMethod::Rebase => imperium_github::MergeMethod::Rebase,
    }
}

/// The name of a merge method in text shown to the user.
pub(super) fn method_name(method: PrMergeMethod) -> &'static str {
    match method {
        PrMergeMethod::Squash => "squash",
        PrMergeMethod::Merge => "merge",
        PrMergeMethod::Rebase => "rebase",
    }
}
