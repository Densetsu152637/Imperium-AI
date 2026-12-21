//! The new feedback on a pull request: which comments arrived, which of their authors may wake a
//! session, and the `github.pr.review` hook event that tells of them.

use std::sync::Arc;

use imperium_github::{GitHub, ReviewComment};

use super::entry::{Cursor, Entry};
use super::owner::owns;
use super::prompt::{NAME_CHARS, capped};
use super::replies::REPLY_MARKER;
use crate::DaemonState;

/// The most items of each kind one wake takes; the cursor stops after them.
const PER_KIND: usize = 10;

/// The three kinds of comment, each with ids of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Review,
    Inline,
    Conversation,
}

impl Kind {
    /// How the prompt names the kind.
    pub(super) fn label(self) -> &'static str {
        match self {
            Kind::Review => "review",
            Kind::Inline => "comment on the diff",
            Kind::Conversation => "comment on the conversation",
        }
    }
}

/// A comment from someone with write access, to answer.
#[derive(Debug, Clone)]
pub(super) struct Item {
    pub(super) kind: Kind,
    pub(super) comment: ReviewComment,
}

/// A comment a pass read, as the `github.pr.review` hook event tells of it: who and what kind,
/// never the text, and whether the author may wake a session.
#[derive(Debug, Clone)]
pub(super) struct Arrival {
    pub(super) id: u64,
    pub(super) kind: Kind,
    pub(super) author: String,
    pub(super) write_access: bool,
}

impl Kind {
    /// How the `github.pr.review` event names the kind.
    pub(super) fn hook_name(self) -> &'static str {
        match self {
            Kind::Review => "review",
            Kind::Inline => "review_comment",
            Kind::Conversation => "conversation_comment",
        }
    }
}

/// Raises `github.pr.review` in the session that owns the pull request, for the comments of a
/// pass whose permission lookup worked (a comment whose lookup failed is read again next pass
/// and told of then), once the cursor is past them. Each comment is told of once per run of the
/// daemon: a wake that is handed back puts the cursor back and reads them again, but the
/// ledger's told-list keeps the hook from hearing of them twice. Only a pull request whose
/// auto-fix switch is on is polled, and only with `address_review` among the responders. The event
/// only observes: a hook's answer is never read, it runs detached with the observers' time
/// cap, and the payload carries no comment text, so a hook (a plugin's too) can react to the
/// fact and look at GitHub itself.
pub(super) fn raise_review_hook(state: &DaemonState, entry: &Entry, arrived: &[Arrival]) {
    let arrived = &state
        .pr_monitor()
        .ledger()
        .untold(&entry.repo, entry.number, arrived);
    if arrived.is_empty() {
        return;
    }
    let Some(session) = entry
        .owner
        .as_deref()
        .and_then(|id| state.session(id))
        .filter(|session| owns(state, session, &entry.repo, entry.number))
    else {
        return;
    };
    let comments: Vec<serde_json::Value> = arrived
        .iter()
        .map(|a| {
            serde_json::json!({
                "id": a.id,
                "kind": a.kind.hook_name(),
                "author": capped(&a.author, NAME_CHARS, false),
                "write_access": a.write_access,
            })
        })
        .collect();
    session.observe_pull_request_review(serde_json::json!({
        "session_id": session.id(),
        "repo": entry.repo,
        "pull_request": entry.number,
        "comments": comments,
    }));
}

/// The newest id in `list`, or 0.
pub(super) fn last_id(list: &[ReviewComment]) -> u64 {
    list.iter().map(|c| c.id).max().unwrap_or(0)
}

/// Whether `login` may wake a session: write, maintain or admin access, from the permission
/// endpoint (never from `authorAssociation`, which a contributor on a public repository has).
pub(super) async fn can_write(
    state: &DaemonState,
    github: &Arc<dyn GitHub>,
    repo: &str,
    login: &str,
) -> Result<bool, String> {
    let ledger = state.pr_monitor().ledger();
    let key = (repo.to_ascii_lowercase(), login.to_ascii_lowercase());
    if let Some(known) = ledger.cached_permission(&key) {
        return Ok(known);
    }
    let allowed = github
        .collaborator_permission(repo, login)
        .await?
        .can_write();
    ledger.remember_permission(key, allowed);
    Ok(allowed)
}

