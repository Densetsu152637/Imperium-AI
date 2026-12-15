//! Turning a pull request's auto-merge on and off, and keeping it tied to the head commit the user
//! confirmed.

use crate::DaemonState;
use imperium_github::{AutoMerge, GitHub};
use imperium_protocol::methods::{
    PULL_REQUESTS_CHANGED, PrMergeMethod, PrStatus, PullRequestsChangedParams,
};
use std::sync::Arc;

use super::orphans::disable_before_push;
use super::poll::bound_sessions;
use super::status::{clean, github_method, method_name, pr_url, short};
use super::{ERROR_CHARS, Key, MOVED_NOTICE, NAME_CHARS, PrMonitor, key_of, now_ms};

impl PrMonitor {
    /// The repository and number of the pull request `session_id` is bound to, when `url` is that
    /// pull request's address (the daemon's own form, as the card was shown).
    pub(super) fn bound_target(
        &self,
        session_id: &str,
        url: &str,
    ) -> Result<(String, u64), String> {
        let inner = self.lock();
        let tracked = inner
            .sessions
            .get(session_id)
            .and_then(|binding| inner.tracked.get(&binding.key))
            .ok_or("no pull request is bound to this session")?;
        if pr_url(&tracked.repo, tracked.number) != url {
            return Err("that is not the pull request this session is bound to".into());
        }
        Ok((tracked.repo.clone(), tracked.number))
    }

    /// Asks GitHub to auto-merge the session's pull request with `method`, pinned to `head_sha`
    /// (GitHub refuses if the branch has moved since). The caller has already checked that this
    /// is the desktop app and that its challenge fits. The pull request is read from GitHub
    /// again first, never taken from the status cache or from the caller: the draft state, the
    /// head commit and auto-merge itself. The repository's merge settings and allowed methods
    /// come from their own cache (up to five minutes old). The only calls to GitHub that
    /// change anything are this mutation and [`Self::disable_auto_merge`]; the daemon never calls
    /// a merge endpoint.
    pub(crate) async fn enable_auto_merge(
        &self,
        state: &Arc<DaemonState>,
        session_id: &str,
        url: &str,
        head_sha: &str,
        chosen: PrMergeMethod,
    ) -> Result<PrStatus, String> {
        if !state.settings().github.automerge.allowed {
            return Err(
                "auto-merge is turned off in your settings (github.automerge.allowed)".into(),
            );
        }
        let github = self
            .github
            .get()
            .cloned()
            .ok_or("GitHub is not available")?;
        let (repo, number) = self.bound_target(session_id, url)?;
        let status = self.refresh(state, session_id).await?;
        enable_refusal(&status, head_sha, chosen)?;
        if status.auto_merge.enabled {
            return match status.auto_merge.method {
                Some(current) if current == chosen => Ok(status),
                _ => Err("auto-merge is already on with another method: turn it off first".into()),
            };
        }
        let change = AutoMerge::Enable {
            method: github_method(chosen),
            expected_head_oid: head_sha.to_string(),
        };
        github
            .set_auto_merge(&repo, number, &change)
            .await
            .map_err(|error| refusal(&error))?;
        // From now on a different head turns it off again (see `guard_head`).
        self.set_confirmed(state, &key_of(&repo, number), Some(head_sha.to_string()));
        self.refresh(state, session_id).await
    }

    /// Turns the session's pull request's auto-merge off. Any local caller may ask; there is no
    /// challenge. Nothing is sent when it is already off.
    pub(crate) async fn disable_auto_merge(
        &self,
        state: &Arc<DaemonState>,
        session_id: &str,
        url: &str,
    ) -> Result<PrStatus, String> {
        let github = self
            .github
            .get()
            .cloned()
            .ok_or("GitHub is not available")?;
        let (repo, number) = self.bound_target(session_id, url)?;
        let status = self.refresh(state, session_id).await?;
        if !status.auto_merge.enabled {
            return Ok(status);
        }
        github
            .set_auto_merge(&repo, number, &AutoMerge::Disable)
            .await
            .map_err(|error| refusal(&error))?;
        self.set_confirmed(state, &key_of(&repo, number), None);
        self.refresh(state, session_id).await
    }

