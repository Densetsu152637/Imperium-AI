//! Binding a session to a pull request: its switches, what is saved with the session, and what
//! happens when the binding ends.

use crate::DaemonState;
use imperium_engine::Session;
use imperium_github::AutoMerge;
use imperium_protocol::methods::{
    PULL_REQUESTS_CHANGED, PrStatus, PullRequestsChangedParams, SESSION_UPDATED,
};
use imperium_protocol::session::SessionStatus;
use serde_json::Value;
use std::time::Instant;

use super::status::{apply_overlay, clean, pr_url};
use super::url::{check_repo, parse_pr_url};
use super::{Binding, ERROR_CHARS, Inner, Key, Orphan, PrMonitor, Tracked};

/// What a bind changed, for the work done once the lock is released.
struct Rebound {
    cached: Option<PrStatus>,
    moved: bool,
    orphan: Option<Orphan>,
    left: Option<Key>,
}

impl PrMonitor {
    /// Binds `session` to a pull request, replacing any it had, and polls soon. The status is
    /// filled in by the poller (or [`Self::refresh`]); a pull request another session already
    /// follows is announced to this session at once.
    pub(crate) fn bind(&self, state: &DaemonState, session: &Session, repo: &str, number: u64) {
        let archive = state.settings().sessions.auto_archive_on_pr_close;
        let Rebound {
            cached,
            moved,
            orphan,
            left,
        } = self.rebind(session.id(), repo, number, archive);
        // The new pull request starts with the switches off; the old one is no longer woken.
        if let Some(left) = left {
            self.review.deactivate(state, &left.repo, left.number);
        }
        // The session left a pull request it had turned auto-merge on for.
        if let Some(orphan) = orphan {
            self.disown(state, orphan);
        }
        self.save(state, session.id());
        self.announce_bound(state, session, repo, number, cached);
        if moved {
            state.announce(SESSION_UPDATED, state.summary(session));
        }
        self.kick.notify_one();
    }

    /// Records the binding under the lock: keeps the switches of the same pull request, drops
    /// the one the session left, and reads what is cached for the new one.
    fn rebind(&self, session_id: &str, repo: &str, number: u64, archive: bool) -> Rebound {
        let key = Key {
            repo: repo.to_ascii_lowercase(),
            number,
        };
        let mut inner = self.lock();
        let previous = inner.sessions.get(session_id).cloned();
        let moved = previous.as_ref().is_none_or(|old| old.key != key);
        // The same pull request again keeps the switches the session has.
        let binding = match previous.as_ref().filter(|old| old.key == key) {
            Some(old) => old.clone(),
            None => Binding {
                key: key.clone(),
                auto_fix: false,
                auto_archive_on_close: archive,
            },
        };
        inner.sessions.insert(session_id.to_string(), binding);
        Self::track(&mut inner, repo, number, None, None);
        let left = previous
            .as_ref()
            .filter(|old| old.key != key)
            .map(|old| old.key.clone());
        let orphan = previous
            .filter(|old| old.key != key)
            .and_then(|old| Self::drop_if_unused(&mut inner, &old.key));
        Rebound {
            cached: inner.tracked.get(&key).and_then(|t| t.status.clone()),
            moved,
            orphan,
            left,
        }
    }

    /// Shows the session its pull request: the cached status when there is one, else a bare
    /// `watching` until the first poll.
    fn announce_bound(
        &self,
        state: &DaemonState,
        session: &Session,
        repo: &str,
        number: u64,
        cached: Option<PrStatus>,
    ) {
        match cached {
            Some(status) => {
                apply_overlay(session, &status);
                state.announce(
                    PULL_REQUESTS_CHANGED,
                    PullRequestsChangedParams {
                        session_id: session.id().to_string(),
                        status: Some(self.personal(session.id(), status)),
                    },
                );
            }
            None => session.set_watch(Some((SessionStatus::Watching, format!("{repo}#{number}")))),
        }
    }

