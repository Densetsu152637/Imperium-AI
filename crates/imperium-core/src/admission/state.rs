//! The gate's bookkeeping: queued tickets, held permits, open sessions and recent admissions.
//! Everything the caps and the status report need is derived from these maps, so counters cannot
//! drift from the tickets they count.

use std::collections::{BTreeMap, HashMap, VecDeque};

use imperium_api::{Lane, QueueFull, QueueScope, TicketId, TurnRequest};
use tokio::sync::oneshot;

use super::policy::Policy;

/// How far back the admission rate looks.
const RATE_WINDOW_MS: u64 = 60_000;

/// A turn waiting for a permit.
#[derive(Debug)]
pub(super) struct Ticket {
    pub(super) id: TicketId,
    pub(super) origin: String,
    pub(super) session_id: String,
    pub(super) lane: Lane,
    /// The message time: used for ordering only.
    pub(super) enqueued_ms: u64,
    /// When the gate queued this ticket: the `max_defer` and starvation clocks count from here.
    pub(super) queued_ms: u64,
    pub(super) resuming: bool,
    /// A person asked for it to run now: the load check is waived.
    pub(super) promoted: bool,
    pub(super) max_defer_ms: u64,
    /// Fired when the ticket gets a permit. Dropping it (the ticket was cancelled) wakes the
    /// waiter with an error.
    pub(super) wake: Option<oneshot::Sender<()>>,
}

/// A permit in use.
#[derive(Debug)]
pub(super) struct Running {
    pub(super) origin: String,
    pub(super) session_id: String,
    pub(super) lane: Lane,
    /// Set when the turn was let in past a busy machine; see `Permit::in_grace`.
    pub(super) grace_until_ms: Option<u64>,
}

#[derive(Debug, Default)]
pub struct GateState {
    next_id: u64,
    pub(super) queued: BTreeMap<TicketId, Ticket>,
    pub(super) running: HashMap<TicketId, Running>,
    sessions: HashMap<String, usize>,
    /// When recent tickets were admitted, oldest first.
    admissions: VecDeque<u64>,
}

impl GateState {
    pub(super) fn next_ticket(&mut self) -> TicketId {
        self.next_id += 1;
        TicketId(self.next_id)
    }

    pub(super) fn queued_for(&self, origin: &str) -> usize {
        self.queued.values().filter(|t| t.origin == origin).count()
    }

    pub(super) fn running_for(&self, origin: &str) -> usize {
        self.running.values().filter(|r| r.origin == origin).count()
    }

    pub(super) fn running_in(&self, lane: &Lane) -> usize {
        self.running.values().filter(|r| &r.lane == lane).count()
    }

    pub(super) fn sessions_of(&self, origin: &str) -> usize {
        self.sessions.get(origin).copied().unwrap_or(0)
    }

    pub(super) fn sessions_by_origin(&self) -> &HashMap<String, usize> {
        &self.sessions
    }

    pub(super) fn open_session(&mut self, origin: &str) {
        *self.sessions.entry(origin.to_owned()).or_default() += 1;
    }

    pub(super) fn close_session(&mut self, origin: &str) {
        if let Some(count) = self.sessions.get_mut(origin) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.sessions.remove(origin);
            }
        }
    }

    pub(super) fn note_admission(&mut self, now_ms: u64) {
        self.admissions.push_back(now_ms);
        self.prune_admissions(now_ms);
    }

    fn prune_admissions(&mut self, now_ms: u64) {
        while self
            .admissions
            .front()
            .is_some_and(|&at| now_ms.saturating_sub(at) > RATE_WINDOW_MS)
        {
            self.admissions.pop_front();
        }
    }

    /// Seconds to wait before trying again: the queue over the recent admission rate, clamped to
    /// 1-300. With no recent admissions the rate floor of one per minute applies.
    pub(super) fn retry_after_s(&self, now_ms: u64) -> u64 {
        let recent = self
            .admissions
            .iter()
            .filter(|&&at| now_ms.saturating_sub(at) <= RATE_WINDOW_MS)
            .count();
        let rate = (recent as f64 / 60.0).max(1.0 / 60.0);
        let secs = (self.queued.len() as f64 / rate).ceil();
        (secs as u64).clamp(1, 300)
    }

    /// The refusal for a new (not resuming) turn of `origin`, if a cap is reached.
    pub(super) fn check_caps(
        &self,
        policy: &Policy,
        origin: &str,
        now_ms: u64,
    ) -> Result<(), QueueFull> {
        let queued = self.queued_for(origin);
        let running = self.running_for(origin);
        if queued + running >= policy.queue_max_per_origin {
            return Err(QueueFull {
                scope: QueueScope::Origin,
                limit: policy.queue_max_per_origin,
                queued,
                running,
                retry_after_s: self.retry_after_s(now_ms),
            });
        }
        if self.queued.len() >= policy.queue_max_total {
            return Err(QueueFull {
                scope: QueueScope::Total,
                limit: policy.queue_max_total,
                queued: self.queued.len(),
                running: self.running.len(),
                retry_after_s: self.retry_after_s(now_ms),
            });
        }
        Ok(())
    }

    pub(super) fn check_session_cap(
        &self,
        policy: &Policy,
        origin: &str,
        now_ms: u64,
    ) -> Result<(), QueueFull> {
        if self.sessions_of(origin) >= policy.max_open_sessions_per_origin {
            return Err(QueueFull {
                scope: QueueScope::Sessions,
                limit: policy.max_open_sessions_per_origin,
                queued: self.queued_for(origin),
                running: self.running_for(origin),
                retry_after_s: self.retry_after_s(now_ms),
            });
        }
        Ok(())
    }

    pub(super) fn insert(
        &mut self,
        policy: &Policy,
        request: TurnRequest,
        now_ms: u64,
        wake: oneshot::Sender<()>,
    ) -> TicketId {
        let id = self.next_ticket();
        self.queued.insert(
            id,
            Ticket {
                id,
                origin: request.origin,
                session_id: request.session_id,
                lane: request.lane,
                enqueued_ms: request.enqueued_ms.unwrap_or(now_ms),
                queued_ms: now_ms,
                resuming: request.resuming,
                promoted: false,
                max_defer_ms: request.max_defer_ms.unwrap_or(policy.max_defer_ms),
                wake: Some(wake),
            },
        );
        id
    }

    /// Moves a queued ticket to running and wakes its waiter.
    pub(super) fn grant(&mut self, id: TicketId, grace_until_ms: Option<u64>, now_ms: u64) {
        let Some(mut ticket) = self.queued.remove(&id) else {
            return;
        };
        self.running.insert(
            id,
            Running {
                origin: ticket.origin.clone(),
                session_id: ticket.session_id.clone(),
                lane: ticket.lane.clone(),
                grace_until_ms,
            },
        );
        self.note_admission(now_ms);
        if let Some(wake) = ticket.wake.take() {
            // A closed receiver means the waiter was dropped; its `Drop` frees the permit.
            let _ = wake.send(());
        }
    }
}
