//! Behavior tests of the gate against a fake machine and a manual clock.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::FutureExt;
use imperium_api::{
    Admission, AdmitError, AdmitFuture, Lane, Load, Permit, Placement, QueueScope, TicketId,
    TicketState, TurnGate, TurnRequest,
};

use super::{Clock, Env, Gate, LaneSpec, Machine, Policy, WaitingOn};

const GB: u64 = 1 << 30;

#[derive(Debug, Default)]
struct ManualClock(AtomicU64);

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Debug)]
struct FakeMachine(Mutex<Env>);

impl Machine for FakeMachine {
    fn env(&self, now_ms: u64) -> Env {
        let mut env = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        env.now_ms = now_ms;
        env
    }
}

struct Rig {
    gate: Gate,
    machine: Arc<FakeMachine>,
    clock: Arc<ManualClock>,
}

impl Rig {
    fn new() -> Self {
        Self::with(Policy::default())
    }

    fn with(policy: Policy) -> Self {
        let machine = Arc::new(FakeMachine(Mutex::new(Env::quiet(0))));
        let clock = Arc::new(ManualClock::default());
        let gate = Gate::new(policy, machine.clone(), clock.clone());
        Self {
            gate,
            machine,
            clock,
        }
    }

    fn env(&self, edit: impl FnOnce(&mut Env)) {
        edit(
            &mut self
                .machine
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        self.gate.tick();
    }

    fn lane(&self, lane: &Lane, permits: usize) {
        self.env(|env| {
            env.lanes.insert(
                lane.clone(),
                LaneSpec {
                    permits,
                    placement: None,
                },
            );
        });
    }

    fn advance(&self, ms: u64) {
        self.clock.0.fetch_add(ms, Ordering::SeqCst);
        self.gate.tick();
    }

    fn now(&self) -> u64 {
        self.clock.now_ms()
    }

    fn submit(&self, origin: &str, session: &str, lane: &Lane) -> Waiter {
        self.submit_request(TurnRequest::new(origin, session, lane.clone()))
    }

    fn submit_request(&self, request: TurnRequest) -> Waiter {
        let admission = self.gate.enqueue(request).expect("not refused");
        Waiter::new(admission)
    }

    fn queued(&self) -> usize {
        self.gate.snapshot().queued_total
    }

    fn running(&self) -> usize {
        self.gate.snapshot().running_total
    }
}

/// A ticket's waiter, polled by hand.
struct Waiter {
    ticket: TicketId,
    wait: Option<AdmitFuture>,
    permit: Option<Permit>,
    outcome: Option<AdmitError>,
    ran: bool,
}

impl Waiter {
    fn new(admission: Admission) -> Self {
        Self {
            ticket: admission.info.ticket,
            wait: Some(admission.wait),
            permit: None,
            outcome: None,
            ran: false,
        }
    }

    fn poll(&mut self) {
        if let Some(wait) = self.wait.as_mut() {
            match wait.now_or_never() {
                Some(Ok(permit)) => {
                    self.permit = Some(permit);
                    self.ran = true;
                    self.wait = None;
                }
                Some(Err(error)) => {
                    self.outcome = Some(error);
                    self.wait = None;
                }
                None => {}
            }
        }
    }

    fn runs(&mut self) -> bool {
        self.poll();
        self.ran
    }

    fn cancelled(&mut self) -> bool {
        self.poll();
        self.outcome == Some(AdmitError::Cancelled)
    }

    fn finish(&mut self) {
        self.permit = None;
    }
}

fn model(name: &str) -> Lane {
    Lane::local(name)
}

fn ids(waiters: &mut [Waiter]) -> Vec<bool> {
    waiters.iter_mut().map(Waiter::runs).collect()
}

#[test]
fn a_lane_admits_at_most_its_permits_and_frees_places_in_fifo_order() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 3);
    let mut turns: Vec<Waiter> = (0..5)
        .map(|n| rig.submit("a", &format!("s{n}"), &lane))
        .collect();
    assert_eq!(ids(&mut turns), [true, true, true, false, false]);
    assert_eq!((rig.running(), rig.queued()), (3, 2));

    turns[0].finish();
    assert_eq!(
        ids(&mut turns),
        [true, true, true, true, false],
        "the 4th goes next"
    );
    turns[1].finish();
    assert_eq!(ids(&mut turns), [true, true, true, true, true]);
}

