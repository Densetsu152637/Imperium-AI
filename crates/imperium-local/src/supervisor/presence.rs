//! Which agent holds or waits for which model, and the claims, plans and steps built on it.

use super::*;

/// What agents have said about themselves: who is mid-turn on which model, and who is waiting
/// for subagents.
#[derive(Debug, Default)]
pub(super) struct Presence {
    pub(super) users: Mutex<HashMap<String, User>>,
}

#[derive(Debug, Default)]
pub(super) struct User {
    pub(super) model: String,
    /// Turns in progress (one, normally).
    pub(super) working: u32,
    /// `await_tasks` calls in progress.
    pub(super) waiting: u32,
    /// Kept as a knowledge agent (docs/21-knowledge-agents.md): its slot is saved when the model
    /// is swapped out or unloaded, and its saved file is trimmed after those of agents that
    /// cannot come back. It counts nowhere else: it is not mid-turn and not asleep, so it pins
    /// nothing and no yield or critic decision looks at it.
    pub(super) kept: u32,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Mark {
    Working,
    Waiting,
    Kept,
}

impl Presence {
    pub(super) fn enter(
        self: &Arc<Self>,
        changed: &Arc<Notify>,
        model: &str,
        holder: &str,
        mark: Mark,
    ) -> LocalPresence {
        {
            let mut users = lock(&self.users);
            let user = users.entry(holder.to_string()).or_default();
            user.model = model.to_string();
            match mark {
                Mark::Working => user.working += 1,
                Mark::Waiting => user.waiting += 1,
                Mark::Kept => user.kept += 1,
            }
        }
        changed.notify_waiters();
        LocalPresence::new(Present {
            presence: Arc::clone(self),
            changed: Arc::clone(changed),
            holder: holder.to_string(),
            mark,
        })
    }

    /// Whether an agent of `batch` is mid-turn on `model` (working on it, not waiting), and
    /// whether any of them belongs to a session other than `requester`'s.
    pub(super) fn claims(
        users: &HashMap<String, User>,
        model: &str,
        batch: &HashSet<String>,
        requester: Option<&str>,
    ) -> Claim {
        let mut claim = Claim::None;
        for holder in batch {
            let mid_turn = users
                .get(holder)
                .is_some_and(|user| user.model == model && user.working > 0 && user.waiting == 0);
            if !mid_turn {
                continue;
            }
            if requester == Some(holder_session(holder)) {
                claim = Claim::Own;
            } else {
                return Claim::Others;
            }
        }
        claim
    }
}

/// Who is mid-turn on a loaded model, from one session's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Claim {
    /// Nobody.
    None,
    /// Only agents of the requester's own session.
    Own,
    /// An agent of another session (also when the requester is unknown).
    Others,
}

/// One mark of [`Presence`]; dropping it withdraws the mark.
struct Present {
    presence: Arc<Presence>,
    changed: Arc<Notify>,
    holder: String,
    mark: Mark,
}

impl Drop for Present {
    fn drop(&mut self) {
        {
            let mut users = lock(&self.presence.users);
            if let Some(user) = users.get_mut(&self.holder) {
                match self.mark {
                    Mark::Working => user.working = user.working.saturating_sub(1),
                    Mark::Waiting => user.waiting = user.waiting.saturating_sub(1),
                    Mark::Kept => user.kept = user.kept.saturating_sub(1),
                }
                if user.working == 0 && user.waiting == 0 && user.kept == 0 {
                    users.remove(&self.holder);
                }
            }
        }
        self.changed.notify_waiters();
    }
}

/// What a call for a model does next.
pub(super) enum Step {
    /// It has a slot.
    Leased(LocalLease, Restore),
    /// It waits for a slot on the loaded model.
    Queued(Queued),
    /// It may load the model.
    Load,
    /// It waits its turn.
    Wait,
    /// The holder's own slot on the model is being saved (it yielded its cells while it
    /// waited): the call waits for the save, then restores what it wrote.
    Saving,
    /// A background call gives way to the user's calls, or to a saturated machine; waiting
    /// this way does not count against `max_wait_s`.
    Yield,
    /// The model must restart (its pool grows, or it moves to the GPU) and nothing runs on it
    /// any more: this call restarts it, then asks again.
    Restart,
}

