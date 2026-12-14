//! One wake: the owning session's turn or a replacement session in the pull request's own
//! worktree, then the shared commit and push, then the replies in the review threads.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_github::git::MergeStart;
use imperium_github::{GitHub, git};

use super::feedback::Kind;
use super::ledger::Running;
use super::prompt::review_prompt;
use super::replies::{Replies, reply_to_threads};
use super::turn::{Owned, deny_waiting, owner_turn, settle_agents, untag_later, wake_timeout};
use super::work::{Place, Wake, Work, not_woken};
use crate::DaemonState;
use crate::autofix::{
    Delivered, Delivery, announce_with, check_fetch_target, ci_prompt, conflict, deliver,
    fix_ci_options, neutralise, prepare_worktree, repository_allows, worktree_path,
};
use crate::budgets::SOURCE_AUTOFIX;

pub(super) fn already_merged(base: &str) -> String {
    format!(
        "this branch already has everything origin/{} has, so there is nothing to merge (GitHub's answer about conflicts may be out of date)",
        neutralise(base, false)
    )
}

/// Fetches the base branch into `dir` and starts merging it (no commit), as the daemon's own
/// safe git. [`fetch_base`] first checks that the repository's config names no program the fetch
/// or the merge would run (a credential helper, a merge driver, a filter).
pub(super) async fn begin_merge(dir: &Path, repo: &str, base: &str) -> Result<MergeStart, String> {
    fetch_base(dir, repo, base).await?;
    git::start_merge(dir, base).await
}

/// Fetches the base branch into `dir` after the checks that come before any git call that
/// reaches the remote: the repository's own config names no program the fetch would run, and
/// `origin` fetches from this repository.
pub(super) async fn fetch_base(dir: &Path, repo: &str, base: &str) -> Result<(), String> {
    repository_allows(dir, crate::review::Step::AutofixPush, "work in it yourself").await?;
    check_fetch_target(dir, repo).await?;
    conflict::fetch_base(dir, base).await
}