#[test]
fn lanes_do_not_borrow_from_each_other_and_the_machine_wide_cap_applies() {
    let rig = Rig::new();
    let local = model("m");
    let remote = Lane::remote("cloud");
    rig.lane(&local, 1);
    let mut first = rig.submit("a", "s1", &local);
    let mut second = rig.submit("a", "s2", &local);
    // Remote endpoint nobody described: the policy's default of four permits.
    let mut cloud: Vec<Waiter> = (0..5)
        .map(|n| rig.submit("a", &format!("c{n}"), &remote))
        .collect();
    assert!(first.runs());
    assert!(!second.runs(), "the local lane is full");
    assert_eq!(ids(&mut cloud), [true, true, true, true, false]);

    let capped = Rig::with(Policy {
        max_running: Some(2),
        ..Policy::default()
    });
    capped.lane(&local, 3);
    let mut turns: Vec<Waiter> = (0..3)
        .map(|n| capped.submit("a", &format!("s{n}"), &local))
        .collect();
    assert_eq!(
        ids(&mut turns),
        [true, true, false],
        "max_running caps below the lane"
    );

    let derived = Rig::with(Policy {
        max_running_ceiling: 2,
        ..Policy::default()
    });
    derived.lane(&local, 3);
    let mut turns: Vec<Waiter> = (0..3)
        .map(|n| derived.submit("a", &format!("s{n}"), &local))
        .collect();
    assert_eq!(
        ids(&mut turns),
        [true, true, false],
        "the derived cap is clamped to the ceiling"
    );
}

#[test]
fn one_caller_alone_gets_every_permit() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 3);
    let mut turns: Vec<Waiter> = (0..3)
        .map(|n| rig.submit("only", &format!("s{n}"), &lane))
        .collect();
    assert_eq!(ids(&mut turns), [true, true, true]);
    assert_eq!(rig.gate.snapshot().origins[0].running, 3);
}

#[test]
fn permits_go_to_the_least_served_origin_first() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 0);
    let mut a: Vec<Waiter> = (0..3)
        .map(|n| rig.submit("a", &format!("a{n}"), &lane))
        .collect();
    rig.advance(1);
    let mut b: Vec<Waiter> = (0..3)
        .map(|n| rig.submit("b", &format!("b{n}"), &lane))
        .collect();

    // Two places open at once: a's oldest ticket, then b's (a holds one by then).
    rig.lane(&lane, 2);
    assert_eq!(ids(&mut a), [true, false, false]);
    assert_eq!(ids(&mut b), [true, false, false]);

    // A place frees: a and b hold one each, so the older head (a) goes, then b catches up.
    a[0].finish();
    rig.lane(&lane, 2);
    assert_eq!(ids(&mut a), [true, true, false]);
    assert_eq!(ids(&mut b), [true, false, false]);
    b[0].finish();
    assert_eq!(
        ids(&mut b),
        [true, true, false],
        "b held fewer, so b's turn comes"
    );
}

#[test]
fn an_origin_holding_a_permit_waits_behind_one_holding_none_even_if_older() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 2);
    let mut a_running = rig.submit("a", "a1", &lane);
    let mut a_also = rig.submit("a", "a0", &lane);
    assert!(a_running.runs() && a_also.runs());
    rig.advance(1);
    let mut a_next = rig.submit("a", "a2", &lane);
    rig.advance(1);
    let mut b_first = rig.submit("b", "b1", &lane);
    a_running.finish();
    assert!(b_first.runs(), "a still holds one permit and b none");
    assert!(!a_next.runs());
}

#[test]
fn an_origin_serves_its_own_tickets_in_message_order() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 0);
    rig.advance(10);
    let mut newer = rig.submit("a", "s-new", &lane);
    // A follow-up message of an older conversation keeps the time of the message.
    let mut older = rig.submit_request(TurnRequest::new("a", "s-old", lane.clone()).enqueued_at(3));
    rig.lane(&lane, 1);
    assert!(older.runs());
    assert!(!newer.runs());
}

#[test]
fn a_busy_or_saturated_machine_holds_new_tickets_back() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 2);
    for load in [Load::Busy, Load::Saturated] {
        rig.env(|env| env.load = load);
        let mut turn = rig.submit("a", "s1", &lane);
        assert!(!turn.runs(), "{load:?} blocks admission");
        let status = rig.gate.snapshot();
        assert_eq!(status.tickets[0].waiting_on, Some(WaitingOn::Load));
        rig.env(|env| env.load = Load::Quiet);
        assert!(turn.runs(), "the machine went quiet");
        turn.finish();
    }
}

