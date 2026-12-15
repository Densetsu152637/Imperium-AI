//! The gate's decisions, as pure functions of the gate's state, the policy and what the machine
//! looks like right now ([`Env`]). Nothing here reads a clock or the runtime, so every rule can be
//! tested with fakes.

use std::collections::{HashMap, HashSet};

use imperium_api::{Lane, LaneKind, Load, Placement, TicketId};

use super::state::{GateState, Ticket};

/// The gate's limits and timings. The numbers are estimates until measured on hardware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// Permits for a remote endpoint the machine did not describe.
    pub remote_per_endpoint: usize,
    /// Overrides the derived cap on turns running at once.
    pub max_running: Option<usize>,
    /// The derived cap (the sum of the usable lanes' permits) never exceeds this.
    pub max_running_ceiling: usize,
    /// Queued plus running turns of one origin.
    pub queue_max_per_origin: usize,
    /// Queued turns in all.
    pub queue_max_total: usize,
    /// Open sessions of one origin.
    pub max_open_sessions_per_origin: usize,
    /// How long a busy machine holds a ticket back (decision D2: 15 minutes).
    pub max_defer_ms: u64,
    /// A ticket older than this takes priority over model affinity.
    pub swap_starvation_ms: u64,
    /// How long a turn admitted past a busy machine runs without pausing for the user.
    pub grace_ms: u64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            remote_per_endpoint: 4,
            max_running: None,
            max_running_ceiling: 8,
            queue_max_per_origin: 64,
            queue_max_total: 256,
            max_open_sessions_per_origin: 128,
            max_defer_ms: 900_000,
            swap_starvation_ms: 600_000,
            grace_ms: 120_000,
        }
    }
}

/// What a lane offers right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaneSpec {
    /// Turns that may run at once: the model's slots plus the overlap for turns in tools, or the
    /// endpoint's limit.
    pub permits: usize,
    /// What a local model takes when loaded; `None` when unknown.
    pub placement: Option<Placement>,
}

/// The machine as the gate decides: refreshed by the daemon before every decision.
#[derive(Debug, Clone)]
pub struct Env {
    pub now_ms: u64,
    pub load: Load,
    /// The lanes the machine can describe. A lane missing here gets one permit (local) or
    /// [`Policy::remote_per_endpoint`] (remote).
    pub lanes: HashMap<Lane, LaneSpec>,
    /// Local models the runtime has loaded.
    pub resident: HashSet<Lane>,
    /// The VRAM the local models may take together; `None` when unknown.
    pub vram_budget: Option<u64>,
    /// Permits the user's own sessions hold now, which count against a lane's capacity.
    pub interactive_held: HashMap<Lane, usize>,
    /// Models a user session used within the hold window: they are not evicted for queued work.
    pub interactive_hold: HashSet<Lane>,
}

impl Env {
    pub fn quiet(now_ms: u64) -> Self {
        Self {
            now_ms,
            load: Load::Quiet,
            lanes: HashMap::new(),
            resident: HashSet::new(),
            vram_budget: None,
            interactive_held: HashMap::new(),
            interactive_hold: HashSet::new(),
        }
    }

    /// Permits the lane has.
    pub fn permits(&self, policy: &Policy, lane: &Lane) -> usize {
        self.spec(policy, lane).permits
    }

    fn spec(&self, policy: &Policy, lane: &Lane) -> LaneSpec {
        self.lanes.get(lane).copied().unwrap_or(LaneSpec {
            permits: match lane.kind {
                LaneKind::Local => 1,
                LaneKind::Remote => policy.remote_per_endpoint,
            },
            placement: None,
        })
    }
}

/// Why a queued ticket is not running, as the status report says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitingOn {
    /// The lane or the machine-wide cap is full.
    Capacity,
    /// The user is working or the machine is saturated.
    Load,
    /// Running it would swap out a model that is in use, or it waits for the lane to drain.
    ModelSwap,
    /// A turn that already started, waiting for a place again.
    Resuming,
    /// Its origin already holds more than its fair share of a full lane.
    CallerQuota,
}

impl WaitingOn {
    pub fn label(self) -> &'static str {
        match self {
            WaitingOn::Capacity => "capacity",
            WaitingOn::Load => "load",
            WaitingOn::ModelSwap => "model_swap",
            WaitingOn::Resuming => "resuming",
            WaitingOn::CallerQuota => "caller_quota",
        }
    }
}

/// The ticket to admit next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    pub id: TicketId,
    /// Admitted past a busy machine by `max_defer` or a promotion: the turn gets a `YieldGrace`.
    pub past_load: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    Load,
    Capacity,
    ModelSwap,
}

