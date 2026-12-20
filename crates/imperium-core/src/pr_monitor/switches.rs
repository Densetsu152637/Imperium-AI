//! A session's own switches on its pull request (auto-fix, archive on close, and the clients'
//! monitor flag), and the status as that session sees it.

use crate::DaemonState;
use imperium_protocol::methods::{PULL_REQUESTS_CHANGED, PrStatus, PullRequestsChangedParams};
use std::sync::Arc;

use super::status::clean;
use super::{ERROR_CHARS, PrMonitor};

impl PrMonitor {
    /// `status` with this session's own switches.
    pub(super) fn personal(&self, session_id: &str, mut status: PrStatus) -> PrStatus {
        if let Some(binding) = self.lock().sessions.get(session_id) {
            status.auto_fix = binding.auto_fix;
            status.auto_archive_on_close = binding.auto_archive_on_close;
            let (handled, ignored) = self.review.flags(&status.repo, status.number);
            status.untrusted_handled = handled;
            status.ignored_comments = ignored;
        }
        status
    }

    /// Sets a session's per-binding switches and records them. Turning `auto_fix` on makes the
    /// session the owner whose checkout review comments wake, from the comments there now on;
    /// turning it off stops that. False when the session has no binding. The caller has checked
    /// that the pull request is the account's own (see [`Self::set_monitor`]).
    pub fn set_switches(
        &self,
        state: &DaemonState,
        session_id: &str,
        auto_fix: Option<bool>,
        auto_archive_on_close: Option<bool>,
    ) -> bool {
        let target = {
            let mut inner = self.lock();
            let Some(binding) = inner.sessions.get_mut(session_id) else {
                return false;
            };
            binding.auto_fix = auto_fix.unwrap_or(binding.auto_fix);
            binding.auto_archive_on_close =
                auto_archive_on_close.unwrap_or(binding.auto_archive_on_close);
            let key = binding.key.clone();
            inner
                .tracked
                .get(&key)
                .map(|tracked| (tracked.repo.clone(), tracked.number))
        };
        if let (Some(on), Some((repo, number))) = (auto_fix, target) {
            match (on, state.session(session_id)) {
                (true, Some(session)) => {
                    if let Ok(project) = super::url::work_folder_now(&session, &repo, None) {
                        self.review
                            .enroll(state, &repo, number, session_id, &project);
                    }
                }
                (false, _) => self.review.deactivate(state, &repo, number),
                (true, None) => {}
            }
        }
        self.save(state, session_id);
        if let Ok(status) = self.status(session_id) {
            state.announce(
                PULL_REQUESTS_CHANGED,
                PullRequestsChangedParams {
                    session_id: session_id.to_string(),
                    status: Some(status),
                },
            );
        }
        true
    }

    /// `pull_requests.set_monitor`: sets a session's switches for the pull request at `url`.
    /// Turning auto-fix on is refused unless the signed-in account opened the pull request (its
    /// comments, reviews and the checks of its branch are then the account's own business).
    pub(crate) async fn set_monitor(
        &self,
        state: &Arc<DaemonState>,
        params: &imperium_protocol::methods::PullRequestsSetMonitorParams,
    ) -> Result<PrStatus, String> {
        let (repo, number) = self.bound_target(&params.session_id, &params.url)?;
        if params.auto_fix == Some(true) {
            let github = self
                .github
                .get()
                .cloned()
                .ok_or("GitHub is not available, so auto-fix was not turned on")?;
            match github.is_own_pull_request(&repo, number).await {
                Ok(true) => {}
                Ok(false) => {
                    return Err(
                        "auto-fix works only on pull requests you opened; this one is someone else's"
                            .to_string(),
                    );
                }
                Err(error) => {
                    return Err(format!(
                        "could not check who opened the pull request, so auto-fix was not turned on: {}",
                        clean(&error, ERROR_CHARS)
                    ));
                }
            }
        }
        if params.ack_untrusted == Some(true) {
            self.review.ack(state, &repo, number);
        }
        if !self.set_switches(
            state,
            &params.session_id,
            params.auto_fix,
            params.auto_archive_on_close,
        ) {
            return Err("no pull request is bound to this session".to_string());
        }
        self.status(&params.session_id)
    }
}