#[test]
fn the_users_turns_hold_lane_capacity_and_deferrable_work_ranks_below_them() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 2);
    rig.env(|env| {
        env.interactive_held.insert(lane.clone(), 2);
    });
    let mut turn = rig.submit("a", "s1", &lane);
    assert!(!turn.runs(), "the user's turns fill the lane");
    assert_eq!(
        rig.gate.snapshot().tickets[0].waiting_on,
        Some(WaitingOn::Capacity)
    );
    rig.env(|env| {
        env.interactive_held.insert(lane.clone(), 1);
    });
    assert!(turn.runs(), "a place opened when one user turn finished");
}

#[test]
fn max_defer_admits_through_a_busy_machine_with_a_grace_that_expires() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 2);
    rig.env(|env| env.load = Load::Busy);
    let mut turn = rig.submit("a", "s1", &lane);
    rig.advance(899_999);
    assert!(!turn.runs(), "one millisecond short of max_defer");
    rig.advance(1);
    assert!(turn.runs(), "max_defer elapsed");

    let permit = turn.permit.as_ref().expect("admitted");
    let until = rig.now() + 120_000;
    assert_eq!(permit.yield_grace_until_ms(), Some(until));
    assert!(permit.in_grace(rig.now()));
    assert!(permit.in_grace(until - 1));
    assert!(!permit.in_grace(until), "the grace ends at its deadline");
    assert!(!permit.in_grace(until + 1));
}

#[test]
fn a_ticket_can_carry_its_own_max_defer() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 2);
    rig.env(|env| env.load = Load::Busy);
    let mut quick =
        rig.submit_request(TurnRequest::new("a", "s1", lane.clone()).max_defer_ms(1_000));
    let mut slow = rig.submit("a", "s2", &lane);
    rig.advance(1_000);
    assert!(quick.runs());
    assert!(!slow.runs());
}

#[test]
fn a_turn_admitted_on_a_quiet_machine_has_no_grace() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 1);
    let mut turn = rig.submit("a", "s1", &lane);
    assert!(turn.runs());
    assert_eq!(turn.permit.as_ref().unwrap().yield_grace_until_ms(), None);
}

#[test]
fn a_promotion_skips_the_load_check_but_not_lane_capacity() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 1);
    rig.env(|env| env.load = Load::Busy);
    let mut a = rig.submit("a", "s1", &lane);
    let mut b = rig.submit("b", "s2", &lane);
    assert_eq!(rig.gate.promote("s1"), 1);
    assert!(a.runs());
    assert!(a.permit.as_ref().unwrap().in_grace(rig.now()));
    assert_eq!(rig.gate.promote("s2"), 1);
    assert!(!b.runs(), "the lane is full");
    a.finish();
    assert!(b.runs());
}

#[test]
fn an_old_message_time_does_not_shorten_the_queue_clocks() {
    // Defer: an old message time still yields to a busy machine until it has waited in the gate.
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 2);
    rig.advance(1_000_000);
    rig.env(|env| env.load = Load::Busy);
    let mut old = rig.submit_request(TurnRequest::new("a", "s1", lane.clone()).enqueued_at(1));
    assert!(
        !old.runs(),
        "queued now, so it still yields to a busy machine"
    );
    rig.advance(899_999);
    assert!(!old.runs());
    rig.advance(1);
    assert!(old.runs(), "max_defer counts from when the gate queued it");

    // Starvation: an old message time does not make a swap-blocked ticket starved on arrival.
    let rig = Rig::new();
    let (x, y) = (model("x"), model("y"));
    rig.lane(&x, 2);
    rig.lane(&y, 1);
    rig.advance(1_000_000);
    let mut x1 = rig.submit("a", "x1", &x);
    assert!(x1.runs());
    let mut y1 = rig.submit_request(TurnRequest::new("a", "y1", y.clone()).enqueued_at(1));
    assert!(!y1.runs());
    let mut x2 = rig.submit("a", "x2", &x);
    assert!(x2.runs(), "y1 is not starved yet, so x keeps taking work");
    x2.finish();
    rig.advance(600_000);
    let mut x3 = rig.submit("a", "x3", &x);
    assert!(!x3.runs(), "after 600 s in the queue y1 drains x");
}

