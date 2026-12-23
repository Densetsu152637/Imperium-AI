//! A session's events: the history, the stream subscribers hear, and the brokers of what a
//! turn waits on (permissions and questions).

use super::*;

/// Journals, records, and broadcasts events, attributing each to an agent.
#[derive(Debug)]
pub(crate) struct Emitter {
    pub(super) session_id: String,
    pub(super) journal: Mutex<Journal>,
    pub(super) history: History,
    pub(super) events: broadcast::Sender<AgentEvent>,
    pub(super) controls: Arc<Controls>,
    pub(super) agents: Arc<AgentStore>,
    /// Masks Imperium keys before an event is journaled, kept or sent.
    pub(super) mask: Mutex<KeyMask>,
}

/// Masks Imperium Cloud keys (`imk_live_…`, `imk_test_…`) in every event a session records, so a
/// key never reaches the journal (and so an export or a resumed session), the history or a
/// client, `permission_requested` included. A streamed reply can split a
/// key across two `text_delta`s (or `thinking_delta`s), so each agent's stream is passed through
/// a [`StreamRedactor`], which holds back a tail that could still grow into a key until the next
/// piece, or until another event of that agent ends the stream. A status change does not end
/// it: it can come between two pieces of one reply.
#[derive(Debug, Default)]
pub(super) struct KeyMask {
    pub(super) streams: HashMap<String, Streams>,
}

#[derive(Debug, Default)]
pub(super) struct Streams {
    pub(super) text: StreamRedactor,
    pub(super) thinking: StreamRedactor,
    pub(super) thinking_at: Option<u64>,
}

impl Streams {
    pub(super) fn flush_text(&mut self, agent_id: &str, out: &mut Vec<AgentEvent>) {
        let text = self.text.finish();
        if !text.is_empty() {
            out.push(AgentEvent {
                agent_id: agent_id.to_string(),
                event: SessionEvent::TextDelta { text },
            });
        }
    }

    pub(super) fn flush_thinking(&mut self, agent_id: &str, out: &mut Vec<AgentEvent>) {
        let text = self.thinking.finish();
        if !text.is_empty() {
            out.push(AgentEvent {
                agent_id: agent_id.to_string(),
                event: SessionEvent::ThinkingDelta {
                    text,
                    at_ms: self.thinking_at,
                },
            });
        }
    }
}

impl KeyMask {
    /// The events to record in place of `event`: none (a piece held back), one, or a held tail
    /// followed by the event.
    pub(super) fn mask(&mut self, event: AgentEvent) -> Vec<AgentEvent> {
        let AgentEvent { agent_id, event } = event;
        let mut out = Vec::new();
        let streams = self.streams.entry(agent_id.clone()).or_default();
        match event {
            SessionEvent::TextDelta { text } => {
                streams.flush_thinking(&agent_id, &mut out);
                let text = streams.text.push(&text);
                if !text.is_empty() {
                    out.push(AgentEvent {
                        agent_id: agent_id.clone(),
                        event: SessionEvent::TextDelta { text },
                    });
                }
            }
            SessionEvent::ThinkingDelta { text, at_ms } => {
                streams.flush_text(&agent_id, &mut out);
                streams.thinking_at = at_ms;
                let text = streams.thinking.push(&text);
                if !text.is_empty() {
                    out.push(AgentEvent {
                        agent_id: agent_id.clone(),
                        event: SessionEvent::ThinkingDelta { text, at_ms },
                    });
                }
            }
            event @ SessionEvent::StatusChanged { .. } => out.push(AgentEvent {
                agent_id: agent_id.clone(),
                event: masked(event),
            }),
            event => {
                streams.flush_text(&agent_id, &mut out);
                streams.flush_thinking(&agent_id, &mut out);
                out.push(AgentEvent {
                    agent_id: agent_id.clone(),
                    event: masked(event),
                });
            }
        }
        if !streams.text.is_holding() && !streams.thinking.is_holding() {
            self.streams.remove(&agent_id);
        }
        out
    }
}

/// `event` with every key in its text masked ([`imperium_cloud_client::key::redact`] over its JSON
/// form, which keeps the JSON valid: a key is base62 inside one string).
pub(super) fn masked(event: SessionEvent) -> SessionEvent {
    let Ok(text) = serde_json::to_string(&event) else {
        return event;
    };
    match imperium_cloud_client::key::redact(&text) {
        std::borrow::Cow::Borrowed(_) => event,
        std::borrow::Cow::Owned(masked) => {
            serde_json::from_str(&masked).unwrap_or_else(|_| SessionEvent::Notice {
                message: "An event that held an Imperium key was withheld.".into(),
            })
        }
    }
}

