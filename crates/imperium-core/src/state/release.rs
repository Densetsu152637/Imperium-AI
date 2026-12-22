//! Release on idle (protocol 0.110): a session the MCP harness started for an agent's task is
//! archived by the daemon once the harness is gone and the session has nothing left to do, so a
//! temporary environment made for the task goes with its last session (see
//! [`DaemonState::sweep_temporary_environment`]).
//!
//! The harness cannot be relied on to say it is done: Claude Code may kill it at once when the
//! agent finishes, with a session's turn still running. So the daemon watches the connection. A
//! session created with `release_on_idle` (or claimed with the `release_on_idle` control action)
//! belongs to the connection that did it. When that connection ends, the session is orphaned:
//! after a short grace, and as soon as it has nothing left to do, it is archived. The grace is
//! for a harness that lost its connection and connects again, which claims its sessions back
//! (the claim moves them to the new connection) before it runs out.
//!
//! Only a session in a temporary environment is ever archived this way; one in an environment
//! the user made is left alone, as is a pinned session. Archiving is the same non-destructive
//! archive the user has: the history stays and no file is touched. The mark is kept in the
//! session's record, so a daemon that restarts treats the session as orphaned too.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use imperium_engine::Session;
use imperium_protocol::session::SessionStatus;

use super::DaemonState;

/// The `.meta.json` field marking a session as released when idle.
pub(super) const META_FIELD: &str = "release_on_idle";

/// How long an orphaned session is kept for a harness that connects again, unless a test says
/// otherwise.
const DEFAULT_GRACE: Duration = Duration::from_secs(30);

/// Who a marked session belongs to.
#[derive(Debug, Clone, Copy)]
enum Owner {
    /// The connection with this id, which is still open.
    Connection(u64),
    /// Nobody, since this moment.
    Orphaned(Instant),
}

/// The sessions marked for release, by session id.
#[derive(Debug)]
pub(crate) struct Releases {
    owners: Mutex<HashMap<String, Owner>>,
    grace: Mutex<Duration>,
}

impl Default for Releases {
    fn default() -> Self {
        Releases {
            owners: Mutex::default(),
            grace: Mutex::new(DEFAULT_GRACE),
        }
    }
}

impl Releases {
    fn owners(&self) -> std::sync::MutexGuard<'_, HashMap<String, Owner>> {
        self.owners.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn grace(&self) -> Duration {
        *self.grace.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether a session has nothing left to do: idle, watching or merged, or failed its turn with
/// nobody to answer. Working, waiting on a permission or question, paused, and waiting for a
/// model are not.
fn finished(session: &Session) -> bool {
    match session.status().0 {
        SessionStatus::Idle | SessionStatus::Watching | SessionStatus::Merged => true,
        SessionStatus::NeedsAttention => !session.is_asking(),
        SessionStatus::Working | SessionStatus::Paused | SessionStatus::NeedsModel => false,
    }
}

impl DaemonState {
    /// How long a session whose connection ended is kept before it can be released. For tests.
    pub fn set_release_grace(&self, grace: Duration) {
        *self
            .releases
            .grace
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = grace;
    }

    /// Marks session `id` as the task of connection `owner`: released when idle once that
    /// connection is gone. Claiming again from another connection moves it there.
    pub(crate) fn claim_release(&self, id: &str, owner: u64) {
        self.releases
            .owners()
            .insert(id.to_string(), Owner::Connection(owner));
        self.update_meta(id, |meta| {
            meta.insert(META_FIELD.into(), true.into());
        });
    }

    /// Whether session `id`'s release is orphaned: its connection ended (or the daemon
    /// restarted), so any harness may claim it. A session held by a connection that is still
    /// open, or not marked at all, is not.
    pub(crate) fn release_orphaned(&self, id: &str) -> bool {
        matches!(self.releases.owners().get(id), Some(Owner::Orphaned(_)))
    }

    /// Whether session `id` is marked for release to connection `owner` and sits in a temporary
    /// environment: a session this connection started or claimed for a task, which it may end
    /// by archiving. Any caller can already claim a session and disconnect, which archives it,
    /// so this gives no power the claim did not.
    pub(crate) fn is_task_of(&self, id: &str, owner: u64) -> bool {
        matches!(self.releases.owners().get(id), Some(Owner::Connection(by)) if *by == owner)
            && self
                .placement(id)
                .environment_id
                .as_deref()
                .and_then(|environment| self.environments.get(environment))
                .is_some_and(|env| env.temporary)
    }

    /// Carries the mark over a resume: the record `meta` is the one read before the resume
    /// rewrote it. The connection that held the session is not there any more.
    pub(super) fn restore_release(&self, id: &str, meta: &serde_json::Value) {
        if meta[META_FIELD] != true {
            return;
        }
        self.releases
            .owners()
            .insert(id.to_string(), Owner::Orphaned(Instant::now()));
        self.update_meta(id, |meta| {
            meta.insert(META_FIELD.into(), true.into());
        });
        if let Some(me) = self.me.upgrade() {
            me.release_later(vec![id.to_string()]);
        }
    }

    /// Connection `owner` ended: its marked sessions are orphaned, and released when they are
    /// idle once the grace is over.
    pub(crate) fn connection_ended(self: &Arc<Self>, owner: u64) {
        let orphaned: Vec<String> = {
            let mut owners = self.releases.owners();
            let now = Instant::now();
            owners
                .iter_mut()
                .filter(|(_, held)| matches!(held, Owner::Connection(by) if *by == owner))
                .map(|(id, held)| {
                    *held = Owner::Orphaned(now);
                    id.clone()
                })
                .collect()
        };
        if !orphaned.is_empty() {
            self.release_later(orphaned);
        }
    }

    /// Looks at `ids` once the grace is over, for sessions that were idle all along.
    fn release_later(self: &Arc<Self>, ids: Vec<String>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let daemon = Arc::downgrade(self);
        let grace = self.releases.grace();
        runtime.spawn(async move {
            tokio::time::sleep(grace + Duration::from_millis(10)).await;
            let Some(state) = daemon.upgrade() else {
                return;
            };
            for id in &ids {
                state.release_if_idle(id);
            }
        });
    }

    /// Watches a session's turns and its subagents' tasks: when one ends in an orphaned session,
    /// the session is released if that left it with nothing to do.
    pub(super) fn watch_release(
        self: &Arc<Self>,
        id: String,
        mut events: tokio::sync::broadcast::Receiver<imperium_protocol::session::AgentEvent>,
    ) {
        use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
        use tokio::sync::broadcast::error::RecvError;
        let daemon = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                };
                let ended = match event.event {
                    SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => {
                        event.agent_id == ROOT_AGENT
                    }
                    // A subagent may outlive the root's turn.
                    SessionEvent::TaskFinished { .. } | SessionEvent::TaskPaused { .. } => true,
                    _ => false,
                };
                if !ended {
                    continue;
                }
                let Some(state) = daemon.upgrade() else {
                    return;
                };
                if !state.is_orphaned(&id) {
                    continue;
                }
                // The status follows the event a moment later; a queued message may start the
                // next turn at once, which this leaves to that turn's end.
                for _ in 0..40 {
                    if state.release_if_idle(&id) || !state.is_orphaned(&id) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        });
    }