#[test]
fn a_promotion_under_a_quiet_machine_still_gets_a_grace() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 1);
    let mut a = rig.submit("a", "s1", &lane);
    let mut b = rig.submit("a", "s2", &lane);
    assert!(a.runs());
    assert_eq!(rig.gate.promote("s2"), 1);
    assert!(!b.runs(), "the lane is full");
    a.finish();
    assert!(b.runs());
    assert!(b.permit.as_ref().unwrap().yield_grace_until_ms().is_some());
}

#[test]
fn a_running_turn_can_be_given_a_grace_by_session() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 1);
    let mut turn = rig.submit("a", "s1", &lane);
    assert!(turn.runs());
    assert_eq!(rig.gate.grant_grace("other"), 0);
    assert_eq!(rig.gate.grant_grace("s1"), 1);
    let permit = turn.permit.as_ref().unwrap();
    assert!(permit.in_grace(rig.now() + 119_999));
    assert!(!permit.in_grace(rig.now() + 120_000));
}

#[test]
fn resuming_turns_go_first_and_ignore_the_load_check_and_the_caps() {
    let rig = Rig::with(Policy {
        queue_max_per_origin: 2,
        ..Policy::default()
    });
    let lane = model("m");
    rig.lane(&lane, 1);
    let mut holder = rig.submit("a", "s0", &lane);
    assert!(holder.runs());
    rig.advance(1);
    let mut fresh = rig.submit("b", "s1", &lane);
    rig.advance(1);
    // The origin has one running and one queued turn: at its cap of two.
    let mut resumed = rig.submit_request(TurnRequest::new("a", "s2", lane.clone()).resuming());
    assert!(
        rig.gate
            .enqueue(TurnRequest::new("a", "s4", lane.clone()))
            .is_err()
    );
    let mut resumed_again =
        rig.submit_request(TurnRequest::new("a", "s5", lane.clone()).resuming());

    rig.env(|env| env.load = Load::Saturated);
    holder.finish();
    assert!(
        resumed.runs(),
        "resuming goes before older fair-share tickets"
    );
    assert!(!fresh.runs());
    resumed.finish();
    assert!(
        resumed_again.runs(),
        "resuming turns run even though the machine is saturated"
    );
}

#[test]
fn drain_before_swap_keeps_to_the_model_in_use() {
    let rig = Rig::new();
    let (x, y) = (model("x"), model("y"));
    rig.lane(&x, 1);
    rig.lane(&y, 1);
    rig.env(|env| {
        env.resident.insert(x.clone());
    });
    let mut x1 = rig.submit("a", "x1", &x);
    assert!(x1.runs());
    rig.advance(1);
    let mut y1 = rig.submit("a", "y1", &y);
    rig.advance(1);
    let mut x2 = rig.submit("a", "x2", &x);
    assert!(!y1.runs());
    assert!(!x2.runs());
    assert_eq!(
        rig.gate
            .snapshot()
            .tickets
            .iter()
            .find(|t| t.ticket == y1.ticket)
            .unwrap()
            .waiting_on,
        Some(WaitingOn::ModelSwap)
    );

    // y1 is older, but x is resident: the queue is batched by model.
    x1.finish();
    assert!(x2.runs());
    assert!(!y1.runs());
    x2.finish();
    assert!(y1.runs(), "the lane drained, so the swap is allowed");
}

#[test]
fn models_that_fit_together_run_together_and_unknown_sizes_mean_one_at_a_time() {
    let (x, y) = (model("x"), model("y"));
    let sized = |vram_gb: u64| LaneSpec {
        permits: 1,
        placement: Some(Placement {
            vram_bytes: vram_gb * GB,
            ram_bytes: 0,
        }),
    };

    let fits = Rig::new();
    fits.env(|env| {
        env.vram_budget = Some(10 * GB);
        env.lanes.insert(x.clone(), sized(4));
        env.lanes.insert(y.clone(), sized(4));
    });
    let mut a = fits.submit("a", "s1", &x);
    let mut b = fits.submit("a", "s2", &y);
    assert!(a.runs() && b.runs(), "4 GB + 4 GB fit in 10 GB");

    let tight = Rig::new();
    tight.env(|env| {
        env.vram_budget = Some(6 * GB);
        env.lanes.insert(x.clone(), sized(4));
        env.lanes.insert(y.clone(), sized(4));
    });
    let mut a = tight.submit("a", "s1", &x);
    let mut b = tight.submit("a", "s2", &y);
    assert!(a.runs());
    assert!(!b.runs(), "8 GB do not fit in 6 GB");
    a.finish();
    assert!(b.runs());

    let unknown = Rig::new();
    unknown.env(|env| env.vram_budget = Some(100 * GB));
    unknown.lane(&x, 1);
    unknown.lane(&y, 1);
    let mut a = unknown.submit("a", "s1", &x);
    let mut b = unknown.submit("a", "s2", &y);
    assert!(a.runs());
    assert!(
        !b.runs(),
        "without placements the gate runs one model at a time"
    );
}