/// What the call that may load a model found once loads were its own.
pub(super) enum Plan {
    /// The model was loaded meanwhile, or the call is no longer first in line.
    Retry,
    /// Wait for room; `yielded` when a background call waits on the user's calls (it does not
    /// count against `max_wait_s`).
    Wait {
        yielded: bool,
    },
    /// The model's server crashed lately and keeps crashing: it stays down a while
    /// ([`ResidencyPolicy::crash_backoff`]).
    Backoff,
    Load(Box<Load>),
}

pub(super) struct Load {
    pub(super) backend: Arc<dyn RuntimeBackend>,
    pub(super) placement: Placement,
    /// What the prompt cache is sized from.
    pub(super) cache_room: Budget,
    /// Models to swap out first, already out of the loaded set.
    pub(super) victims: Vec<(String, Loaded)>,
    /// The call that loads it, admitted once the model is in the loaded set.
    pub(super) call: u64,
    pub(super) priority: Priority,
    /// What it is started with.
    pub(super) launch: ModelLaunch,
    /// The KV pool it is started with: `launch.pool_tokens`, or less to keep its layers on the
    /// GPU beside the models loaded now.
    pub(super) served_pool: u32,
    /// It is pinned to the CPU lane.
    pub(super) cpu_pinned: bool,
    /// The draft model it is started with, and why a configured one is not used.
    pub(super) drafting: Drafting,
    /// Why the victims give way.
    pub(super) why: Reason,
}

/// Whether the CPU-lane model a call of `session` asks for (the critic) may have the GPU: an
/// agent of its own session is waiting on it (for its review), and no other session is working.
pub(super) fn critic_may_have_gpu(users: &HashMap<String, User>, session: &str) -> bool {
    let waited_on = users
        .iter()
        .any(|(holder, user)| holder_session(holder) == session && user.waiting > 0);
    waited_on && !other_session_working(users, session)
}

/// Whether an agent of a session other than `session` is mid-turn and not waiting.
pub(super) fn other_session_working(users: &HashMap<String, User>, session: &str) -> bool {
    users.iter().any(|(holder, user)| {
        holder_session(holder) != session && user.working > 0 && user.waiting == 0
    })
}

/// What a holder's call waits for, while it waits; dropping it says it no longer does.
pub(super) struct Waiting<'a> {
    pub(super) waits: &'a Mutex<HashMap<String, LocalWait>>,
    pub(super) holder: &'a str,
}

impl Waiting<'_> {
    pub(super) fn set(&self, reason: LocalWait) {
        lock(self.waits).insert(self.holder.to_string(), reason);
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        lock(self.waits).remove(self.holder);
    }
}

/// Removes a holder's saved slot from the index and the disk when dropped, unless kept.
pub(super) struct Forget<'a> {
    pub(super) files: &'a Mutex<SlotFiles>,
    pub(super) holder: &'a str,
    pub(super) key: u64,
}

impl Forget<'_> {
    pub(super) fn keep(self) {
        std::mem::forget(self);
    }
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        lock(self.files).forget(self.holder, self.key);
    }
}

/// Marks a holder's slot on a model as being saved while held; dropping it lets the holder's
/// next call go on.
pub(super) struct SavingMark<'a> {
    pub(super) supervisor: &'a Supervisor,
    pub(super) model: &'a str,
    pub(super) holder: &'a str,
}

impl Drop for SavingMark<'_> {
    fn drop(&mut self) {
        lock(&self.supervisor.state)
            .saving
            .remove(&(self.model.to_string(), self.holder.to_string()));
        self.supervisor.changed.notify_waiters();
    }
}