    /// The tracked entry for a pull request, made when nobody follows it yet. `saved` is a
    /// status read before a restart, kept only until the first poll replaces it.
    fn track(
        inner: &mut Inner,
        repo: &str,
        number: u64,
        saved: Option<PrStatus>,
        confirmed_head: Option<String>,
    ) {
        let key = Key {
            repo: repo.to_ascii_lowercase(),
            number,
        };
        let tracked = inner.tracked.entry(key).or_insert_with(|| Tracked {
            repo: repo.to_string(),
            number,
            status: None,
            last_error: None,
            failures: 0,
            next_due: Instant::now(),
            read_at: None,
            confirmed_head: None,
            unknown_held: 0,
        });
        if tracked.status.is_none() {
            tracked.status = saved;
        }
        if tracked.confirmed_head.is_none() {
            tracked.confirmed_head = confirmed_head;
        }
    }

    /// Writes a session's binding, switches and last status into its record, so a restart
    /// brings them back.
    pub(super) fn save(&self, state: &DaemonState, session_id: &str) {
        let record = {
            let inner = self.lock();
            let Some(binding) = inner.sessions.get(session_id) else {
                return;
            };
            let tracked = inner.tracked.get(&binding.key);
            serde_json::json!({
                "url": tracked.map(|t| pr_url(&t.repo, t.number)),
                "auto_fix": binding.auto_fix,
                "auto_archive_on_close": binding.auto_archive_on_close,
                "status": tracked.and_then(|t| t.status.as_ref()),
                "auto_merge_head": tracked.and_then(|t| t.confirmed_head.as_ref()),
            })
        };
        state.record_pull_request(session_id, Some(record));
    }

    /// Takes a session's binding back after a restart from what [`Self::save`] wrote. Nothing
    /// is announced (the session is starting). The repository is checked against the session's
    /// `origin` again, so a binding always means the session's own repository even after the
    /// record was edited or the remote changed; a record that fails the check is dropped, with
    /// its `pull_request` key, and logged. A record that does not parse is ignored.
    pub(crate) fn restore(&self, state: &DaemonState, session: &Session, record: &Value) {
        let Some((repo, number)) = record["url"]
            .as_str()
            .and_then(|url| parse_pr_url(url).ok())
        else {
            return;
        };
        self.review.ensure(state);
        if let Err(reason) = check_repo(session, &repo) {
            tracing::warn!(session = %session.id(), %reason, "the saved pull request is not this session's own; it is unbound");
            state.record_pull_request(session.id(), None);
            return;
        }
        let saved = serde_json::from_value::<PrStatus>(record["status"].clone())
            .ok()
            .filter(|s| s.repo.eq_ignore_ascii_case(&repo) && s.number == number);
        {
            let mut inner = self.lock();
            inner.sessions.insert(
                session.id().to_string(),
                Binding {
                    key: Key {
                        repo: repo.to_ascii_lowercase(),
                        number,
                    },
                    auto_fix: record["auto_fix"].as_bool().unwrap_or(false),
                    auto_archive_on_close: record["auto_archive_on_close"]
                        .as_bool()
                        .unwrap_or(state.settings().sessions.auto_archive_on_pr_close),
                },
            );
            let confirmed = record["auto_merge_head"].as_str().map(str::to_string);
            Self::track(&mut inner, &repo, number, saved.clone(), confirmed);
        }
        if record["auto_fix"].as_bool().unwrap_or(false) {
            // The checkout the pull request's repository is in, not the session's own folder
            // (which may be a parent of many repositories).
            if let Ok(project) = super::url::work_folder_now(session, &repo, None) {
                self.review
                    .enroll_if_missing(state, &repo, number, session.id(), &project);
            }
        }
        match saved {
            Some(status) => apply_overlay(session, &status),
            None => session.set_watch(Some((SessionStatus::Watching, format!("{repo}#{number}")))),
        }
        self.kick.notify_one();
    }

