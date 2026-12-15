//! Reading pull requests from GitHub: the poll loop, one read, and the back-off after a failure.

use crate::DaemonState;
use imperium_github::{GitHub, MergeSettings};
use imperium_protocol::methods::{
    PULL_REQUESTS_CHANGED, PrConflictState, PrState, PrStatus, PullRequestsChangedParams,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::status::{apply_overlay, build, clean};
use super::{
    ERROR_CHARS, Inner, Key, MAX_BACKOFF, PrMonitor, SETTINGS_TTL, Tracked, UNKNOWN_HELD, now_ms,
};

impl PrMonitor {
    /// Reads a session's pull request from GitHub now and updates the cache.
    pub(crate) async fn refresh(
        &self,
        state: &Arc<DaemonState>,
        session_id: &str,
    ) -> Result<PrStatus, String> {
        let key = self
            .lock()
            .sessions
            .get(session_id)
            .map(|binding| binding.key.clone())
            .ok_or("no pull request is bound to this session")?;
        let status = self.read(state, &key).await?;
        Ok(self.personal(session_id, status))
    }

    /// One poll pass: reads each pull request that is due (all of them when `force`), and
    /// returns how long until the next one is due.
    pub async fn poll(&self, state: &Arc<DaemonState>, force: bool) -> Duration {
        self.prune(state);
        let now = Instant::now();
        let due: Vec<Key> = self
            .lock()
            .tracked
            .iter()
            .filter(|(_, tracked)| force || tracked.next_due <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in due {
            let _ = self.read(state, &key).await;
        }
        self.retry_orphans(state, force).await;
        if let Some(github) = self.github.get() {
            crate::autofix::review::pass(state, github, force).await;
        }
        let interval = self.interval();
        let now = Instant::now();
        let orphan = self.next_orphan(state);
        self.lock()
            .tracked
            .values()
            .map(|tracked| tracked.next_due)
            .chain(orphan)
            .map(|due| due.saturating_duration_since(now))
            .min()
            .unwrap_or(interval)
            .min(interval)
            .max(Duration::from_millis(10))
    }

    /// Forgets bindings of sessions that no longer exist.
    fn prune(&self, state: &DaemonState) {
        let ids: Vec<String> = self.lock().sessions.keys().cloned().collect();
        for id in ids {
            if state.session(&id).is_none() {
                self.forget(state, &id);
            }
        }
    }

    /// Reads one pull request, stores the outcome, and tells the bound sessions' clients when
    /// the status (or its error) changed.
    pub(super) async fn read(
        &self,
        state: &Arc<DaemonState>,
        key: &Key,
    ) -> Result<PrStatus, String> {
        let Some(github) = self.github.get().cloned() else {
            return Err("GitHub is not available".to_string());
        };
        let (repo, number) = {
            let inner = self.lock();
            let tracked = inner
                .tracked
                .get(key)
                .ok_or("the pull request is no longer bound")?;
            (tracked.repo.clone(), tracked.number)
        };
        let archive = state.settings().sessions.auto_archive_on_pr_close;
        let result = self.fetch(&github, &repo, number, archive).await;
        let interval = self.interval();
        let (outcome, changed, sessions) = {
            let mut inner = self.lock();
            let sessions = bound_sessions(&inner, key);
            let Some(tracked) = inner.tracked.get_mut(key) else {
                return result;
            };
            let (outcome, changed) = record_read(tracked, result, interval);
            (outcome, changed, sessions)
        };
        if changed {
            self.announce_read(state, key, &sessions);
        }
        if let Ok(status) = &outcome {
            self.guard_head(state, &github, key, status).await;
        }
        // A merged or closed pull request archives its session once the session may be
        // archived, which can be some polls after the merge.
        if let Ok(status) = &outcome
            && matches!(status.state, PrState::Merged | PrState::Closed)
        {
            for id in &sessions {
                if let Some(session) = state.session(id) {
                    state.archive_after_pull_request(&session);
                }
            }
        }
        outcome
    }

    /// Asks GitHub for the pull request, and for the repository's merge settings while it is
    /// open, and builds the wire status.
    async fn fetch(
        &self,
        github: &Arc<dyn GitHub>,
        repo: &str,
        number: u64,
        archive: bool,
    ) -> Result<PrStatus, String> {
        let pr = github.pr_status(repo, number).await?;
        let settings = if pr.state == "OPEN" {
            Some(self.merge_settings(github, repo).await)
        } else {
            None
        };
        Ok(build(repo, number, &pr, settings.as_ref(), archive))
    }

    /// Tells the bound sessions and their clients that the pull request's status changed.
    fn announce_read(&self, state: &Arc<DaemonState>, key: &Key, sessions: &[String]) {
        let status = self.lock().tracked.get(key).and_then(|t| t.status.clone());
        for id in sessions {
            if let (Some(session), Some(status)) = (state.session(id), &status) {
                apply_overlay(&session, status);
            }
            self.save(state, id);
            state.announce(
                PULL_REQUESTS_CHANGED,
                PullRequestsChangedParams {
                    session_id: id.clone(),
                    status: status.clone().map(|s| self.personal(id, s)),
                },
            );
        }
    }

    /// The repository's allowed merge methods, read at most every five minutes (an error is
    /// kept as long, so a token without push access does not retry on every poll).
    async fn merge_settings(
        &self,
        github: &Arc<dyn GitHub>,
        repo: &str,
    ) -> Result<MergeSettings, String> {
        let key = repo.to_ascii_lowercase();
        if let Some((at, result)) = self.lock().settings.get(&key)
            && at.elapsed() < SETTINGS_TTL
        {
            return result.clone();
        }
        let result = github.repo_merge_settings(repo).await;
        self.lock()
            .settings
            .insert(key, (Instant::now(), result.clone()));
        result
    }
}

/// GitHub answers `UNKNOWN` for the mergeability of a pull request while it works it out, and
/// the answer can come back as `UNKNOWN` between two known ones. For the same head commit and
/// base branch, up to [`UNKNOWN_HELD`] such reads in a row keep what the card showed, so it does
/// not flap between "can merge", "unknown" and "conflicts". A new head or base shows `UNKNOWN`
/// at once: what was known was about another commit.
pub(super) fn hold_known_mergeability(
    old: Option<&PrStatus>,
    fresh: &mut PrStatus,
    held: &mut u32,
) {
    if fresh.mergeable != PrConflictState::Unknown {
        *held = 0;
        return;
    }
    let Some(old) = old else {
        return;
    };
    if old.mergeable != PrConflictState::Unknown
        && old.head_sha == fresh.head_sha
        && old.base == fresh.base
        && *held < UNKNOWN_HELD
    {
        fresh.mergeable = old.mergeable;
        fresh.merge_state.clone_from(&old.merge_state);
        *held += 1;
    }
}

/// How long to wait after the `failures`-th failed poll in a row: the interval doubled each
/// time up to 15 minutes, and at least as long as GitHub said a rate limit lasts.
pub(super) fn backoff(failures: u32, interval: Duration, error: &str) -> Duration {
    let mut delay = interval
        .saturating_mul(1 << failures.min(5))
        .min(MAX_BACKOFF);
    if let Some(wait) = error
        .split_once("allowed in ")
        .and_then(|(_, rest)| rest.split_once('s'))
        .and_then(|(seconds, _)| seconds.trim().parse::<u64>().ok())
    {
        delay = delay.max(Duration::from_secs(wait).min(MAX_BACKOFF));
    }
    delay
}

/// Stores what a read returned in the tracked entry and schedules the next poll. Returns the
/// outcome for the caller and whether the status the clients see changed.
fn record_read(
    tracked: &mut Tracked,
    result: Result<PrStatus, String>,
    interval: Duration,
) -> (Result<PrStatus, String>, bool) {
    match result {
        Ok(mut fresh) => {
            tracked.failures = 0;
            tracked.last_error = None;
            tracked.read_at = Some(Instant::now());
            tracked.next_due = Instant::now() + interval;
            hold_known_mergeability(
                tracked.status.as_ref(),
                &mut fresh,
                &mut tracked.unknown_held,
            );
            let changed = match &tracked.status {
                Some(old) => {
                    fresh.updated_at = old.updated_at;
                    fresh != *old
                }
                None => true,
            };
            if changed {
                fresh.updated_at = now_ms();
                tracked.status = Some(fresh.clone());
            }
            (Ok(fresh), changed)
        }
        Err(error) => {
            let error = clean(&error, ERROR_CHARS);
            tracked.failures += 1;
            tracked.last_error = Some(error.clone());
            tracked.next_due = Instant::now() + backoff(tracked.failures, interval, &error);
            let mut changed = false;
            if let Some(status) = &mut tracked.status
                && status.error.as_deref() != Some(error.as_str())
            {
                status.error = Some(error.clone());
                status.updated_at = now_ms();
                changed = true;
            }
            (Err(error), changed)
        }
    }
}

/// The sessions bound to the pull request.
pub(super) fn bound_sessions(inner: &Inner, key: &Key) -> Vec<String> {
    inner
        .sessions
        .iter()
        .filter(|(_, bound)| bound.key == *key)
        .map(|(id, _)| id.clone())
        .collect()
}