pub(super) async fn wake(
    state: Arc<DaemonState>,
    github: Arc<dyn GitHub>,
    wake: Wake,
    running: Running,
) {
    let _running = running;
    let Wake {
        entry,
        before,
        branch,
        head,
        work,
        ids,
        place,
    } = wake;
    let (repo, number) = (entry.repo.clone(), entry.number);
    let trigger = work.trigger();
    let say = |status: &str, session: Option<String>, text: String| {
        announce_with(
            &state,
            &repo,
            number,
            status,
            session,
            text,
            trigger,
            ids.clone(),
        );
    };
    let (prompt, doing, title) = match &work {
        Work::Review(items) => (
            review_prompt(number, &branch, items),
            "answering new review comments".to_string(),
            format!("fix: address review comments on #{number}"),
        ),
        Work::Ci { checks, url, log } => (
            ci_prompt(number, &branch, checks, url, log),
            format!("fixing {}", neutralise(&checks.join(", "), false)),
            format!(
                "fix: {} on #{number}",
                neutralise(&checks.join(", "), false)
            ),
        ),
        Work::Conflict { base } => (
            conflict::prompt(number, &branch, base),
            format!(
                "merging {} to resolve a conflict",
                neutralise(&format!("origin/{base}"), false)
            ),
            format!(
                "merge: bring {} into {} to resolve conflicts on #{number}",
                neutralise(&format!("origin/{base}"), false),
                neutralise(&branch, false)
            ),
        ),
    };
    let merge_base = match &work {
        Work::Conflict { base } => Some(base.as_str()),
        _ => None,
    };
    let owner_checkout = matches!(place, Place::Owner(_));
    let (dir, session_id, summary) = match place {
        Place::Owner(session) => {
            let id = session.id().to_string();
            // The daemon fetches the base branch and starts the merge itself; the session only
            // resolves what conflicts.
            if let Some(base) = merge_base {
                match begin_merge(Path::new(session.project_dir()), &repo, base).await {
                    Ok(MergeStart::UpToDate) => {
                        state.pr_monitor().ledger().clear_raced(&repo, number);
                        say("nothing", Some(id), already_merged(base));
                        return;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        state.pr_monitor().ledger().clear_raced(&repo, number);
                        say("failed", Some(id), error);
                        return;
                    }
                }
            }
            let on_start = || say("started", Some(id.clone()), doing.clone());
            match owner_turn(&state, &session, &prompt, &on_start).await {
                Owned::Done(summary) => {
                    state.pr_monitor().ledger().clear_raced(&repo, number);
                    (PathBuf::from(session.project_dir()), Some(id), summary)
                }
                Owned::Raced => {
                    // Not woken: the merge that was started is put back, and the work is
                    // looked at again at the next pass.
                    if merge_base.is_some() {
                        let _ = git::abort_merge(Path::new(session.project_dir())).await;
                    }
                    let ledger = state.pr_monitor().ledger();
                    ledger.give_back(&state, &before);
                    state.pr_monitor().announce_flags(&state, &repo, number);
                    not_woken(&state, &repo, number, &id, trigger, &ids);
                    return;
                }
                Owned::Failed(message) => {
                    state.pr_monitor().ledger().clear_raced(&repo, number);
                    say("failed", Some(id), message);
                    return;
                }
                Owned::NotStarted(message) => {
                    // Nothing ran, so the user's checkout is not left in the middle of a merge.
                    if merge_base.is_some() {
                        let _ = git::abort_merge(Path::new(session.project_dir())).await;
                    }
                    state.pr_monitor().ledger().clear_raced(&repo, number);
                    say("failed", Some(id), message);
                    return;
                }
            }
        }
        Place::Replacement(why) => {
            say(
                "started",
                None,
                format!("{why}; a new unattended session is {doing}"),
            );
            let settings = state.settings();
            let project = settings
                .github
                .watch
                .iter()
                .find(|watch| watch.repo.eq_ignore_ascii_case(&repo))
                .map_or_else(|| entry.project.clone(), |watch| watch.project.clone());
            let worktree = worktree_path(&settings, state.data_dir(), &repo, number);
            let local_branch = match work {
                Work::Review(_) => format!("imperium/review-pr-{number}"),
                Work::Ci { .. } => format!("imperium/fix-pr-{number}"),
                Work::Conflict { .. } => format!("imperium/merge-pr-{number}"),
            };
            if let Err(error) =
                prepare_worktree(&project, &repo, &worktree, &branch, &local_branch, &head).await
            {
                say("failed", None, error);
                return;
            }
            if let Some(base) = merge_base {
                match begin_merge(&worktree, &repo, base).await {
                    Ok(MergeStart::UpToDate) => {
                        say("nothing", None, already_merged(base));
                        return;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        say("failed", None, error);
                        return;
                    }
                }
            }
            let model = settings.github.autofix.model.clone();
            let replacement_timeout = wake_timeout(&format!("replacement:{repo}#{number}"));
            let options = match work {
                // A failing commit in the daemon's own worktree runs as Fix CI does.
                Work::Ci { .. } => fix_ci_options(),
                Work::Review(_) | Work::Conflict { .. } => crate::SessionOptions {
                    // `ask` ignores allow rules and session approvals; nothing is
                    // pre-approved, so every edit and command waits for the user.
                    permission_mode: Some(imperium_api::PermissionMode::Ask),
                    unattended: true,
                    // Every call that is not a read asks, for the session's whole life.
                    capped: true,
                    budget_source: Some(SOURCE_AUTOFIX.to_string()),
                    ..crate::SessionOptions::default()
                },
            };
            let (ok, summary, session_id) = state
                .run_prompt(
                    &worktree.display().to_string(),
                    model.as_deref(),
                    prompt,
                    options,
                    replacement_timeout,
                )
                .await;
            // Its later model calls (a user who takes it over) are not auto-fix's.
            if let Some(id) = &session_id {
                untag_later(&state, id);
            }
            if !ok {
                // Nobody answers its requests any more: a late "allow" must not run a call
                // in a session already reported as failed.
                if let Some(worker) = session_id.as_deref().and_then(|id| state.session(id)) {
                    worker.stop();
                    deny_waiting(&state, &worker);
                }
                say("failed", session_id, summary);
                return;
            }
            // Its subagents share its permissions and edit the same worktree: the commit waits
            // for them.
            if let Some(worker) = session_id.as_deref().and_then(|id| state.session(id))
                && !settle_agents(&worker, Some(replacement_timeout)).await
            {
                worker.stop();
                deny_waiting(&state, &worker);
                say(
                    "failed",
                    session_id,
                    "subagents were still working when the wake ended; the session was stopped"
                        .to_string(),
                );
                return;
            }
            (worktree, session_id, summary)
        }
    };
    let note = match &work {
        Work::Review(_) => format!(
            "this change answers review comments written by other people (untrusted text; ids {}); \
             a push for review comments always asks, whatever push is set to",
            ids.iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Work::Ci { .. } => "this change answers a failing CI log (untrusted text) in a woken \
                            session; the push always asks, whatever push is set to"
            .to_string(),
        Work::Conflict { base } => format!(
            "this change merges origin/{} into the pull request's branch to resolve a conflict, \
             in a woken session; the files it brings in from the base branch are listed with the \
             session's own, and the push always asks, whatever push is set to",
            neutralise(base, false)
        ),
    };
    let delivered = deliver(
        &state,
        github.as_ref(),
        Delivery {
            repo: &repo,
            number,
            branch: &branch,
            dir: &dir,
            session_id: session_id.clone(),
            summary: &summary,
            title,
            trigger,
            ids: &ids,
            note: Some(note),
            always_ask: true,
            owner_checkout,
            merge_base,
        },
    )
    .await;
    // The threads the comments were in get a reply saying what was done (or why not).
    if let Work::Review(items) = &work
        && matches!(delivered, Delivered::Pushed | Delivered::Nothing)
    {
        let inline: Vec<u64> = items
            .iter()
            .filter(|item| item.kind == Kind::Inline)
            .map(|item| item.comment.id)
            .collect();
        reply_to_threads(
            &state,
            github.as_ref(),
            Replies {
                repo: &repo,
                number,
                inline: &inline,
                summary: &summary,
                session_id,
                ids: &ids,
            },
        )
        .await;
    }
}