/// Chooses the next ticket to admit, or `None` when nothing may run now.
///
/// 1. Tickets that already started (resuming) go first, oldest first.
/// 2. Among the rest, a ticket older than `swap_starvation_ms` beats model affinity; otherwise
///    tickets for a lane whose model is resident or in use are preferred (drain before swap).
/// 3. Then the origin holding the fewest permits goes first (ties: the oldest head ticket), and
///    within an origin the oldest message goes first.
pub fn pick(state: &GateState, policy: &Policy, env: &Env) -> Option<Pick> {
    let view = View::new(state, policy, env);
    let eligible: Vec<&Ticket> = state
        .queued
        .values()
        .filter(|t| view.blocker(t).is_none())
        .collect();
    let chosen = view.choose(&eligible)?;
    Some(Pick {
        id: chosen.id,
        past_load: view.past_load(chosen),
    })
}

/// Why each queued ticket is waiting, for the status report.
pub(super) fn explain(
    state: &GateState,
    policy: &Policy,
    env: &Env,
) -> HashMap<TicketId, WaitingOn> {
    let view = View::new(state, policy, env);
    let min_held = state
        .queued
        .values()
        .map(|t| view.held_by(&t.origin))
        .min()
        .unwrap_or(0);
    state
        .queued
        .values()
        .map(|t| {
            let why = match view.blocker(t) {
                Some(Block::Load) => WaitingOn::Load,
                Some(Block::ModelSwap) => WaitingOn::ModelSwap,
                Some(Block::Capacity) | None if t.resuming => WaitingOn::Resuming,
                Some(Block::Capacity) | None if view.held_by(&t.origin) > min_held => {
                    WaitingOn::CallerQuota
                }
                Some(Block::Capacity) | None => WaitingOn::Capacity,
            };
            (t.id, why)
        })
        .collect()
}

/// The queued tickets in the order the gate would serve them if nothing blocked any: resuming
/// first, then by fair share. It ignores model affinity, so it is the basis for a position
/// estimate and not a promise.
pub(super) fn order(state: &GateState) -> Vec<TicketId> {
    let mut held: HashMap<String, usize> = HashMap::new();
    for running in state.running.values() {
        *held.entry(running.origin.clone()).or_default() += 1;
    }
    let mut remaining: Vec<&Ticket> = state.queued.values().collect();
    let mut out = Vec::with_capacity(remaining.len());
    while !remaining.is_empty() {
        let next = oldest(remaining.iter().copied().filter(|t| t.resuming))
            .unwrap_or_else(|| fairest(&remaining, &held));
        *held.entry(next.origin.clone()).or_default() += 1;
        out.push(next.id);
        remaining.retain(|t| t.id != next.id);
    }
    out
}

fn age_key(ticket: &Ticket) -> (u64, TicketId) {
    (ticket.enqueued_ms, ticket.id)
}

fn oldest<'a>(tickets: impl Iterator<Item = &'a Ticket>) -> Option<&'a Ticket> {
    tickets.min_by_key(|t| age_key(t))
}

/// The least-served origin's oldest ticket. `candidates` is not empty.
fn fairest<'a>(candidates: &[&'a Ticket], held: &HashMap<String, usize>) -> &'a Ticket {
    let mut head: HashMap<&str, (u64, TicketId)> = HashMap::new();
    for t in candidates {
        let key = age_key(t);
        head.entry(&t.origin)
            .and_modify(|best| *best = (*best).min(key))
            .or_insert(key);
    }
    candidates
        .iter()
        .copied()
        .min_by_key(|t| {
            (
                held.get(&t.origin).copied().unwrap_or(0),
                head[t.origin.as_str()],
                age_key(t),
            )
        })
        .expect("fairest is called with candidates")
}

struct View<'a> {
    state: &'a GateState,
    policy: &'a Policy,
    env: &'a Env,
    held_by_origin: HashMap<&'a str, usize>,
    /// Local lanes whose model is in use (a permit held by the gate or the user) or protected by
    /// the interactive hold window.
    occupied: HashSet<&'a Lane>,
    max_running: usize,
    /// While a starved ticket waits for a swap, no other local lane takes new tickets.
    drain_for: Option<&'a Lane>,
}

impl<'a> View<'a> {
    fn new(state: &'a GateState, policy: &'a Policy, env: &'a Env) -> Self {
        let mut held_by_origin: HashMap<&str, usize> = HashMap::new();
        let mut occupied: HashSet<&Lane> = HashSet::new();
        let mut lanes: HashSet<&Lane> = HashSet::new();
        for running in state.running.values() {
            *held_by_origin.entry(&running.origin).or_default() += 1;
            lanes.insert(&running.lane);
            if running.lane.kind == LaneKind::Local {
                occupied.insert(&running.lane);
            }
        }
        for ticket in state.queued.values() {
            lanes.insert(&ticket.lane);
        }
        for (lane, &count) in &env.interactive_held {
            if count > 0 && lane.kind == LaneKind::Local {
                occupied.insert(lane);
            }
        }
        for lane in &env.interactive_hold {
            if lane.kind == LaneKind::Local {
                occupied.insert(lane);
            }
        }
        let usable: usize = lanes.iter().map(|l| env.spec(policy, l).permits).sum();
        let max_running = policy
            .max_running
            .unwrap_or_else(|| usable.min(policy.max_running_ceiling));
        let mut view = Self {
            state,
            policy,
            env,
            held_by_origin,
            occupied,
            max_running,
            drain_for: None,
        };
        view.drain_for = view.starved_swap_lane();
        view
    }

