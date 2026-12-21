//! What a wake answers, where it runs, and what it carries.

use std::sync::Arc;

use super::entry::Entry;
use super::feedback::{Item, Kind};
use super::ledger::RACED_LIMIT;
use super::prompt::review_prompt;
use crate::DaemonState;
use crate::autofix::{announce_with, ci_prompt, conflict, fix_ci_options, neutralise};
use crate::budgets::SOURCE_AUTOFIX;

/// What a wake answers.
pub(super) enum Work {
    /// New review feedback from people with write access.
    Review(Vec<Item>),
    /// The head commit's failed checks, with the first one's details URL and log.
    Ci {
        checks: Vec<String>,
        url: String,
        log: String,
    },
    /// The pull request conflicts with its base branch: merge `origin/<base>` into it.
    Conflict { base: String },
}

/// What the session is asked, how its work is reported, and the commit's title.
pub(super) struct Brief {
    pub(super) prompt: String,
    /// What the `started` event says is being done.
    pub(super) doing: String,
    pub(super) title: String,
}

impl Work {
    /// The trigger the events name.
    pub(super) fn trigger(&self) -> &'static str {
        match self {
            Work::Review(_) => "review",
            Work::Ci { .. } => "ci",
            Work::Conflict { .. } => "conflict",
        }
    }

    /// The base branch to merge, for a conflict.
    pub(super) fn merge_base(&self) -> Option<&str> {
        match self {
            Work::Conflict { base } => Some(base.as_str()),
            _ => None,
        }
    }

    /// The prompt for the session, what is said to be done, and the commit's title.
    pub(super) fn brief(&self, number: u64, branch: &str) -> Brief {
        match self {
            Work::Review(items) => Brief {
                prompt: review_prompt(number, branch, items),
                doing: "answering new review comments".to_string(),
                title: format!("fix: address review comments on #{number}"),
            },
            Work::Ci { checks, url, log } => Brief {
                prompt: ci_prompt(number, branch, checks, url, log),
                doing: format!("fixing {}", neutralise(&checks.join(", "), false)),
                title: format!(
                    "fix: {} on #{number}",
                    neutralise(&checks.join(", "), false)
                ),
            },
            Work::Conflict { base } => Brief {
                prompt: conflict::prompt(number, branch, base),
                doing: format!(
                    "merging {} to resolve a conflict",
                    neutralise(&format!("origin/{base}"), false)
                ),
                title: format!(
                    "merge: bring {} into {} to resolve conflicts on #{number}",
                    neutralise(&format!("origin/{base}"), false),
                    neutralise(branch, false)
                ),
            },
        }
    }

    /// The local branch of the replacement session's worktree.
    pub(super) fn local_branch(&self, number: u64) -> String {
        match self {
            Work::Review(_) => format!("imperium/review-pr-{number}"),
            Work::Ci { .. } => format!("imperium/fix-pr-{number}"),
            Work::Conflict { .. } => format!("imperium/merge-pr-{number}"),
        }
    }

    /// How a replacement session runs.
    pub(super) fn session_options(&self) -> crate::SessionOptions {
        match self {
            // A failing commit in the daemon's own worktree runs as Fix CI does.
            Work::Ci { .. } => fix_ci_options(),
            Work::Review(_) | Work::Conflict { .. } => crate::SessionOptions {
                // `ask` ignores allow rules and session approvals; nothing is pre-approved, so
                // every edit and command waits for the user.
                permission_mode: Some(imperium_api::PermissionMode::Ask),
                unattended: true,
                // Every call that is not a read asks, for the session's whole life.
                capped: true,
                budget_source: Some(SOURCE_AUTOFIX.to_string()),
                ..crate::SessionOptions::default()
            },
        }
    }

    /// The warning the push approval starts with: what the change answers.
    pub(super) fn push_note(&self, ids: &[u64]) -> String {
        match self {
            Work::Review(_) => format!(
                "this change answers review comments written by other people (untrusted text; ids {}); a push for review comments always asks, whatever push is set to",
                ids.iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Work::Ci { .. } => "this change answers a failing CI log (untrusted text) in a woken session; the push always asks, whatever push is set to"
                .to_string(),
            Work::Conflict { base } => format!(
                "this change merges origin/{} into the pull request's branch to resolve a conflict, in a woken session; the files it brings in from the base branch are listed with the session's own, and the push always asks, whatever push is set to",
                neutralise(base, false)
            ),
        }
    }

    /// The ids of the review comments on the diff, whose threads get a reply.
    pub(super) fn inline_ids(&self) -> Vec<u64> {
        match self {
            Work::Review(items) => items
                .iter()
                .filter(|item| item.kind == Kind::Inline)
                .map(|item| item.comment.id)
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Sends the events of one wake, naming what woke it.
pub(super) struct Voice<'a> {
    pub(super) state: &'a Arc<DaemonState>,
    pub(super) repo: &'a str,
    pub(super) number: u64,
    pub(super) trigger: &'static str,
    pub(super) ids: &'a [u64],
}

impl Voice<'_> {
    /// Announces `status` with `text`, for the session when there is one.
    pub(super) fn say(&self, status: &str, session: Option<String>, text: String) {
        announce_with(
            self.state,
            self.repo,
            self.number,
            status,
            session,
            text,
            self.trigger,
            self.ids.to_vec(),
        );
    }
}

/// Where a wake runs.
pub(super) enum Place {
    /// The session that owns the pull request, in its own folder.
    Owner(Arc<imperium_engine::Session>),
    /// A new unattended session in the pull request's worktree, and why.
    Replacement(String),
}

/// One wake to run.
pub(super) struct Wake {
    pub(super) entry: Entry,
    /// The entry as it was before the work was taken, for [`Ledger::give_back`].
    pub(super) before: Entry,
    pub(super) branch: String,
    /// The commit GitHub reported as the pull request's head when the work was taken.
    pub(super) head: String,
    pub(super) work: Work,
    pub(super) ids: Vec<u64>,
    pub(super) place: Place,
}

/// Counts a pass that could not wake the owning session, and tells the user at every
/// [`RACED_LIMIT`]th in a row: the work is not taken and is looked at again.
pub(super) fn not_woken(
    state: &DaemonState,
    repo: &str,
    number: u64,
    session_id: &str,
    trigger: &str,
    ids: &[u64],
) {
    let times = state.pr_monitor().ledger().note_raced(repo, number);
    if times.is_multiple_of(RACED_LIMIT) {
        tracing::warn!(%repo, pr = number, times, "the session could not be woken");
        announce_with(
            state,
            repo,
            number,
            "failed",
            Some(session_id.to_string()),
            format!(
                "the session could not be woken {times} times in a row (it was busy, had subagents working or paused, or was capped by another wake); it is tried again"
            ),
            trigger,
            ids.to_vec(),
        );
    }
}

#[cfg(test)]
mod tests {
    use imperium_github::ReviewComment;

    use super::*;

    fn review(kind: Kind, id: u64) -> Item {
        Item {
            kind,
            comment: ReviewComment {
                id,
                author: "a".into(),
                association: String::new(),
                body: "b".into(),
                created_at: String::new(),
                url: String::new(),
                reply_to: None,
                path: None,
            },
        }
    }

    #[test]
    fn the_push_notes_are_exact() {
        assert_eq!(
            Work::Review(vec![]).push_note(&[4, 9]),
            "this change answers review comments written by other people (untrusted text; ids 4, 9); a push for review comments always asks, whatever push is set to"
        );
        let ci = Work::Ci {
            checks: vec![],
            url: String::new(),
            log: String::new(),
        };
        assert_eq!(
            ci.push_note(&[]),
            "this change answers a failing CI log (untrusted text) in a woken session; the push always asks, whatever push is set to"
        );
        assert_eq!(
            Work::Conflict {
                base: "ma`in".into()
            }
            .push_note(&[]),
            "this change merges origin/ma'in into the pull request's branch to resolve a conflict, in a woken session; the files it brings in from the base branch are listed with the session's own, and the push always asks, whatever push is set to"
        );
    }

    #[test]
    fn each_kind_of_work_names_its_trigger_branch_and_title() {
        let ci = Work::Ci {
            checks: vec!["a".into(), "b".into()],
            url: "u".into(),
            log: "l".into(),
        };
        let brief = ci.brief(5, "feat");
        assert_eq!(brief.doing, "fixing a, b");
        assert_eq!(brief.title, "fix: a, b on #5");
        assert_eq!(
            (ci.trigger(), ci.local_branch(5)),
            ("ci", "imperium/fix-pr-5".into())
        );
        assert_eq!(ci.merge_base(), None);

        let review_work = Work::Review(vec![review(Kind::Inline, 1), review(Kind::Review, 2)]);
        let brief = review_work.brief(5, "feat");
        assert_eq!(brief.doing, "answering new review comments");
        assert_eq!(brief.title, "fix: address review comments on #5");
        assert_eq!(review_work.local_branch(5), "imperium/review-pr-5");
        assert_eq!(review_work.inline_ids(), [1]);

        let conflict = Work::Conflict {
            base: "main".into(),
        };
        let brief = conflict.brief(5, "feat");
        assert_eq!(brief.doing, "merging origin/main to resolve a conflict");
        assert_eq!(
            brief.title,
            "merge: bring origin/main into feat to resolve conflicts on #5"
        );
        assert_eq!(conflict.local_branch(5), "imperium/merge-pr-5");
        assert_eq!(conflict.merge_base(), Some("main"));
        assert!(conflict.inline_ids().is_empty());
    }

    #[test]
    fn a_replacement_session_is_capped_unless_it_fixes_ci() {
        let capped = Work::Review(vec![]).session_options();
        assert!(capped.capped && capped.unattended && capped.pre_approved.is_empty());
        let ci = Work::Ci {
            checks: vec![],
            url: String::new(),
            log: String::new(),
        };
        let options = ci.session_options();
        assert!(!options.capped && options.pre_approved == ["write_file", "edit_file"]);
    }
}