    /// Records (or, with `None`, forgets) the head commit the user confirmed for a pull request,
    /// and saves it with every session bound to it.
    fn set_confirmed(&self, state: &DaemonState, key: &Key, head: Option<String>) {
        self.replace_confirmed(state, key, None, head);
    }

    /// [`Self::set_confirmed`], but with `expected` given only when the record still holds that
    /// head: a record another call changed since it was read is left as it is.
    pub(super) fn replace_confirmed(
        &self,
        state: &DaemonState,
        key: &Key,
        expected: Option<&str>,
        head: Option<String>,
    ) {
        let sessions: Vec<String> = {
            let mut inner = self.lock();
            let Some(tracked) = inner.tracked.get_mut(key) else {
                return;
            };
            if expected.is_some_and(|expected| tracked.confirmed_head.as_deref() != Some(expected))
            {
                return;
            }
            if tracked.confirmed_head == head {
                return;
            }
            tracked.confirmed_head = head;
            inner
                .sessions
                .iter()
                .filter(|(_, bound)| bound.key == *key)
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in sessions {
            self.save(state, &id);
        }
    }

    /// After a read: when Imperium turned auto-merge on for the head the user confirmed and the
    /// head has moved since (a push by anyone), turns it off, forgets the confirmation, and says
    /// why in the next status. GitHub keeps auto-merge on across pushes, so this is what keeps a
    /// later push from being merged unconfirmed; only a merge GitHub completes inside one poll
    /// interval is outside it. Nothing is done when no confirmed head is recorded (Imperium did
    /// not enable it), or when the head is unchanged. A failed turn-off keeps the record, so the
    /// next poll tries again.
    pub(super) async fn guard_head(
        &self,
        state: &Arc<DaemonState>,
        github: &Arc<dyn GitHub>,
        key: &Key,
        status: &PrStatus,
    ) {
        let (confirmed, repo, number) = {
            let inner = self.lock();
            let Some(tracked) = inner.tracked.get(key) else {
                return;
            };
            let Some(confirmed) = tracked.confirmed_head.clone() else {
                return;
            };
            (confirmed, tracked.repo.clone(), tracked.number)
        };
        // A read that says auto-merge is off does not erase the record: it can be a read that
        // was in flight before the user turned it on. Only turning it off here clears it, and a
        // record that outlives its auto-merge can only cause one extra, harmless disable.
        if !status.auto_merge.enabled || status.head_sha == confirmed {
            return;
        }
        if let Err(error) = github
            .set_auto_merge(&repo, number, &AutoMerge::Disable)
            .await
        {
            tracing::warn!(%repo, pr = number, error = %clean(&error, ERROR_CHARS), "could not turn auto-merge off after the head moved");
            return;
        }
        self.set_confirmed(state, key, None);
        self.show_head_moved(state, key);
    }

    /// Puts the reason beside the card's auto-merge switch until the next poll reads it again,
    /// and tells the clients of every session bound to the pull request.
    fn show_head_moved(&self, state: &Arc<DaemonState>, key: &Key) {
        let (changed, sessions) = {
            let mut inner = self.lock();
            let Some(tracked) = inner.tracked.get_mut(key) else {
                return;
            };
            let Some(shown) = tracked.status.as_mut() else {
                return;
            };
            shown.auto_merge.enabled = false;
            shown.auto_merge.method = None;
            shown.auto_merge.reason_unavailable = Some(MOVED_NOTICE.to_string());
            shown.updated_at = now_ms();
            let shown = shown.clone();
            let sessions = bound_sessions(&inner, key);
            (shown, sessions)
        };
        for id in sessions {
            self.save(state, &id);
            state.announce(
                PULL_REQUESTS_CHANGED,
                PullRequestsChangedParams {
                    session_id: id.clone(),
                    status: Some(self.personal(&id, changed.clone())),
                },
            );
        }
    }

    /// Reads a pull request from GitHub now when a session follows it, so the cache and the
    /// clients see what the daemon just changed there.
    pub(crate) async fn refresh_pull_request(
        &self,
        state: &Arc<DaemonState>,
        repo: &str,
        number: u64,
    ) {
        let key = Key {
            repo: repo.to_ascii_lowercase(),
            number,
        };
        if self.lock().tracked.contains_key(&key) {
            self.set_confirmed(state, &key, None);
            let _ = self.read(state, &key).await;
        }
    }

    /// Turns auto-merge off before the daemon pushes `branch` for `session_id` (a push that
    /// opens or updates a pull request), when the session has a pull request bound on that
    /// branch. An error means the push must not happen.
    pub(crate) async fn disable_before_branch_push(
        &self,
        state: &Arc<DaemonState>,
        session_id: &str,
        branch: &str,
    ) -> Result<(), String> {
        let target = {
            let inner = self.lock();
            inner
                .sessions
                .get(session_id)
                .and_then(|binding| inner.tracked.get(&binding.key))
                .map(|t| {
                    (
                        t.repo.clone(),
                        t.number,
                        t.status.as_ref().map(|s| s.branch.clone()),
                    )
                })
        };
        let Some((repo, number, bound_branch)) = target else {
            return Ok(());
        };
        if bound_branch.is_some_and(|bound| bound != clean(branch, NAME_CHARS)) {
            return Ok(());
        }
        let github = self.github.get().cloned().ok_or(
            "GitHub is not available, so whether auto-merge is on cannot be checked: nothing was pushed",
        )?;
        disable_before_push(state, github.as_ref(), &repo, number).await
    }
}

/// What the user is told when GitHub refuses an auto-merge change. A pull request that can
/// already merge is the usual refusal: GitHub will not queue it, and Imperium never merges.
pub(super) fn refusal(error: &str) -> String {
    if error.contains("clean status") {
        return "GitHub will not queue auto-merge on a pull request that can already be merged: merge it yourself".into();
    }
    clean(error, ERROR_CHARS)
}

/// Why auto-merge cannot be turned on for the pull request as it reads now, if it cannot.
fn enable_refusal(status: &PrStatus, head_sha: &str, chosen: PrMergeMethod) -> Result<(), String> {
    // The reason the card showed beside the disabled switch (a draft, a repository that does
    // not allow auto-merge, a merge queue, settings this token cannot read).
    if let Some(reason) = &status.auto_merge.reason_unavailable {
        return Err(reason.clone());
    }
    if status.head_sha != head_sha {
        return Err(format!(
            "the branch moved since you looked (it was at {}, it is at {} now): look again and turn auto-merge on again",
            short(head_sha),
            short(&status.head_sha)
        ));
    }
    if !status.allowed_methods.contains(&chosen) {
        return Err(format!(
            "this repository does not allow {} merges",
            method_name(chosen)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> PrStatus {
        let pr = imperium_github::PrStatus {
            node_id: "n".into(),
            number: 7,
            title: "t".into(),
            url: String::new(),
            state: "OPEN".into(),
            is_draft: false,
            head_ref: "feature".into(),
            head_sha: "0123456789abcdef".into(),
            base_ref: "main".into(),
            is_in_merge_queue: false,
            review_decision: None,
            mergeable: "MERGEABLE".into(),
            merge_state: "CLEAN".into(),
            auto_merge: None,
            checks: Vec::new(),
        };
        let mut status = super::super::status::build("o/r", 7, &pr, None, false);
        status.allowed_methods = vec![PrMergeMethod::Squash];
        status
    }

    #[test]
    fn auto_merge_is_refused_in_the_order_reason_head_method() {
        let head = "0123456789abcdef";
        assert_eq!(
            enable_refusal(&status(), head, PrMergeMethod::Squash),
            Ok(())
        );
        let mut shown = status();
        shown.auto_merge.reason_unavailable = Some("because".into());
        assert_eq!(
            enable_refusal(&shown, "other", PrMergeMethod::Rebase),
            Err("because".into())
        );
        assert_eq!(
            enable_refusal(&status(), "ffffffffffffffff", PrMergeMethod::Rebase),
            Err("the branch moved since you looked (it was at ffffffff, it is at 01234567 now): look again and turn auto-merge on again".into())
        );
        assert_eq!(
            enable_refusal(&status(), head, PrMergeMethod::Rebase),
            Err("this repository does not allow rebase merges".into())
        );
    }
}