impl Emitter {
    /// Reads the events recorded so far.
    pub(crate) fn with_history<R>(&self, read: impl FnOnce(&[AgentEvent]) -> R) -> R {
        read(&self.history.lock())
    }

    /// How many events the session has recorded.
    pub(crate) fn event_count(&self) -> usize {
        self.history.lock().len()
    }

    /// Records and broadcasts an event, followed by a status change it causes.
    pub(crate) fn emit(&self, agent_id: &str, event: SessionEvent) {
        let event = AgentEvent {
            agent_id: agent_id.to_string(),
            event,
        };
        let changed = self.controls.observe(&event);
        self.record(event);
        if let Some(status) = changed {
            self.emit_raw(ROOT_AGENT, status);
        }
    }

    /// Records and broadcasts an event without updating the status from it.
    pub(crate) fn emit_raw(&self, agent_id: &str, event: SessionEvent) {
        self.record(AgentEvent {
            agent_id: agent_id.to_string(),
            event,
        });
    }

    pub(super) fn record(&self, event: AgentEvent) {
        // Under the mask's lock, so an agent's held piece and what follows it keep their order.
        let mut mask = lock(&self.mask);
        for event in mask.mask(event) {
            self.record_masked(event);
        }
    }

    pub(super) fn record_masked(&self, event: AgentEvent) {
        if let Err(error) = lock(&self.journal).record(&event) {
            tracing::warn!(session = %self.session_id, %error, "could not write the session journal");
        }
        // Record and broadcast under the history lock so subscribe_with_history sees each
        // event exactly once. No subscribers is fine: the journal still has the event.
        let mut history = self.history.lock();
        // Under the history lock, so agent records follow events in journal order.
        self.agents.observe(&event);
        history.push(event.clone());
        let _ = self.events.send(event);
    }
}

/// The id the permission requests and questions of a rebuilt session start after, so a client that
/// still shows one from before never has an answer to it taken for a new one's: the highest id in
/// `history`, or the time in seconds when that is higher. The journal is only ever added to, but a
/// line it could not write or that cannot be read again is missing from it; a run asks far less
/// than once a second, so the time is above every id of the runs before.
pub(super) fn requests_before(history: &[AgentEvent]) -> u64 {
    history
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::PermissionRequested { request_id, .. }
            | SessionEvent::QuestionsAsked { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .max(imperium_api::time::unix_ms() / 1000)
}

/// Pending permission requests from any agent, answered by the user through the session.
#[derive(Default)]
pub(crate) struct PermissionBroker {
    pub(super) next_id: AtomicU64,
    pub(super) denying: AtomicBool,
    pub(super) pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    /// The latest requests taken back unanswered ([`PermissionBroker::cancel`]), oldest first and
    /// at most [`WITHDRAWN_KEPT`]: an answer to one is expired.
    pub(super) withdrawn: Mutex<std::collections::VecDeque<u64>>,
    /// Requests the program that started the session answers, not the user
    /// ([`PermissionBroker::note_program`]).
    pub(super) by_program: Mutex<std::collections::HashSet<u64>>,
}

/// How many withdrawn requests the broker remembers, to refuse a late answer as expired. An
/// answer to an older one finds no pending request and is ignored all the same.
pub(super) const WITHDRAWN_KEPT: usize = 64;

/// How a permission request ended, as the engine sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reply {
    /// A client answered it.
    Decided(PermissionDecision),
    /// Nobody did: the session was stopped, every client went away or a wake was given up, and
    /// the broker denied it. The model sees a denial all the same, but no person declined.
    Unanswered,
}

/// What became of an answer to a permission request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resolved {
    /// The request was pending and gets the answer.
    Answered,
    /// The request had been withdrawn: the answer came too late and is ignored.
    Late,
    /// No such request is pending (already answered, or never made).
    Unknown,
}

impl PermissionBroker {
    /// A broker whose first request has the id after `id`.
    pub(super) fn starting_after(id: u64) -> Self {
        Self {
            next_id: AtomicU64::new(id),
            ..Self::default()
        }
    }

    /// Registers a request; the receiver resolves with the user's answer.
    pub(crate) fn request(&self) -> (u64, oneshot::Receiver<Reply>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (answer, receiver) = oneshot::channel();
        let mut pending = lock(&self.pending);
        if self.denying.load(Ordering::Relaxed) {
            let _ = answer.send(Reply::Unanswered);
        } else {
            pending.insert(id, answer);
        }
        (id, receiver)
    }

    /// Notes that the answer about to come for a pending request is a program's. Called before the
    /// answer is sent, so it is never taken for the user's; one of theirs that is on its way at
    /// that moment counts as the program's.
    pub(super) fn note_program(&self, id: u64) {
        if self.is_pending(id) {
            lock(&self.by_program).insert(id);
        }
    }