#[test]
fn a_model_the_user_used_recently_is_not_swapped_out_for_queued_work() {
    let rig = Rig::new();
    let (x, y) = (model("x"), model("y"));
    rig.lane(&x, 1);
    rig.lane(&y, 1);
    rig.env(|env| {
        env.interactive_hold.insert(y.clone());
    });
    let mut turn = rig.submit("a", "s1", &x);
    assert!(
        !turn.runs(),
        "y was in use by the user within the hold window"
    );
    rig.env(|env| env.interactive_hold.clear());
    assert!(turn.runs());
}

#[test]
fn a_starved_ticket_makes_the_busy_model_drain() {
    let rig = Rig::new();
    let (x, y) = (model("x"), model("y"));
    rig.lane(&x, 2);
    rig.lane(&y, 1);
    let mut x1 = rig.submit("a", "x1", &x);
    let mut y1 = rig.submit("a", "y1", &y);
    assert!(x1.runs());
    assert!(!y1.runs());

    // Before the starvation limit new work for the busy model still goes in.
    rig.advance(599_999);
    let mut x2 = rig.submit("a", "x2", &x);
    assert!(x2.runs());
    x2.finish();

    // After it, the busy model takes no new tickets until y1 got its turn.
    rig.advance(1);
    let mut x3 = rig.submit("a", "x3", &x);
    assert!(!x3.runs(), "x drains so y1 can run");
    x1.finish();
    assert!(y1.runs());
    assert!(!x3.runs(), "y holds the GPU now");
    y1.finish();
    assert!(x3.runs());
}

#[test]
fn the_per_origin_queue_cap_counts_queued_and_running_turns() {
    let rig = Rig::with(Policy {
        queue_max_per_origin: 3,
        ..Policy::default()
    });
    let lane = model("m");
    rig.lane(&lane, 1);
    let _running = rig.submit("a", "s0", &lane);
    let _q1 = rig.submit("a", "s1", &lane);
    let _q2 = rig.submit("a", "s2", &lane);
    let full = rig
        .gate
        .enqueue(TurnRequest::new("a", "s3", lane.clone()))
        .unwrap_err();
    assert_eq!(full.scope, QueueScope::Origin);
    assert_eq!((full.limit, full.queued, full.running), (3, 2, 1));
    assert!(full.retry_after_s >= 1);
    let _kept = rig
        .gate
        .enqueue(TurnRequest::new("b", "s4", lane.clone()))
        .expect("other origins are not affected");
    assert_eq!(rig.queued(), 3, "the refused turn left nothing behind");
}

#[test]
fn the_total_queue_cap_applies_across_origins() {
    let rig = Rig::with(Policy {
        queue_max_total: 4,
        ..Policy::default()
    });
    let lane = model("m");
    rig.lane(&lane, 0);
    let mut kept = Vec::new();
    for (origin, n) in [("a", 2), ("b", 2)] {
        for i in 0..n {
            kept.push(rig.submit(origin, &format!("{origin}{i}"), &lane));
        }
    }
    let full = rig
        .gate
        .enqueue(TurnRequest::new("c", "c0", lane.clone()))
        .unwrap_err();
    assert_eq!(full.scope, QueueScope::Total);
    assert_eq!((full.limit, full.queued), (4, 4));
}

#[test]
fn the_session_cap_refuses_the_next_open_session_until_one_closes() {
    let rig = Rig::with(Policy {
        max_open_sessions_per_origin: 2,
        ..Policy::default()
    });
    rig.gate.open_session("a").unwrap();
    rig.gate.open_session("a").unwrap();
    let full = rig.gate.open_session("a").unwrap_err();
    assert_eq!((full.scope, full.limit), (QueueScope::Sessions, 2));
    rig.gate.open_session("b").expect("another origin");
    rig.gate.close_session("a");
    rig.gate.open_session("a").expect("a place opened");
    assert_eq!(
        rig.gate
            .snapshot()
            .origins
            .iter()
            .find(|o| o.origin == "a")
            .unwrap()
            .sessions,
        2
    );
}

