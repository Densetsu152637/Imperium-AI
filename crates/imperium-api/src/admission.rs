//! The turn admission gate's vocabulary, so the engine can wait for a permit the way it waits on
//! a [`crate::LoadView`] without depending on the daemon's implementation.
//!
//! A deferrable session (work an MCP server submitted, later schedules and project agents) needs
//! a [`Permit`] before a turn runs. [`TurnGate::enqueue`] registers the turn at once, either
//! refusing it ([`QueueFull`]) or returning an [`Admission`] whose `wait` future resolves to the
//! permit. Dropping that future leaves no ticket behind. Dropping the [`Permit`] frees its place.
//!
//! The user's own (interactive) sessions never pass through the gate; the daemon reports what
//! they hold to the gate's implementation instead.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

/// A queued or running turn's identity inside the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TicketId(pub u64);

impl fmt::Display for TicketId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Where a lane's capacity comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LaneKind {
    /// A model on the local runtime: bounded by its slots, and by what fits in memory together.
    Local,
    /// A model on a remote endpoint: bounded per endpoint.
    Remote,
}

/// The pool of permits a turn draws from, resolved from the session's model when it is queued.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Lane {
    /// Where the lane's capacity comes from.
    pub kind: LaneKind,
    /// The local model id, or the remote endpoint's name.
    pub key: String,
}

impl Lane {
    /// A lane for a model on the local runtime.
    pub fn local(model: impl Into<String>) -> Self {
        Self {
            kind: LaneKind::Local,
            key: model.into(),
        }
    }

    /// A lane for a remote endpoint.
    pub fn remote(endpoint: impl Into<String>) -> Self {
        Self {
            kind: LaneKind::Remote,
            key: endpoint.into(),
        }
    }
}

impl fmt::Display for Lane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            LaneKind::Local => write!(f, "local:{}", self.key),
            LaneKind::Remote => write!(f, "remote:{}", self.key),
        }
    }
}

/// What a local model takes while loaded. `None` from the runtime means unknown, which the gate
/// treats as "one local model at a time".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Placement {
    /// Video memory the model takes while loaded, in bytes.
    pub vram_bytes: u64,
    /// System memory the model takes while loaded, in bytes.
    pub ram_bytes: u64,
}

/// One turn asking for a permit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRequest {
    /// Who the work counts against for fairness and caps (the MCP server's generated id).
    pub origin: String,
    /// The session the turn belongs to.
    pub session_id: String,
    /// The pool of permits the turn draws from.
    pub lane: Lane,
    /// When the message that started the turn was sent. A turn started from a session's inbox
    /// keeps the original time, so a multi-message conversation is not sent to the back each
    /// turn. `None` means now.
    pub enqueued_ms: Option<u64>,
    /// The turn already started and released its permit while it waited for an answer to a
    /// permission request or questions. It goes first, and neither the caps nor the load check
    /// apply to it again.
    pub resuming: bool,
    /// How long the load check holds this turn back. `None` means the gate's default.
    pub max_defer_ms: Option<u64>,
}

impl TurnRequest {
    /// A request that starts now, is not a resumption, and takes the gate's default deferral limit.
    pub fn new(origin: impl Into<String>, session_id: impl Into<String>, lane: Lane) -> Self {
        Self {
            origin: origin.into(),
            session_id: session_id.into(),
            lane,
            enqueued_ms: None,
            resuming: false,
            max_defer_ms: None,
        }
    }

    /// Sets the time the message that started the turn was sent, in milliseconds.
    #[must_use]
    pub fn enqueued_at(mut self, ms: u64) -> Self {
        self.enqueued_ms = Some(ms);
        self
    }

    /// Marks the turn as resuming after it released its permit to wait for an answer.
    #[must_use]
    pub fn resuming(mut self) -> Self {
        self.resuming = true;
        self
    }

    /// Sets how long, in milliseconds, the load check may hold this turn back.
    #[must_use]
    pub fn max_defer_ms(mut self, ms: u64) -> Self {
        self.max_defer_ms = Some(ms);
        self
    }
}

/// Whether a ticket has a permit yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketState {
    /// Waiting for a permit.
    Queued,
    /// Holds a permit.
    Admitted,
}

/// A ticket as the caller sees it when it is queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketInfo {
    /// The ticket's identifier.
    pub ticket: TicketId,
    /// Whether the ticket has a permit yet.
    pub state: TicketState,
    /// 1-based place in the fair order (0 once admitted). The order ignores model affinity, so
    /// it is an estimate.
    pub position: usize,
    /// Tickets before this one in the fair order.
    pub ahead: usize,
    /// Permits held now in the ticket's lane.
    pub running: usize,
    /// Permits the lane has.
    pub capacity: usize,
    /// The lane the ticket draws from, as its `Display` form.
    pub lane: String,
}