    /// Whether a program answered the request; forgets it.
    pub(crate) fn take_by_program(&self, id: u64) -> bool {
        lock(&self.by_program).remove(&id)
    }

    pub(super) fn resolve(&self, id: u64, decision: PermissionDecision) -> Resolved {
        if let Some(answer) = lock(&self.pending).remove(&id) {
            let _ = answer.send(Reply::Decided(decision));
            return Resolved::Answered;
        }
        if self.expired(id) {
            Resolved::Late
        } else {
            Resolved::Unknown
        }
    }

    /// Takes a pending request back without an answer (a program waited too long for it); an
    /// answer that arrives later is ignored and [`PermissionBroker::expired`] says so. Returns
    /// false when the request was no longer pending: an answer took it first (the caller still
    /// denies, see `Agent::withdraw_request`).
    pub(crate) fn cancel(&self, id: u64) -> bool {
        // Both locks are held together, so `expired` never misses a request that has left
        // `pending` but is not yet in `withdrawn`.
        let mut pending = lock(&self.pending);
        if pending.remove(&id).is_none() {
            return false;
        }
        let mut withdrawn = lock(&self.withdrawn);
        withdrawn.push_back(id);
        while withdrawn.len() > WITHDRAWN_KEPT {
            withdrawn.pop_front();
        }
        true
    }

    /// Whether the request still waits for an answer.
    pub(crate) fn is_pending(&self, id: u64) -> bool {
        lock(&self.pending).contains_key(&id)
    }

    /// Whether the request was taken back unanswered (among the latest [`WITHDRAWN_KEPT`]).
    pub(crate) fn expired(&self, id: u64) -> bool {
        lock(&self.withdrawn).contains(&id)
    }

    /// Denies the requests pending now; later ones are asked as usual.
    pub(super) fn deny_pending(&self) {
        let mut pending = lock(&self.pending);
        for (_, answer) in pending.drain() {
            let _ = answer.send(Reply::Unanswered);
        }
    }

    /// Denies every pending request and any made from now on.
    pub(super) fn deny_all(&self) {
        let mut pending = lock(&self.pending);
        self.denying.store(true, Ordering::Relaxed);
        for (_, answer) in pending.drain() {
            let _ = answer.send(Reply::Unanswered);
        }
    }
}

/// Pending `ask_user` batches, answered by the user through the session.
#[derive(Default)]
pub(crate) struct QuestionBroker {
    pub(super) next_id: AtomicU64,
    pub(super) closed: AtomicBool,
    pub(super) pending: Mutex<HashMap<u64, oneshot::Sender<Vec<String>>>>,
}

impl QuestionBroker {
    /// A broker whose first batch has the id after `id`.
    pub(super) fn starting_after(id: u64) -> Self {
        Self {
            next_id: AtomicU64::new(id),
            ..Self::default()
        }
    }

    /// Registers a batch; the receiver resolves with the answers, or errors when nobody can
    /// answer any more.
    pub(crate) fn request(&self) -> (u64, oneshot::Receiver<Vec<String>>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (answer, receiver) = oneshot::channel();
        let mut pending = lock(&self.pending);
        if !self.closed.load(Ordering::Relaxed) {
            pending.insert(id, answer);
        }
        (id, receiver)
    }

    pub(super) fn resolve(&self, id: u64, answers: Vec<String>) {
        if let Some(answer) = lock(&self.pending).remove(&id) {
            let _ = answer.send(answers);
        }
    }

    /// Forgets a batch nobody answered in time.
    pub(crate) fn cancel(&self, id: u64) {
        lock(&self.pending).remove(&id);
    }

    /// Fails every pending batch and any asked from now on.
    pub(super) fn close(&self) {
        let mut pending = lock(&self.pending);
        self.closed.store(true, Ordering::Relaxed);
        pending.clear();
    }
}

/// The session's events so far, shared between its agents and its handles.
#[derive(Debug, Clone, Default)]
pub(super) struct History(Arc<Mutex<Vec<AgentEvent>>>);

impl History {
    pub(super) fn lock(&self) -> MutexGuard<'_, Vec<AgentEvent>> {
        lock(&self.0)
    }
}

