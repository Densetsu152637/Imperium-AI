//! The Fix CI responder: one session in the failing pull request's own worktree, then the
//! shared commit and push.

use std::sync::Arc;

use imperium_config::GithubWatch;
use imperium_github::{FailingPr, GitHub};

use super::deliver::{Delivered, Delivery, deliver};
use super::targets::prepare_worktree;
use super::{FIX_TIMEOUT, FIX_TOOLS, LOG_CHARS, announce, ci_prompt, review, tail, worktree_path};
use crate::DaemonState;

/// The Fix CI responder for one failing pull request of a watched repository: a new session in
/// the pull request's own worktree (`ask` mode, file edits pre-approved, commands asking), then
/// the shared commit and push of [`deliver`].
pub async fn fix_ci(
    state: &Arc<DaemonState>,
    github: &dyn GitHub,
    watch: &GithubWatch,
    pr: &FailingPr,
) {
    let repo = &watch.repo;
    let checks = pr.checks.join(", ");
    announce(
        state,
        repo,
        pr.number,
        "started",
        None,
        format!("fixing {checks}"),
    );
    // A pull request from a fork (or whose fork is gone) has its branch somewhere the daemon
    // does not push to: a fork's branch named like one of this repository's would be fixed and
    // pushed to the repository's own.
    match github.pr_head_repo(repo, pr.number).await {
        Ok(Some(head)) if head.eq_ignore_ascii_case(repo) => {}
        Ok(_) => {
            announce(
                state,
                repo,
                pr.number,
                "stopped",
                None,
                "this pull request comes from a fork, whose branch auto-fix cannot push to; leaving it to you".to_string(),
            );
            return;
        }
        Err(error) if imperium_github::is_unsupported(&error) => {}
        Err(error) => {
            announce(
                state,
                repo,
                pr.number,
                "failed",
                None,
                format!("could not tell where the pull request's branch is: {error}"),
            );
            return;
        }
    }
    let worktree = worktree_path(&state.settings(), state.data_dir(), repo, pr.number);
    let local_branch = format!("imperium/fix-pr-{}", pr.number);
    if let Err(error) = prepare_worktree(
        &watch.project,
        repo,
        &worktree,
        &pr.branch,
        &local_branch,
        &pr.head_sha,
    )
    .await
    {
        announce(state, repo, pr.number, "failed", None, error);
        return;
    }
    let log = match github.failure_log(repo, &pr.details_url).await {
        Ok(log) => tail(&log, LOG_CHARS),
        Err(error) => format!("(the log could not be read: {error})"),
    };
    let prompt = ci_prompt(pr.number, &pr.branch, &pr.checks, &pr.details_url, &log);
    let project = worktree.display().to_string();
    let model = state.settings().github.autofix.model.clone();
    let (ok, summary, session_id) = state
        .run_prompt(
            &project,
            model.as_deref(),
            prompt,
            fix_ci_options(),
            FIX_TIMEOUT,
        )
        .await;
    if let Some(id) = &session_id {
        review::untag_later(state, id);
    }
    if !ok {
        announce(state, repo, pr.number, "failed", session_id, summary);
        return;
    }
    let delivered = deliver(
        state,
        github,
        Delivery {
            repo,
            number: pr.number,
            branch: &pr.branch,
            dir: &worktree,
            session_id: session_id.clone(),
            summary: &summary,
            title: format!("fix: {checks} on #{}", pr.number),
            trigger: "ci",
            ids: &[],
            note: None,
            always_ask: false,
            owner_checkout: false,
            merge_base: None,
        },
    )
    .await;
    // The fix session now watches the pull request until it merges.
    if delivered == Delivered::Pushed
        && let Some(session) = session_id.as_deref().and_then(|id| state.session(id))
    {
        state.watch(&session, Some((repo.clone(), pr.number)));
    }
}

/// How a Fix CI session runs: `ask` mode with only the file tools pre-approved, so every
/// command asks, and its model calls count toward the auto-fix budget. Its worktree belongs to
/// the daemon and its push is gated on the measured `origin/<branch>..HEAD` diff, which is why
/// it is not capped like a wake of the user's own session.
pub(crate) fn fix_ci_options() -> crate::SessionOptions {
    crate::SessionOptions {
        pre_approved: FIX_TOOLS.iter().map(|tool| tool.to_string()).collect(),
        // `ask` ignores allow rules and session approvals, so only the pre-approved file tools
        // run unasked: nobody is watching this session, and its input includes third-party CI
        // output.
        permission_mode: Some(imperium_api::PermissionMode::Ask),
        budget_source: Some(crate::budgets::SOURCE_AUTOFIX.to_string()),
        ..crate::SessionOptions::default()
    }
}