    /// Binds the session that `session.review_pull_request` just opened `url` for. The pull
    /// request is the session's own, so it goes through the same origin check as
    /// `pull_requests.bind`.
    pub fn bind_opened(
        &self,
        state: &DaemonState,
        session_id: &str,
        url: &str,
    ) -> Result<(), String> {
        let session = state.session(session_id).ok_or("no such session")?;
        let (repo, number) = parse_pr_url(url)?;
        check_repo(&session, &repo)?;
        self.bind(state, &session, &repo, number);
        Ok(())
    }

    /// Drops the tracked entry nobody follows any more. When Imperium had turned auto-merge on
    /// for it (a head is recorded), the pull request is returned: nothing would watch its head
    /// from now on, so [`Self::disown`] turns auto-merge off.
    fn drop_if_unused(inner: &mut Inner, key: &Key) -> Option<Orphan> {
        if inner.sessions.values().any(|bound| bound.key == *key) {
            return None;
        }
        let tracked = inner.tracked.remove(key)?;
        tracked.confirmed_head.map(|head| Orphan {
            repo: tracked.repo,
            number: tracked.number,
            head,
        })
    }

    /// Before an unbind: when this session is the last to follow a pull request Imperium turned
    /// auto-merge on for, turns it off. An error means the unbind must not go ahead. The
    /// confirmation is cleared afterwards only if it is still the one read before the turn-off:
    /// an enable that finished meanwhile (this session or another one that bound the pull
    /// request) has recorded a newer head, which stays.
    pub(crate) async fn release(
        &self,
        state: &DaemonState,
        session_id: &str,
    ) -> Result<(), String> {
        let (key, repo, number, head) = {
            let inner = self.lock();
            let Some(binding) = inner.sessions.get(session_id) else {
                return Ok(());
            };
            let shared = inner
                .sessions
                .iter()
                .any(|(id, bound)| id != session_id && bound.key == binding.key);
            let Some(tracked) = inner.tracked.get(&binding.key) else {
                return Ok(());
            };
            let Some(head) = tracked.confirmed_head.clone() else {
                return Ok(());
            };
            if shared {
                return Ok(());
            }
            (
                binding.key.clone(),
                tracked.repo.clone(),
                tracked.number,
                head,
            )
        };
        let github = self.github.get().cloned().ok_or(
            "auto-merge is on and GitHub is not available to turn it off, so the pull request was not unbound",
        )?;
        github
            .set_auto_merge(&repo, number, &AutoMerge::Disable)
            .await
            .map_err(|error| {
                format!(
                    "auto-merge is on and could not be turned off, so the pull request was not unbound: {}",
                    clean(&error, ERROR_CHARS)
                )
            })?;
        self.replace_confirmed(state, &key, Some(&head), None);
        Ok(())
    }

    /// Ends a session's binding, switches its watch overlay off, and tells clients. False when
    /// it had none.
    pub(crate) fn unbind(&self, state: &DaemonState, session: &Session) -> bool {
        let target = self.target_of(session.id());
        let was_bound = self.forget(state, session.id());
        // Unbinding is the user's choice: the pull request is not woken any more. (A session
        // that is deleted or archived keeps its pull request in the ledger instead.)
        if let (true, Some((repo, number))) = (was_bound, target) {
            self.review.deactivate(state, &repo, number);
        }
        session.set_watch(None);
        if was_bound {
            state.record_pull_request(session.id(), None);
            state.announce(SESSION_UPDATED, state.summary(session));
            state.announce(
                PULL_REQUESTS_CHANGED,
                PullRequestsChangedParams {
                    session_id: session.id().to_string(),
                    status: None,
                },
            );
        }
        was_bound
    }

    /// Drops a session's binding without telling anyone (the session itself is gone).
    pub(crate) fn forget(&self, state: &DaemonState, session_id: &str) -> bool {
        let orphan = {
            let mut inner = self.lock();
            let Some(binding) = inner.sessions.remove(session_id) else {
                return false;
            };
            Self::drop_if_unused(&mut inner, &binding.key)
        };
        if let Some(orphan) = orphan {
            self.disown(state, orphan);
        }
        true
    }
}