/// Locks a mutex, recovering from poisoning: every value guarded here stays valid if a panic
/// interrupts its holder.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Emitter {
    /// Whether the root's model was switched after its last turn started (or with no turn yet).
    pub(super) fn switched_since_last_turn(&self) -> bool {
        self.history
            .lock()
            .iter()
            .rev()
            .filter(|event| event.agent_id == ROOT_AGENT)
            .find_map(|event| match event.event {
                SessionEvent::ModelChanged { .. } => Some(true),
                SessionEvent::TurnStarted { .. } => Some(false),
                _ => None,
            })
            .unwrap_or(false)
    }

    /// What became of the root's last recorded turn.
    pub(super) fn cut_off_turn(&self) -> CutOff {
        let history = self.history.lock();
        // The newest of `work_stopped` and `work_resumed`, if any. One from before the turn
        // began counts too: a stop can arrive between a message being taken off the queue and
        // its turn starting.
        let mut stopped = None;
        let mut began = false;
        for event in history.iter().rev().filter(|e| e.agent_id == ROOT_AGENT) {
            match event.event {
                SessionEvent::WorkStopped {} => {
                    stopped.get_or_insert(true);
                }
                SessionEvent::WorkResumed {} => {
                    stopped.get_or_insert(false);
                }
                SessionEvent::TurnStarted { .. } => began = true,
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } if !began => {
                    break;
                }
                _ => {}
            }
            if began && stopped.is_some() {
                break;
            }
        }
        match (began, stopped) {
            (false, _) => CutOff::No,
            (true, Some(true)) => CutOff::Stopped,
            (true, _) => CutOff::Running,
        }
    }

    /// What a restart found of the root's last turn. Read as the session starts, before anyone
    /// can act on it (a resume would otherwise read as a turn that was running), and tells the
    /// session which message a held turn answers, which the daemon holds to limits.
    pub(super) fn restart(&self, scopes_dir: &Path) -> Restart {
        let cut_off = self.cut_off_turn();
        let held = (cut_off == CutOff::Stopped)
            .then(|| read_held_turn(scopes_dir))
            .flatten();
        if let Some(held) = &held {
            self.controls.set_turn_message(held.message_id.clone());
        }
        Restart { cut_off, held }
    }
}

/// Whether, and how, a restart cut off the root's last turn.
#[derive(Debug, PartialEq, Eq, Default)]
pub(super) enum CutOff {
    /// The turn finished, or there was none.
    #[default]
    No,
    /// It was running.
    Running,
    /// The user had it stopped.
    Stopped,
}

/// The root's conversation as a stop halted it in the middle of a turn, kept so the turn can go
/// on after a daemon restart.
#[derive(Debug, serde::Deserialize)]
pub(super) struct HeldTurn {
    /// The message the turn answers: the daemon holds some messages' turns to limits.
    pub(super) message_id: Option<String>,
    pub(super) messages: Vec<crate::stored::StoredMessage>,
    /// What the workflow gate knew; `None` in a file of an earlier version.
    #[serde(default)]
    pub(super) gate: Option<crate::agent::GateRecord>,
}

/// [`HeldTurn`] as it is written.
#[derive(serde::Serialize)]
struct KeptTurn<'a> {
    message_id: Option<String>,
    messages: Vec<crate::stored::MessageToStore<'a>>,
    gate: crate::agent::GateRecord,
}

/// The root's last turn as a restart left it. The default is a new session's: none.
#[derive(Debug, Default)]
pub(super) struct Restart {
    pub(super) cut_off: CutOff,
    /// The conversation of a stopped turn, when it was kept.
    pub(super) held: Option<HeldTurn>,
}

/// Beside the subagents' conversations, so it is deleted with the session. Not `.json`, which
/// is read as a subagent's record.
fn held_turn_path(scopes_dir: &Path) -> PathBuf {
    agents_dir(scopes_dir).join("root.held")
}

fn read_held_turn(scopes_dir: &Path) -> Option<HeldTurn> {
    let bytes = std::fs::read(held_turn_path(scopes_dir)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

impl Shared {
    /// Keeps the running turn's conversation while the root waits out a stop.
    pub(crate) fn keep_held_turn(
        &self,
        messages: &[imperium_api::ChatMessage],
        parts: &HashMap<usize, crate::breakdown::Spans>,
        gate: crate::agent::GateRecord,
    ) {
        let held = KeptTurn {
            message_id: self.controls.turn_message(),
            messages: crate::stored::store(messages, parts),
            gate,
        };
        let path = held_turn_path(&self.scopes_dir);
        let written = serde_json::to_vec(&held)
            .map_err(std::io::Error::from)
            .and_then(|bytes| {
                std::fs::create_dir_all(agents_dir(&self.scopes_dir))?;
                let partial = path.with_extension("held.tmp");
                std::fs::write(&partial, bytes)?;
                std::fs::rename(&partial, &path)
            });
        if let Err(error) = written {
            tracing::warn!(path = %path.display(), %error, "could not keep the stopped turn");
            // An older copy would repeat work already done.
            self.drop_held_turn();
        }
    }

    pub(crate) fn drop_held_turn(&self) {
        let path = held_turn_path(&self.scopes_dir);
        if let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), %error, "could not remove the stopped turn");
        }
    }
}
