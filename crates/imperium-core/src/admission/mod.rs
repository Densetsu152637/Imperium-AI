//! The turn admission gate: bounded, fair, hardware-aware admission for deferrable sessions
//! (work an MCP server submitted). See `docs/plans/mcp-scheduling.md`.
//!
//! A turn registers a ticket with [`Gate::enqueue`] and waits on the returned future for a
//! [`Permit`]. Which ticket runs next is the pure [`policy::pick`]: tickets that already started
//! first, then the origin holding the fewest permits, oldest message first, with lanes kept to
//! one model at a time unless the models fit together. The gate decides again whenever a permit
//! frees, a ticket arrives or leaves, or the daemon calls [`Gate::tick`] (load changed, or time
//! passed: the `max_defer` and starvation timers have no event of their own).
//!
//! This module only decides; it starts nothing and reads no runtime. The daemon supplies what the
//! machine looks like through [`Machine`].

pub mod policy;
mod state;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{SystemTime, UNIX_EPOCH};

use imperium_api::{
    Admission, AdmitError, Lane, Load, Permit, PermitHold, QueueFull, TicketId, TicketInfo,
    TicketState, TurnGate, TurnRequest,
};
use tokio::sync::oneshot;

pub use policy::{Env, LaneSpec, Pick, Policy, WaitingOn, pick};
pub use state::GateState;

/// Milliseconds since the Unix epoch; tests supply their own.
pub trait Clock: Send + Sync + std::fmt::Debug {
    fn now_ms(&self) -> u64;
}

/// The wall clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }
}

/// What the machine looks like. The daemon implements it from the load view, the local runtime's
/// slots and placements and the user's sessions; tests supply a fake.
pub trait Machine: Send + Sync + std::fmt::Debug {
    /// Must not block or take daemon locks: the gate calls it outside its own lock, but permit
    /// drops call it from arbitrary contexts.
    fn env(&self, now_ms: u64) -> Env;
}

#[derive(Debug)]
struct Inner {
    state: Mutex<GateState>,
    policy: Policy,
    machine: Arc<dyn Machine>,
    clock: Arc<dyn Clock>,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Admits tickets until none may run.
    fn dispatch(&self, state: &mut GateState, env: &Env) {
        while let Some(next) = pick(state, &self.policy, env) {
            let grace = next
                .past_load
                .then(|| env.now_ms.saturating_add(self.policy.grace_ms));
            state.grant(next.id, grace, env.now_ms);
        }
    }

    fn tick(&self) {
        let now = self.clock.now_ms();
        let env = self.machine.env(now);
        let mut state = self.lock();
        self.dispatch(&mut state, &env);
    }

    fn release(&self, id: TicketId) {
        let now = self.clock.now_ms();
        let env = self.machine.env(now);
        let mut state = self.lock();
        state.running.remove(&id);
        self.dispatch(&mut state, &env);
    }

    /// The waiter went away before it took its permit: forget the ticket, or free the permit it
    /// was just given.
    fn abandon(&self, id: TicketId) {
        let now = self.clock.now_ms();
        let env = self.machine.env(now);
        let mut state = self.lock();
        let was_queued = state.queued.remove(&id).is_some();
        let was_running = state.running.remove(&id).is_some();
        if was_queued || was_running {
            self.dispatch(&mut state, &env);
        }
    }
}

/// The gate. Cheap to clone; clones share one queue.
#[derive(Debug, Clone)]
pub struct Gate {
    inner: Arc<Inner>,
}