/// Why a ticket was refused or cancelled while it waited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmitError {
    /// The ticket was cancelled (or the gate went away) before it got a permit.
    Cancelled,
}

impl fmt::Display for AdmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cancelled before it started")
    }
}

impl std::error::Error for AdmitError {}

/// Which limit refused the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueScope {
    /// The origin's queued and running turns.
    Origin,
    /// Every queued turn.
    Total,
    /// The origin's open sessions.
    Sessions,
}

impl QueueScope {
    /// The scope's name as it appears in messages and error details.
    pub fn label(self) -> &'static str {
        match self {
            QueueScope::Origin => "origin",
            QueueScope::Total => "total",
            QueueScope::Sessions => "sessions",
        }
    }
}

/// A limit was reached; nothing was created. Maps to the `QUEUE_FULL` error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueFull {
    /// Which limit was reached.
    pub scope: QueueScope,
    /// The limit's value.
    pub limit: usize,
    /// Turns queued in the scope when the limit was reached.
    pub queued: usize,
    /// Turns running in the scope when the limit was reached.
    pub running: usize,
    /// A hint for when to try again, from the recent admission rate (1 to 300).
    pub retry_after_s: u64,
}

impl fmt::Display for QueueFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "queue full ({} limit {}: {} queued, {} running); retry in {} s or cancel work",
            self.scope.label(),
            self.limit,
            self.queued,
            self.running,
            self.retry_after_s
        )
    }
}

impl std::error::Error for QueueFull {}

/// What a held permit exposes. The implementation releases the permit when the box drops.
pub trait PermitHold: Send + Sync + fmt::Debug {
    /// The ticket this permit was issued for.
    fn ticket(&self) -> TicketId;
    /// Until when the turn need not pause for the user, if it has a grace.
    fn yield_grace_until_ms(&self) -> Option<u64>;
    /// Lets the turn run through a busy machine until `until_ms` (a person promoted it).
    fn grant_yield_grace(&self, until_ms: u64);
}

/// The right to run one turn. Dropping it frees the place for the next ticket.
#[derive(Debug)]
pub struct Permit {
    hold: Box<dyn PermitHold>,
}

impl Permit {
    /// Wraps the implementation's hold; dropping the permit drops the hold and frees the place.
    pub fn new(hold: Box<dyn PermitHold>) -> Self {
        Self { hold }
    }

    /// The ticket this permit was issued for.
    pub fn ticket(&self) -> TicketId {
        self.hold.ticket()
    }

    /// The end of the turn's `YieldGrace`, set when it was admitted past a busy machine by
    /// `max_defer` or a person's promotion.
    pub fn yield_grace_until_ms(&self) -> Option<u64> {
        self.hold.yield_grace_until_ms()
    }

    /// Whether the turn may skip pausing for the user at `now_ms` (exclusive at the end).
    pub fn in_grace(&self, now_ms: u64) -> bool {
        self.yield_grace_until_ms()
            .is_some_and(|until| now_ms < until)
    }

    /// Lets the turn run through a busy machine until `until_ms` (a person promoted it).
    pub fn grant_yield_grace(&self, until_ms: u64) {
        self.hold.grant_yield_grace(until_ms);
    }
}

/// Resolves to the permit; dropping it before then removes the ticket.
pub type AdmitFuture = Pin<Box<dyn Future<Output = Result<Permit, AdmitError>> + Send>>;

/// A registered ticket.
pub struct Admission {
    /// The ticket as the caller sees it.
    pub info: TicketInfo,
    /// Resolves to the permit once the ticket is admitted.
    pub wait: AdmitFuture,
}

impl fmt::Debug for Admission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Admission")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// The daemon's turn gate, as the engine and RPC layer use it.
pub trait TurnGate: Send + Sync + fmt::Debug {
    /// Registers a turn, or refuses it when a cap is reached.
    fn enqueue(&self, request: TurnRequest) -> Result<Admission, QueueFull>;
    /// Removes the session's queued tickets (one ticket when `ticket` is given); their `wait`
    /// futures resolve to [`AdmitError::Cancelled`]. Running turns are not touched. Returns how
    /// many tickets were removed.
    fn cancel(&self, session_id: &str, ticket: Option<TicketId>) -> usize;
    /// Makes the session's queued tickets eligible at once (load check waived, lane capacity
    /// still applies). Returns how many tickets were promoted.
    fn promote(&self, session_id: &str) -> usize;
}
