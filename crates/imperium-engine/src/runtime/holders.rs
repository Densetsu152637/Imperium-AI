//! The holders a Ratio turn calls a local model under.
//!
//! The local runtime matches holders by exact name (who is mid-turn on a model, which slot a
//! cached prompt belongs to, whose slots are saved on a swap), so a turn that fans out must
//! not mint a name per call. A turn gets a fixed set instead: `main`, the agent's own holder,
//! for the main conversation's calls, and a pool `<agent>/p0 .. p(k-1)` for the rest, reused
//! across calls and across turns. `k` is the session's fan-out cap on the model.
//!
//! - Each holder serves one call at a time (an async lock); a call takes the first free one.
//! - A holder is attached (marked as working on the model) at its first call, and stays so for
//!   the turn, so the model is not swapped out between the program's calls.
//! - A turn with no call open for [`IDLE_STEP_ASIDE`] marks every attached holder as waiting,
//!   so the model may be swapped for another session; the next call marks them working again.
//! - The calls of one session on one model are capped together (see
//!   [`super::ModelRuntime::turn`]), so a fan-out cannot take every slot.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use imperium_api::{LocalModels, LocalPresence};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

/// How long a turn may have no call open before it steps aside for other sessions.
pub(crate) const IDLE_STEP_ASIDE: Duration = Duration::from_secs(30);

/// Which holder a call prefers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Route {
    /// The call is the main conversation's: it takes the agent's own holder if that is free.
    pub main: bool,
    /// The conversation the call belongs to, whose last pool holder it prefers (its cached
    /// prefix is there).
    pub conv: Option<i64>,
}

/// One holder: its name, and the marks the turn holds for it.
struct Marks {
    working: Option<LocalPresence>,
    asleep: Option<LocalPresence>,
}

struct State {
    marks: Vec<Marks>,
    affinity: HashMap<i64, usize>,
    open: usize,
    epoch: u64,
    idle: bool,
}

/// A turn's holders on one local model.
pub(crate) struct TurnHolders {
    local: Arc<dyn LocalModels>,
    model: String,
    /// `names[0]` is the agent's own holder; the rest are the pool.
    names: Vec<String>,
    gates: Vec<Arc<AsyncMutex<()>>>,
    cap: Arc<Semaphore>,
    state: Mutex<State>,
    idle_after: Duration,
}

/// A call's hold on one holder, and on one of the session's places on the model. Dropping it
/// frees both.
pub(crate) struct Held {
    index: usize,
    owner: Arc<TurnHolders>,
    _guard: OwnedMutexGuard<()>,
    _permit: OwnedSemaphorePermit,
}

impl Held {
    /// The name the call is made under.
    pub(crate) fn holder(&self) -> &str {
        &self.owner.names[self.index]
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let epoch = {
            let mut state = self.owner.lock();
            state.open = state.open.saturating_sub(1);
            if state.open > 0 {
                return;
            }
            state.epoch += 1;
            state.epoch
        };
        // Idle from here: if nothing opens within the time, the turn steps aside.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let owner = Arc::downgrade(&self.owner);
        let after = self.owner.idle_after;
        runtime.spawn(async move {
            tokio::time::sleep(after).await;
            if let Some(owner) = owner.upgrade() {
                owner.step_aside(epoch);
            }
        });
    }
}

impl TurnHolders {
    /// The holders of `agent_holder`'s turn on `model`: its own and `pool` more, with the
    /// session's `cap` on the model's calls. The agent's own holder is attached now.
    pub(super) fn new(
        local: Arc<dyn LocalModels>,
        model: &str,
        agent_holder: &str,
        pool: usize,
        cap: Arc<Semaphore>,
        idle_after: Duration,
    ) -> Arc<Self> {
        let names: Vec<String> = std::iter::once(agent_holder.to_owned())
            .chain((0..pool).map(|i| format!("{agent_holder}/p{i}")))
            .collect();
        let marks = names
            .iter()
            .enumerate()
            .map(|(i, name)| Marks {
                working: (i == 0).then(|| local.attach(model, name)),
                asleep: None,
            })
            .collect();
        Arc::new(TurnHolders {
            local,
            model: model.to_owned(),
            gates: names.iter().map(|_| Arc::default()).collect(),
            names,
            cap,
            state: Mutex::new(State {
                marks,
                affinity: HashMap::new(),
                open: 0,
                epoch: 0,
                idle: false,
            }),
            idle_after,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes one of the session's places on the model, then a free holder (the agent's own for
    /// a main call, else the one the conversation used last, else any pool holder), and marks
    /// the turn as working on the model again if it had stepped aside.
    pub(crate) async fn take(self: &Arc<Self>, route: Route) -> Held {
        let permit = Arc::clone(&self.cap)
            .acquire_owned()
            .await
            .expect("the cap is never closed");
        let (index, guard) = self.free_holder(route).await;
        self.opened(index, route);
        Held {
            index,
            owner: Arc::clone(self),
            _guard: guard,
            _permit: permit,
        }
    }

    /// A free holder for `route`, with its lock held.
    async fn free_holder(&self, route: Route) -> (usize, OwnedMutexGuard<()>) {
        let pool = 1..self.names.len();
        let preferred = route
            .conv
            .and_then(|conv| self.lock().affinity.get(&conv).copied());
        let order: Vec<usize> = route
            .main
            .then_some(0)
            .into_iter()
            .chain(preferred)
            .chain(pool.clone())
            .collect();
        for index in order {
            if let Ok(guard) = Arc::clone(&self.gates[index]).try_lock_owned() {
                return (index, guard);
            }
        }
        // Every holder busy cannot happen under the session's cap (it is the pool's size); wait
        // for the first pool holder rather than fail.
        let index = pool.start.min(self.names.len() - 1);
        (index, Arc::clone(&self.gates[index]).lock_owned().await)
    }

    fn opened(&self, index: usize, route: Route) {
        let mut state = self.lock();
        if state.idle {
            // Working again: the waiting marks go, the working ones were never withdrawn.
            for marks in &mut state.marks {
                marks.asleep = None;
            }
            state.idle = false;
        }
        if state.marks[index].working.is_none() {
            state.marks[index].working = Some(self.local.attach(&self.model, &self.names[index]));
        }
        if let (Some(conv), true) = (route.conv, index > 0) {
            state.affinity.insert(conv, index);
        }
        state.open += 1;
        state.epoch += 1;
    }

    /// The turn has had no call open since `epoch`: every attached holder is marked waiting.
    fn step_aside(&self, epoch: u64) {
        let mut state = self.lock();
        if state.epoch != epoch || state.open > 0 || state.idle {
            return;
        }
        for (marks, name) in state.marks.iter_mut().zip(&self.names) {
            if marks.working.is_some() {
                marks.asleep = Some(self.local.waiting(&self.model, name));
            }
        }
        state.idle = true;
    }

    /// The holders' names, the agent's own first.
    #[cfg(test)]
    pub(crate) fn names(&self) -> &[String] {
        &self.names
    }
}