#[test]
fn retry_after_follows_the_recent_admission_rate_and_is_clamped() {
    let rig = Rig::with(Policy {
        queue_max_per_origin: 20,
        max_running_ceiling: 100,
        ..Policy::default()
    });
    let lane = model("m");
    rig.lane(&lane, 0);
    let _queued: Vec<Waiter> = (0..4)
        .map(|n| rig.submit("a", &format!("s{n}"), &lane))
        .collect();
    let retry = || rig.gate.inner.lock().retry_after_s(rig.now());
    assert_eq!(retry(), 240, "4 queued at the floor rate of one a minute");

    // Ten admissions in the last minute is 1/6 a second: the 4 still queued wait 24 s.
    rig.lane(&lane, 10);
    let _more: Vec<Waiter> = (0..6)
        .map(|n| rig.submit("b", &format!("b{n}"), &lane))
        .collect();
    assert_eq!(rig.running(), 10);
    let _waiting: Vec<Waiter> = (0..4)
        .map(|n| rig.submit("c", &format!("c{n}"), &lane))
        .collect();
    assert_eq!(retry(), 24);

    rig.advance(61_000);
    assert_eq!(retry(), 240, "old admissions age out");
    let _many: Vec<Waiter> = (0..16)
        .map(|n| rig.submit("d", &format!("d{n}"), &lane))
        .collect();
    assert_eq!(retry(), 300, "clamped to five minutes");
}

#[test]
fn cancel_removes_queued_tickets_and_closes_the_gap() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 1);
    let mut running = rig.submit("a", "s0", &lane);
    let mut one = rig.submit("a", "s1", &lane);
    let mut two = rig.submit("a", "s1", &lane);
    let mut three = rig.submit("a", "s2", &lane);
    assert_eq!(
        rig.gate
            .snapshot()
            .tickets
            .iter()
            .find(|t| t.ticket == three.ticket)
            .unwrap()
            .position,
        3
    );

    assert_eq!(
        rig.gate.cancel("s1", Some(one.ticket)),
        1,
        "one ticket by id"
    );
    assert!(one.cancelled());
    assert!(!two.cancelled());
    assert_eq!(
        rig.gate
            .snapshot()
            .tickets
            .iter()
            .find(|t| t.ticket == three.ticket)
            .unwrap()
            .position,
        2,
        "the position moved up"
    );
    assert_eq!(rig.gate.cancel("s1", None), 1, "the rest of the session");
    assert!(two.cancelled());
    assert_eq!(rig.gate.cancel("s9", None), 0);
    assert!(running.runs(), "a running turn is not touched");

    running.finish();
    assert!(three.runs());
    three.finish();
    assert_eq!(
        (rig.queued(), rig.running()),
        (0, 0),
        "no permit or ticket leaked"
    );
}

#[test]
fn dropping_the_wait_future_leaves_no_ticket_and_frees_a_permit_it_was_given() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 1);
    let mut running = rig.submit("a", "s0", &lane);
    assert!(running.runs());
    let abandoned = rig.submit("a", "s1", &lane);
    let next = rig.submit("a", "s2", &lane);
    assert_eq!(rig.queued(), 2);
    drop(abandoned);
    assert_eq!(rig.queued(), 1, "the dropped ticket is gone");

    // The permit goes to `next` when the place frees, but nobody polls it: dropping the
    // future gives the place back.
    running.finish();
    assert_eq!((rig.queued(), rig.running()), (0, 1));
    drop(next);
    assert_eq!((rig.queued(), rig.running()), (0, 0));
}

#[test]
fn enqueue_reports_where_the_ticket_stands() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 1);
    let first = rig
        .gate
        .enqueue(TurnRequest::new("a", "s0", lane.clone()))
        .unwrap();
    assert_eq!(first.info.state, TicketState::Admitted);
    assert_eq!((first.info.running, first.info.capacity), (1, 1));
    let second = rig
        .gate
        .enqueue(TurnRequest::new("a", "s1", lane.clone()))
        .unwrap();
    assert_eq!(second.info.state, TicketState::Queued);
    assert_eq!((second.info.position, second.info.ahead), (1, 0));
    let third = rig
        .gate
        .enqueue(TurnRequest::new("a", "s2", lane.clone()))
        .unwrap();
    assert_eq!((third.info.position, third.info.ahead), (2, 1));
    assert_eq!(third.info.lane, "local:m");
}