    fn held_by(&self, origin: &str) -> usize {
        self.held_by_origin.get(origin).copied().unwrap_or(0)
    }

    fn starved(&self, ticket: &Ticket) -> bool {
        self.env.now_ms.saturating_sub(ticket.queued_ms) >= self.policy.swap_starvation_ms
    }

    /// The load check does not hold this ticket back: it already started, a person promoted it,
    /// or it waited out its `max_defer`.
    fn load_exempt(&self, ticket: &Ticket) -> bool {
        ticket.resuming
            || ticket.promoted
            || self.env.now_ms.saturating_sub(ticket.queued_ms) >= ticket.max_defer_ms
    }

    fn past_load(&self, ticket: &Ticket) -> bool {
        !ticket.resuming
            && (ticket.promoted || (self.env.load != Load::Quiet && self.load_exempt(ticket)))
    }

    fn lane_free(&self, lane: &Lane) -> bool {
        let held_by_user = self.env.interactive_held.get(lane).copied().unwrap_or(0);
        let taken = self.state.running_in(lane) + held_by_user;
        taken < self.env.spec(self.policy, lane).permits
    }

    fn machine_free(&self) -> bool {
        let user: usize = self.env.interactive_held.values().sum();
        self.state.running.len() + user < self.max_running
    }

    /// Whether admitting `lane` swaps nothing that is in use out: it is in use itself, nothing
    /// else is, or everything fits in the budget together.
    fn swap_ok(&self, lane: &Lane) -> bool {
        if lane.kind == LaneKind::Remote || self.occupied.contains(lane) {
            return true;
        }
        if self.occupied.is_empty() {
            return true;
        }
        let Some(budget) = self.env.vram_budget else {
            return false;
        };
        let Some(own) = self.env.spec(self.policy, lane).placement else {
            return false;
        };
        let mut total = own.vram_bytes;
        for other in &self.occupied {
            let Some(placement) = self.env.spec(self.policy, other).placement else {
                return false;
            };
            total = total.saturating_add(placement.vram_bytes);
        }
        total <= budget
    }

    fn base_blocker(&self, ticket: &Ticket) -> Option<Block> {
        if self.env.load != Load::Quiet && !self.load_exempt(ticket) {
            return Some(Block::Load);
        }
        if !self.machine_free() || !self.lane_free(&ticket.lane) {
            return Some(Block::Capacity);
        }
        if !self.swap_ok(&ticket.lane) {
            return Some(Block::ModelSwap);
        }
        None
    }

    fn blocker(&self, ticket: &Ticket) -> Option<Block> {
        if let Some(block) = self.base_blocker(ticket) {
            return Some(block);
        }
        match self.drain_for {
            Some(drain)
                if !ticket.resuming
                    && ticket.lane.kind == LaneKind::Local
                    && &ticket.lane != drain =>
            {
                Some(Block::ModelSwap)
            }
            _ => None,
        }
    }

    /// The lane of the oldest starved ticket that only a model swap holds back. Until it runs,
    /// the other local lanes take no new tickets, so the lane in use drains.
    fn starved_swap_lane(&self) -> Option<&'a Lane> {
        oldest(
            self.state
                .queued
                .values()
                .filter(|t| self.starved(t) && self.base_blocker(t) == Some(Block::ModelSwap)),
        )
        .map(|t| &t.lane)
    }

    fn choose(&self, eligible: &[&'a Ticket]) -> Option<&'a Ticket> {
        if eligible.is_empty() {
            return None;
        }
        if let Some(resuming) = oldest(eligible.iter().copied().filter(|t| t.resuming)) {
            return Some(resuming);
        }
        let starved: Vec<&'a Ticket> = eligible
            .iter()
            .copied()
            .filter(|t| self.starved(t))
            .collect();
        let preferred: Vec<&'a Ticket> = eligible
            .iter()
            .copied()
            .filter(|t| {
                t.lane.kind == LaneKind::Remote
                    || self.occupied.contains(&t.lane)
                    || self.env.resident.contains(&t.lane)
            })
            .collect();
        let candidates = if !starved.is_empty() {
            starved
        } else if !preferred.is_empty() {
            preferred
        } else {
            eligible.to_vec()
        };
        let held: HashMap<String, usize> = self
            .held_by_origin
            .iter()
            .map(|(origin, &count)| ((*origin).to_owned(), count))
            .collect();
        Some(fairest(&candidates, &held))
    }
}