/// The reviews, review comments and conversation comments newer than the cursors (all there are
/// before the first baseline). `None` when they could not be read; the next pass reads them
/// again.
async fn fetch_new(
    github: &Arc<dyn GitHub>,
    entry: &Entry,
) -> Option<(Vec<ReviewComment>, Vec<ReviewComment>, Vec<ReviewComment>)> {
    let (repo, number) = (entry.repo.as_str(), entry.number);
    let since = |last: u64| entry.baselined.then_some(last);
    let fetched = tokio::try_join!(
        github.new_reviews(repo, number, since(entry.cursor.reviews)),
        github.new_comments(repo, number, since(entry.cursor.review_comments)),
        github.new_issue_comments(repo, number, since(entry.cursor.issue_comments)),
    );
    match fetched {
        Ok(found) => Some(found),
        Err(error) => {
            tracing::warn!(%repo, pr = number, %error, "could not read the pull request's comments");
            None
        }
    }
}

/// The daemon's own login, which its replies are written by: `Some(None)` when the host cannot
/// say (then only the recorded reply ids tell), `None` when it failed.
async fn own_login(github: &Arc<dyn GitHub>, repo: &str, number: u64) -> Option<Option<String>> {
    match github.login().await {
        Ok(login) => Some(Some(login)),
        Err(error) if imperium_github::is_unsupported(&error) => Some(None),
        Err(error) => {
            tracing::warn!(%repo, pr = number, %error, "could not tell which comments are the daemon's own");
            None
        }
    }
}

/// The new review feedback from people with write access, with the cursor past everything read
/// and the count of comments from others; `None` when nothing could be read (the next pass reads
/// it again) or the cursors were only just set.
pub(super) async fn read_feedback(
    state: &Arc<DaemonState>,
    github: &Arc<dyn GitHub>,
    entry: &Entry,
) -> Option<(Vec<Item>, Cursor, u32, Vec<Arrival>)> {
    let ledger = state.pr_monitor().ledger();
    let (repo, number) = (entry.repo.as_str(), entry.number);
    let (reviews, inline, conversation) = fetch_new(github, entry).await?;
    if !entry.baselined {
        let cursor = Cursor {
            reviews: last_id(&reviews),
            review_comments: last_id(&inline),
            issue_comments: last_id(&conversation),
        };
        ledger.update(state, repo, number, |e| {
            e.cursor = cursor;
            e.baselined = true;
        });
        return None;
    }
    let own = own_login(github, repo, number).await?;
    let mut cursor = entry.cursor.clone();
    let mut items = Vec::new();
    let mut arrived = Vec::new();
    let mut ignored = 0_u32;
    for (kind, list) in [
        (Kind::Review, reviews),
        (Kind::Inline, inline),
        (Kind::Conversation, conversation),
    ] {
        for comment in list.into_iter().take(PER_KIND) {
            let seen = match kind {
                Kind::Review => &mut cursor.reviews,
                Kind::Inline => &mut cursor.review_comments,
                Kind::Conversation => &mut cursor.issue_comments,
            };
            *seen = (*seen).max(comment.id);
            // The daemon's own replies never wake it.
            let marked = own
                .as_deref()
                .is_some_and(|me| comment.author.eq_ignore_ascii_case(me))
                && comment.body.trim_end().ends_with(REPLY_MARKER);
            if marked || entry.replies.contains(&comment.id) {
                continue;
            }
            let allowed = can_write(state, github, repo, &comment.author).await;
            if let Ok(write_access) = allowed {
                arrived.push(Arrival {
                    id: comment.id,
                    kind,
                    author: comment.author.clone(),
                    write_access,
                });
            }
            match allowed {
                Ok(true) => items.push(Item { kind, comment }),
                Ok(false) => ignored += 1,
                Err(error) => {
                    // Nothing is recorded, so the next pass reads these comments again.
                    tracing::warn!(%repo, pr = number, %error, "could not check who may wake the session");
                    return None;
                }
            }
        }
    }
    Some((items, cursor, ignored, arrived))
}