impl Gate {
    pub fn new(policy: Policy, machine: Arc<dyn Machine>, clock: Arc<dyn Clock>) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(GateState::default()),
                policy,
                machine,
                clock,
            }),
        }
    }

    pub fn policy(&self) -> &Policy {
        &self.inner.policy
    }

    /// Decides again. Call it when the load or the machine changed, and now and then so the
    /// `max_defer` and starvation timers fire.
    pub fn tick(&self) {
        self.inner.tick();
    }

    /// Counts an open session of `origin`, or refuses it past the per-origin session cap.
    /// Pair it with [`Gate::close_session`] when the session is archived.
    pub fn open_session(&self, origin: &str) -> Result<(), QueueFull> {
        let now = self.inner.clock.now_ms();
        let mut state = self.inner.lock();
        state.check_session_cap(&self.inner.policy, origin, now)?;
        state.open_session(origin);
        Ok(())
    }

    pub fn close_session(&self, origin: &str) {
        self.inner.lock().close_session(origin);
    }

    /// Re-counts a session found at startup without refusing it (it already exists).
    pub fn restore_session(&self, origin: &str) {
        self.inner.lock().open_session(origin);
    }

    /// Gives the session's running turns a `YieldGrace` of the policy's length (a person asked
    /// for it to run now). Returns how many turns it reached.
    pub fn grant_grace(&self, session_id: &str) -> usize {
        let now = self.inner.clock.now_ms();
        let until = now.saturating_add(self.inner.policy.grace_ms);
        let mut state = self.inner.lock();
        let mut reached = 0;
        for running in state
            .running
            .values_mut()
            .filter(|r| r.session_id == session_id)
        {
            running.grace_until_ms = Some(until);
            reached += 1;
        }
        reached
    }

    /// The gate's state for the status report.
    pub fn snapshot(&self) -> Snapshot {
        let now = self.inner.clock.now_ms();
        let env = self.inner.machine.env(now);
        let state = self.inner.lock();
        let policy = &self.inner.policy;
        let why = policy::explain(&state, policy, &env);
        let order = policy::order(&state);

        let mut lanes: BTreeMap<Lane, LaneStatus> = BTreeMap::new();
        let permits_of = |lane: &Lane| env.permits(policy, lane);
        for running in state.running.values() {
            lanes
                .entry(running.lane.clone())
                .or_insert_with(|| LaneStatus::new(&running.lane, permits_of(&running.lane)))
                .running += 1;
        }
        for ticket in state.queued.values() {
            lanes
                .entry(ticket.lane.clone())
                .or_insert_with(|| LaneStatus::new(&ticket.lane, permits_of(&ticket.lane)))
                .queued += 1;
        }

        let mut origins: BTreeMap<String, OriginStatus> = BTreeMap::new();
        for running in state.running.values() {
            origins.entry(running.origin.clone()).or_default().running += 1;
        }
        for ticket in state.queued.values() {
            origins.entry(ticket.origin.clone()).or_default().queued += 1;
        }
        for (origin, &sessions) in state.sessions_by_origin() {
            origins.entry(origin.clone()).or_default().sessions = sessions;
        }

        let mut tickets = Vec::with_capacity(state.queued.len() + state.running.len());
        for (index, id) in order.iter().enumerate() {
            let Some(ticket) = state.queued.get(id) else {
                continue;
            };
            tickets.push(TicketStatus {
                ticket: *id,
                session_id: ticket.session_id.clone(),
                origin: ticket.origin.clone(),
                lane: ticket.lane.clone(),
                state: TicketState::Queued,
                position: index + 1,
                enqueued_ms: ticket.enqueued_ms,
                waiting_on: why.get(id).copied(),
            });
        }
        let mut running_ids: Vec<_> = state.running.keys().copied().collect();
        running_ids.sort();
        for id in running_ids {
            let running = &state.running[&id];
            tickets.push(TicketStatus {
                ticket: id,
                session_id: running.session_id.clone(),
                origin: running.origin.clone(),
                lane: running.lane.clone(),
                state: TicketState::Admitted,
                position: 0,
                enqueued_ms: 0,
                waiting_on: None,
            });
        }

        Snapshot {
            load: env.load,
            queued_total: state.queued.len(),
            running_total: state.running.len(),
            lanes: lanes.into_values().collect(),
            origins: origins
                .into_iter()
                .map(|(origin, mut status)| {
                    status.origin = origin;
                    status
                })
                .collect(),
            tickets,
        }
    }
}

impl TurnGate for Gate {
    fn enqueue(&self, request: TurnRequest) -> Result<Admission, QueueFull> {
        let inner = &self.inner;
        let now = inner.clock.now_ms();
        let env = inner.machine.env(now);
        let lane = request.lane.clone();
        let (wake, woken) = oneshot::channel();
        let mut state = inner.lock();
        if !request.resuming {
            state.check_caps(&inner.policy, &request.origin, now)?;
        }
        let id = state.insert(&inner.policy, request, now, wake);
        inner.dispatch(&mut state, &env);

        let admitted = state.running.contains_key(&id);
        let (position, ahead) = if admitted {
            (0, 0)
        } else {
            let position = policy::order(&state)
                .iter()
                .position(|t| *t == id)
                .map_or(0, |index| index + 1);
            (position, position.saturating_sub(1))
        };
        let info = TicketInfo {
            ticket: id,
            state: if admitted {
                TicketState::Admitted
            } else {
                TicketState::Queued
            },
            position,
            ahead,
            running: state.running_in(&lane),
            capacity: env.permits(&inner.policy, &lane),
            lane: lane.to_string(),
        };
        drop(state);
        Ok(Admission {
            info,
            wait: Box::pin(Wait {
                woken,
                inner: Arc::clone(&self.inner),
                id,
                finished: false,
            }),
        })
    }