#[test]
fn the_status_names_what_each_queued_ticket_waits_on() {
    let rig = Rig::new();
    let lane = model("m");
    rig.lane(&lane, 2);
    let _a1 = rig.submit("a", "a1", &lane);
    let _a2 = rig.submit("a", "a2", &lane);
    rig.advance(1);
    let a3 = rig.submit("a", "a3", &lane);
    rig.advance(1);
    let b1 = rig.submit("b", "b1", &lane);
    let status = rig.gate.snapshot();
    let waiting = |w: &Waiter| {
        status
            .tickets
            .iter()
            .find(|t| t.ticket == w.ticket)
            .unwrap()
            .waiting_on
    };
    assert_eq!(
        waiting(&a3),
        Some(WaitingOn::CallerQuota),
        "a holds two, b none"
    );
    assert_eq!(waiting(&b1), Some(WaitingOn::Capacity));
    assert_eq!(status.lanes[0].running, 2);
    assert_eq!(status.lanes[0].queued, 2);
    let origins: Vec<_> = status
        .origins
        .iter()
        .map(|o| (o.origin.as_str(), o.running, o.queued))
        .collect();
    assert_eq!(origins, [("a", 2, 1), ("b", 0, 1)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_drop_and_release_race_without_leaking_or_over_admitting() {
    const WAITERS: u64 = 50;
    const PERMITS: usize = 3;
    let machine = Arc::new(FakeMachine(Mutex::new(Env::quiet(0))));
    let clock = Arc::new(ManualClock::default());
    let lane = model("m");
    machine
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .lanes
        .insert(
            lane.clone(),
            LaneSpec {
                permits: PERMITS,
                placement: None,
            },
        );
    let gate = Arc::new(Gate::new(Policy::default(), machine, clock));
    let live = Arc::new(AtomicU64::new(0));
    let peak = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let ticker = {
        let (gate, stop) = (gate.clone(), stop.clone());
        tokio::spawn(async move {
            while !stop.load(Ordering::SeqCst) {
                gate.tick();
                tokio::task::yield_now().await;
            }
        })
    };

    let mut tasks = Vec::new();
    for n in 0..WAITERS {
        let (gate, lane, live, peak) = (gate.clone(), lane.clone(), live.clone(), peak.clone());
        tasks.push(tokio::spawn(async move {
            // A fixed xorshift per waiter: the same choices on every run.
            let mut rng = (n + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut next = move || {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                rng
            };
            let session = format!("s{n}");
            let admission = gate
                .enqueue(TurnRequest::new("a", &session, lane))
                .expect("not refused");
            match next() % 3 {
                0 => drop(admission),
                1 => {
                    let canceller = gate.clone();
                    let session = session.clone();
                    let cancel = tokio::spawn(async move {
                        tokio::task::yield_now().await;
                        TurnGate::cancel(&*canceller, &session, None);
                    });
                    if let Ok(permit) = admission.wait.await {
                        hold(&live, &peak, permit, next() % 4).await;
                    }
                    cancel.await.expect("cancel task");
                }
                _ => {
                    if let Ok(permit) = admission.wait.await {
                        hold(&live, &peak, permit, next() % 4).await;
                    }
                }
            }
        }));
    }
    for task in tasks {
        task.await.expect("waiter task");
    }
    stop.store(true, Ordering::SeqCst);
    ticker.await.expect("ticker");
    gate.tick();

    let snapshot = gate.snapshot();
    assert_eq!((snapshot.queued_total, snapshot.running_total), (0, 0));
    assert!(
        peak.load(Ordering::SeqCst) <= PERMITS as u64,
        "a lane never ran more turns than it has permits"
    );
}

async fn hold(live: &AtomicU64, peak: &AtomicU64, permit: Permit, yields: u64) {
    let now = live.fetch_add(1, Ordering::SeqCst) + 1;
    peak.fetch_max(now, Ordering::SeqCst);
    for _ in 0..yields {
        tokio::task::yield_now().await;
    }
    live.fetch_sub(1, Ordering::SeqCst);
    drop(permit);
}