    fn is_orphaned(&self, id: &str) -> bool {
        matches!(self.releases.owners().get(id), Some(Owner::Orphaned(_)))
    }

    /// Archives session `id` when it is orphaned past the grace, in a temporary environment,
    /// and has nothing left to do. True when it is settled (archived, or no longer subject to
    /// release); false when it should be looked at again later.
    pub(crate) fn release_if_idle(&self, id: &str) -> bool {
        let since = match self.releases.owners().get(id) {
            Some(Owner::Orphaned(since)) => *since,
            // Claimed by a connection that is there, or not marked at all.
            _ => return true,
        };
        if since.elapsed() < self.releases.grace() {
            return false;
        }
        let Some(session) = self.session(id) else {
            // Not running: archived or deleted already.
            self.forget_release(id);
            return true;
        };
        let placement = self.placement(id);
        let temporary = placement
            .environment_id
            .as_deref()
            .and_then(|environment| self.environments.get(environment))
            .is_some_and(|env| env.temporary);
        if !temporary || placement.pinned || placement.persistent || placement.project_agent {
            self.forget_release(id);
            return true;
        }
        if !finished(&session) {
            return false;
        }
        // Claimed again in the meantime: the connection that did so owns it.
        {
            let mut owners = self.releases.owners();
            if !matches!(owners.get(id), Some(Owner::Orphaned(_))) {
                return true;
            }
            owners.remove(id);
        }
        match self.archive(id) {
            Ok(_) => tracing::info!(session = %id, "released a session whose caller is gone"),
            Err(error) => tracing::warn!(session = %id, %error, "could not release a session"),
        }
        true
    }

    /// A message to session `id` from connection `sender`: when the session is marked and
    /// `sender` is not the connection that owns it, someone else has taken it over and its mark
    /// is cleared, so the session is no longer released when it goes idle. The owner's own
    /// messages keep the mark.
    pub(crate) fn release_taken_over(&self, id: &str, sender: u64) {
        let taken = {
            let mut owners = self.releases.owners();
            match owners.get(id) {
                Some(Owner::Connection(by)) if *by == sender => false,
                Some(_) => owners.remove(id).is_some(),
                None => false,
            }
        };
        if taken {
            self.clear_release_mark(id);
        }
    }

    /// Drops session `id`'s persisted mark, with its in-memory one.
    pub(super) fn clear_release_mark(&self, id: &str) {
        self.forget_release(id);
        self.update_meta(id, |meta| {
            meta.remove(META_FIELD);
        });
    }

    /// Forgets session `id`'s mark, once it is archived or deleted or is no longer one to release.
    pub(super) fn forget_release(&self, id: &str) {
        self.releases.owners().remove(id);
    }
}