    fn cancel(&self, session_id: &str, ticket: Option<TicketId>) -> usize {
        let inner = &self.inner;
        // Read the machine before taking the gate lock: it may take daemon locks.
        let env = inner.machine.env(inner.clock.now_ms());
        let mut state = inner.lock();
        let doomed: Vec<TicketId> = state
            .queued
            .values()
            .filter(|t| t.session_id == session_id && ticket.is_none_or(|id| id == t.id))
            .map(|t| t.id)
            .collect();
        for id in &doomed {
            // Dropping the ticket drops its sender, which wakes the waiter with `Cancelled`.
            state.queued.remove(id);
        }
        if !doomed.is_empty() {
            // A removed ticket may have been the one a drain or a fair turn waited behind.
            inner.dispatch(&mut state, &env);
        }
        doomed.len()
    }

    fn promote(&self, session_id: &str) -> usize {
        let inner = &self.inner;
        let env = inner.machine.env(inner.clock.now_ms());
        let mut state = inner.lock();
        let mut promoted = 0;
        for ticket in state
            .queued
            .values_mut()
            .filter(|t| t.session_id == session_id)
        {
            ticket.promoted = true;
            promoted += 1;
        }
        if promoted > 0 {
            inner.dispatch(&mut state, &env);
        }
        promoted
    }
}

/// The future behind [`Admission::wait`]. Dropping it removes the ticket.
struct Wait {
    woken: oneshot::Receiver<()>,
    inner: Arc<Inner>,
    id: TicketId,
    finished: bool,
}

impl Future for Wait {
    type Output = Result<Permit, AdmitError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match Pin::new(&mut self.woken).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(())) => {
                self.finished = true;
                let hold = Hold {
                    inner: Arc::clone(&self.inner),
                    id: self.id,
                };
                Poll::Ready(Ok(Permit::new(Box::new(hold))))
            }
            Poll::Ready(Err(_)) => {
                self.finished = true;
                Poll::Ready(Err(AdmitError::Cancelled))
            }
        }
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        if !self.finished {
            self.inner.abandon(self.id);
        }
    }
}

/// A permit in use; dropping it frees the place and lets the next ticket in.
#[derive(Debug)]
struct Hold {
    inner: Arc<Inner>,
    id: TicketId,
}

impl PermitHold for Hold {
    fn ticket(&self) -> TicketId {
        self.id
    }

    fn yield_grace_until_ms(&self) -> Option<u64> {
        self.inner.lock().running.get(&self.id)?.grace_until_ms
    }

    fn grant_yield_grace(&self, until_ms: u64) {
        if let Some(running) = self.inner.lock().running.get_mut(&self.id) {
            running.grace_until_ms = Some(until_ms);
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.inner.release(self.id);
    }
}

/// One lane in the status report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneStatus {
    pub lane: Lane,
    pub permits: usize,
    pub running: usize,
    pub queued: usize,
}

impl LaneStatus {
    fn new(lane: &Lane, permits: usize) -> Self {
        Self {
            lane: lane.clone(),
            permits,
            running: 0,
            queued: 0,
        }
    }
}

/// One origin in the status report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OriginStatus {
    pub origin: String,
    pub running: usize,
    pub queued: usize,
    pub sessions: usize,
}

/// One ticket in the status report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketStatus {
    pub ticket: TicketId,
    pub session_id: String,
    pub origin: String,
    pub lane: Lane,
    pub state: TicketState,
    /// 1-based place in the fair order; 0 for a running turn.
    pub position: usize,
    pub enqueued_ms: u64,
    pub waiting_on: Option<WaitingOn>,
}

/// The gate as `admission.status` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub load: Load,
    pub queued_total: usize,
    pub running_total: usize,
    pub lanes: Vec<LaneStatus>,
    pub origins: Vec<OriginStatus>,
    pub tickets: Vec<TicketStatus>,
}
