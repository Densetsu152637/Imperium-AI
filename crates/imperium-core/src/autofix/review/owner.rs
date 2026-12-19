//! Whether a session may be woken: it is bound to the pull request, idle, and its folder is a
//! clean checkout of the pull request's branch.

use std::path::Path;

use imperium_engine::Session;
use imperium_github::git;
use imperium_protocol::session::{AgentStatus, ROOT_AGENT, SessionStatus};

use crate::DaemonState;
use crate::autofix::{check_fetch_target, repository_allows};

/// Whether the session is bound to `repo#number` and works in a checkout of `repo`.
pub(super) fn owns(state: &DaemonState, session: &Session, repo: &str, number: u64) -> bool {
    state
        .pr_monitor()
        .target_of(session.id())
        .is_some_and(|(bound, n)| n == number && bound.eq_ignore_ascii_case(repo))
        && crate::pr_monitor::check_repo(session, repo).is_ok()
}

/// Whether a wake may start a turn in the session now: nothing is running, it was not stopped
/// by the user, no subagent is working or paused, and no other wake holds it.
pub(super) fn ready(session: &Session) -> bool {
    ready_after_cap(session)
        // Another wake's cap on the session means it is busy; a standing cap (a replacement
        // session the user took over) is the wake's own cap.
        && !(session.workspace().permissions().is_capped()
            && !session.workspace().permissions().is_standing())
}

/// Like [`ready`], with the wake's own cap on.
pub(super) fn ready_after_cap(session: &Session) -> bool {
    matches!(
        session.status().0,
        SessionStatus::Idle | SessionStatus::Watching
    ) && !session.is_stopped()
        && !subagents_active(session)
}

/// Whether a subagent of the session is working or paused (the user's own, or the wake's). A
/// paused one resumes on the session's permissions, so it counts as busy too.
pub(super) fn subagents_active(session: &Session) -> bool {
    session.agents().iter().any(|agent| {
        agent.agent_id != ROOT_AGENT
            && matches!(agent.status, AgentStatus::Running | AgentStatus::Paused)
    })
}

/// Why the session's folder may not be worked in, when it may not: it must be on the pull
/// request's branch, at or ahead of `origin/<branch>` (not behind or diverged), with nothing
/// uncommitted. The remote branch is fetched first so the comparison is with what is there now.
pub(super) async fn checkout_problem(
    dir: &Path,
    repo: &str,
    branch: &str,
    head: &str,
) -> Option<String> {
    if branch.is_empty() || branch.starts_with('-') {
        return Some("the pull request's branch name cannot be used".to_string());
    }
    // The fetch runs what the repository's config names for the transport and credentials (a
    // credential helper, `core.sshCommand`), so that is checked first.
    if let Err(error) =
        repository_allows(dir, crate::review::Step::AutofixPush, "work in it yourself").await
    {
        return Some(error);
    }
    // The fetch must come from this repository (an `insteadOf` can point it elsewhere) ...
    if let Err(error) = check_fetch_target(dir, repo).await {
        return Some(error);
    }
    if git::fetch(dir, branch).await.is_err() {
        return Some("the pull request's branch could not be fetched from origin".to_string());
    }
    // ... and must be the commit GitHub reports, or the push is measured against another branch.
    if let Err(error) = git::verify_head(dir, branch, head).await {
        return Some(error);
    }
    match git::current_branch(dir).await {
        Ok(current) if current == branch => {}
        _ => {
            return Some("the session's folder is not on the pull request's branch".to_string());
        }
    }
    if !git::descends_from_origin(dir, branch).await {
        return Some(
            "the session's folder is behind or has diverged from the pull request's branch on origin"
                .to_string(),
        );
    }
    // `git status` can run a filter the repository's config names.
    if let Err(error) =
        repository_allows(dir, crate::review::Step::Commit, "work in it yourself").await
    {
        return Some(error);
    }
    match git::is_clean(dir).await {
        Ok(true) => None,
        _ => Some("the session's folder has uncommitted changes".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autofix::git_fixture::{
        clone_with_feature, feature_head, remote_branch_known, run_git,
    };

    #[tokio::test]
    async fn a_session_folder_is_checked_before_the_fetch_can_run_anything() {
        let (_dir, clone) = clone_with_feature();
        run_git(&clone, &["config", "credential.helper", "store"]);
        let problem =
            checkout_problem(&clone, "owner/repo", "feature", &feature_head(&clone)).await;
        assert!(
            problem.is_some_and(|text| text.contains("credential")),
            "a credential helper in the repository's config is refused"
        );
        assert!(!remote_branch_known(&clone), "nothing was fetched");
        // Without the key the same folder is fetched and passes.
        run_git(&clone, &["config", "--unset", "credential.helper"]);
        assert_eq!(
            checkout_problem(&clone, "owner/repo", "feature", &feature_head(&clone)).await,
            None
        );
        assert!(remote_branch_known(&clone));
    }
}
