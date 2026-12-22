//! Approval requests from unattended work (an auto-fix push, for example). They wait here
//! until a client answers with `approvals.respond`; every client is told when one arrives, and
//! when one is taken back unanswered.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use chrono::Local;
use imperium_protocol::methods::{
    APPROVAL_REQUESTED, APPROVAL_WITHDRAWN, ApprovalInfo, ApprovalWithdrawnParams,
};
use tokio::sync::oneshot;

use crate::DaemonState;

/// The answer to a request whose text may be edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub approve: bool,
    /// The text the user sent instead of the proposed one.
    pub text: Option<String>,
}

#[derive(Debug)]
enum Reply {
    Plain(oneshot::Sender<bool>),
    Text(oneshot::Sender<Answer>),
}

#[derive(Debug)]
struct Pending {
    info: ApprovalInfo,
    reply: Reply,
}

/// Why an answer was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RespondError {
    /// Text was sent for a request whose text cannot be edited.
    NoText,
}

/// Whose call a request stands for: an agent of a session.
struct Asker {
    session_id: String,
    agent_id: String,
}

#[derive(Debug, Default)]
pub struct Approvals {
    next: AtomicU64,
    pending: Mutex<BTreeMap<u64, Pending>>,
}

impl Approvals {
    fn queue(
        &self,
        daemon: &DaemonState,
        kind: &str,
        summary: String,
        (text, asker): (Option<String>, Option<Asker>),
        reply: Reply,
    ) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (session_id, agent_id) = asker
            .map(|asker| (asker.session_id, asker.agent_id))
            .unzip();
        let info = ApprovalInfo {
            id,
            kind: kind.to_string(),
            summary,
            requested_at: Local::now().to_rfc3339(),
            text,
            session_id,
            agent_id,
        };
        self.lock().insert(
            id,
            Pending {
                info: info.clone(),
                reply,
            },
        );
        daemon.announce(APPROVAL_REQUESTED, info);
        id
    }

    /// Queues a request and announces it; the receiver yields the answer (`false` if the
    /// daemon drops the request).
    pub fn request(
        &self,
        daemon: &DaemonState,
        kind: &str,
        summary: String,
    ) -> oneshot::Receiver<bool> {
        let (answer, receiver) = oneshot::channel();
        self.queue(daemon, kind, summary, (None, None), Reply::Plain(answer));
        receiver
    }

    /// Like [`Self::request`], also returning the request's id (the one `approvals.list` shows),
    /// for a caller that tells someone else which request to answer.
    pub fn request_with_id(
        &self,
        daemon: &DaemonState,
        kind: &str,
        summary: String,
    ) -> (u64, oneshot::Receiver<bool>) {
        let (answer, receiver) = oneshot::channel();
        let id = self.queue(daemon, kind, summary, (None, None), Reply::Plain(answer));
        (id, receiver)
    }

    /// Like [`Self::request`], for a request a session's call waits on: the card is tied to
    /// the session by its id, so [`Self::deny_session`] finds it whatever the summary says, and
    /// names the agent of it that asks (`ROOT_AGENT` for the main one).
    /// Also returns the card's id, for [`Self::withdraw`].
    pub fn request_for_session(
        &self,
        daemon: &DaemonState,
        kind: &str,
        session_id: &str,
        agent_id: &str,
        summary: String,
    ) -> (u64, oneshot::Receiver<bool>) {
        let (answer, receiver) = oneshot::channel();
        let id = self.queue(
            daemon,
            kind,
            summary,
            (
                None,
                Some(Asker {
                    session_id: session_id.to_string(),
                    agent_id: agent_id.to_string(),
                }),
            ),
            Reply::Plain(answer),
        );
        (id, receiver)
    }

    /// Takes the request `id` back unanswered and tells every client why. Returns `false`, and
    /// says nothing, when it was already answered. Nothing is ever approved this way.
    pub fn withdraw(&self, daemon: &DaemonState, id: u64, reason: &str) -> bool {
        if self.lock().remove(&id).is_none() {
            return false;
        }
        daemon.announce(
            APPROVAL_WITHDRAWN,
            ApprovalWithdrawnParams {
                id,
                reason: reason.to_string(),
            },
        );
        true
    }

    /// Queues a request for `text`, which the user may replace before approving it.
    pub fn request_text(
        &self,
        daemon: &DaemonState,
        kind: &str,
        summary: String,
        text: String,
    ) -> oneshot::Receiver<Answer> {
        let (answer, receiver) = oneshot::channel();
        self.queue(
            daemon,
            kind,
            summary,
            (Some(text), None),
            Reply::Text(answer),
        );
        receiver
    }

    pub fn list(&self) -> Vec<ApprovalInfo> {
        self.lock()
            .values()
            .map(|pending| pending.info.clone())
            .collect()
    }

    /// Answers a request; false when there is no such pending request.
    pub fn respond(&self, id: u64, approve: bool) -> bool {
        self.respond_with(id, approve, None).unwrap_or(false)
    }

    /// Answers a request, with the user's own text for one whose text may be edited. Text for
    /// any other request is refused, and that request stays pending.
    pub fn respond_with(
        &self,
        id: u64,
        approve: bool,
        text: Option<String>,
    ) -> Result<bool, RespondError> {
        let mut pending = self.lock();
        if text.is_some()
            && pending
                .get(&id)
                .is_some_and(|p| matches!(p.reply, Reply::Plain(_)))
        {
            return Err(RespondError::NoText);
        }
        let Some(Pending { reply, .. }) = pending.remove(&id) else {
            return Ok(false);
        };
        match reply {
            Reply::Plain(answer) => {
                let _ = answer.send(approve);
            }
            Reply::Text(answer) => {
                let _ = answer.send(Answer {
                    approve,
                    text: text.filter(|_| approve),
                });
            }
        }
        Ok(true)
    }

    /// Declines every request of `kind` that stands for a call of `session_id`. The session is
    /// matched by the id stored with the request, never looked for in a summary (which quotes
    /// text the model wrote).
    pub fn deny_session(&self, session_id: &str, kind: &str) {
        let ids: Vec<u64> = self
            .lock()
            .iter()
            .filter(|(_, p)| {
                p.info.kind == kind && p.info.session_id.as_deref() == Some(session_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.respond(id, false);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use imperium_protocol::session::ROOT_AGENT;

    use super::*;

    fn daemon() -> (tempfile::TempDir, std::sync::Arc<DaemonState>) {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        (home, state)
    }

    #[test]
    fn a_session_card_is_matched_by_its_id_not_by_its_summary() {
        let (_home, state) = daemon();
        let approvals = Approvals::default();
        let (_, mut a) =
            approvals.request_for_session(&state, "tool", "A", ROOT_AGENT, "run_command".into());
        let (_, mut b) = approvals.request_for_session(
            &state,
            "tool",
            "B",
            ROOT_AGENT,
            "run_command in session B: echo in session A: x".into(),
        );
        approvals.deny_session("A", "tool");
        assert_eq!(a.try_recv(), Ok(false));
        assert!(b.try_recv().is_err(), "B's card was answered");
        assert_eq!(approvals.list().len(), 1);
    }

    #[test]
    fn a_request_names_its_session_and_agent_to_every_client_and_one_without_names_none() {
        let (_home, state) = daemon();
        let approvals = Approvals::default();
        let mut notices = state.announcements();
        let _tool =
            approvals.request_for_session(&state, "tool", "A", "task-1", "run_command".into());
        let _push = approvals.request(&state, "push", "push it".into());
        let tool = notices.try_recv().unwrap().params;
        assert_eq!(tool["session_id"], "A");
        assert_eq!(tool["agent_id"], "task-1");
        let push = notices.try_recv().unwrap().params;
        assert_eq!(push.get("session_id"), None, "a request of no session");
        assert_eq!(push.get("agent_id"), None, "a request of no session");
        let listed: Vec<_> = approvals
            .list()
            .into_iter()
            .map(|a| (a.session_id, a.agent_id))
            .collect();
        assert_eq!(
            listed,
            [
                (Some("A".to_string()), Some("task-1".to_string())),
                (None, None)
            ]
        );
    }

    #[test]
    fn a_withdrawn_request_is_gone_and_every_client_is_told_why() {
        let (_home, state) = daemon();
        let approvals = Approvals::default();
        let (id, mut answer) =
            approvals.request_for_session(&state, "tool", "A", ROOT_AGENT, "run_command".into());
        let mut notices = state.announcements();
        assert!(approvals.withdraw(&state, id, "waited too long"));
        assert!(approvals.list().is_empty());
        assert!(answer.try_recv() != Ok(true), "nothing is approved");
        let notice = notices.try_recv().unwrap();
        assert_eq!(notice.method, APPROVAL_WITHDRAWN);
        assert_eq!(
            notice.params,
            serde_json::json!({"id": id, "reason": "waited too long"})
        );
        // Gone already: nothing more is said, and an answer finds nothing.
        assert!(!approvals.withdraw(&state, id, "again"));
        assert!(notices.try_recv().is_err());
        assert_eq!(approvals.respond_with(id, true, None), Ok(false));
    }

    #[test]
    fn text_is_taken_only_for_a_request_that_has_text() {
        let (_home, state) = daemon();
        let approvals = Approvals::default();
        let _plain = approvals.request(&state, "push", "push it".into());
        assert_eq!(
            approvals.respond_with(1, true, Some("x".into())),
            Err(RespondError::NoText)
        );
        assert_eq!(approvals.list().len(), 1);
        let mut reply = approvals.request_text(&state, "reply", "reply".into(), "draft".into());
        assert_eq!(approvals.list()[1].text.as_deref(), Some("draft"));
        assert_eq!(
            approvals.respond_with(2, true, Some("mine".into())),
            Ok(true)
        );
        assert_eq!(
            reply.try_recv(),
            Ok(Answer {
                approve: true,
                text: Some("mine".into())
            })
        );
    }
}
