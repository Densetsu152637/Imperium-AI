//! A session's Ratio harness: the package its root agent's turns run instead of the native loop,
//! and the driver that runs one turn of it on a [`RatioHost`]
//! built from the agent's effective authority at that moment.
//!
//! Stage 1b runs the root agent of an evaluation session (`imperium run --headless --harness`):
//! one model, the run's own endpoint, which the names a program uses (`princeps`, `default`)
//! resolve to through the run's aliases. Stage 3 gives it the agent's tools: its calls, and
//! its model's, are dispatched through the agent's own path.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use ::ratio::frame::{
    Amounts, BudgetKind, Caps, Card, Context, Ledgers, Location, Mode, NodeId, Reservation, Scope,
    Structured, ToolPat, ToolSet,
};
use ::ratio::host::Usage as RatioUsage;
use ::ratio::{CancelToken, Limits};
use imperium_api::{PermissionMode, Usage};
use imperium_models::ChatClient;

use super::{
    AgentStore, ConvMessage, EntryInput, HostConfig, Keys, ModelEntry, Observer, Program,
    RatioHost, Reply, RunRecord, StoreJournal, TapeMode, TextSink, TurnExtras, TurnInput,
    UsageSink,
};
use crate::BudgetGate;

/// The name the run's own model has in a harness session; `default` (a frame that names no
/// model) is always an alias of it.
pub const ROOT_MODEL: &str = "root";

/// What a session runs as its root agent's loop.
#[derive(Debug, Clone)]
pub struct Harness {
    pub program: Program,
    /// Where the package came from, as runs report it (`std`, `user (shipped)`, `user`,
    /// `project`).
    pub source: String,
    /// Model names the program uses, each to the run's own model (`None`) or to another model id
    /// at the run's own endpoint (`--model-alias <name>=root` or `=<base url>#<id>`).
    pub aliases: BTreeMap<String, Option<String>>,
    /// `[harness.settings."<package>"]` of the user's configuration (`meta.setting`).
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
    /// Whether the session is a headless run (`eval.is_headless`).
    pub headless: bool,
    /// The run's cost cap, in micro-units of money (Ratio refuses an unpriced hosted model under
    /// it); its budgets are checked by the session's budget gate on every call besides.
    pub cost_cap: Option<u64>,
    /// The run's token cap.
    pub token_cap: Option<u64>,
    /// The card of the run's own model (its window and prices).
    pub card: Card,
    /// Told how every turn ended.
    pub watch: Option<Arc<dyn HarnessWatch>>,
    /// The session's purpose keys (from its secret key).
    pub keys: Keys,
    /// Where the root agent's store is journalled and its head kept.
    pub journal: Arc<dyn StoreJournal>,
    /// A tape to record each turn on, or to replay the first turn from.
    pub tape: Option<HarnessTape>,
    /// The root agent's store, opened (and restored) on its first turn.
    pub store: Arc<Mutex<Option<AgentStore>>>,
    /// The interpreter's limits for a turn (`ratio.limits`).
    pub limits: Limits,
}

/// A run's tape (`imperium run --ratio-tape`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessTape {
    Record,
    /// The tape's text, as recorded.
    Replay(String),
}

/// The agent a session's harness runs as.
pub(crate) const ROOT: &str = "root";

/// Cancels its token when dropped before it is disarmed: a turn whose future is dropped (its
/// task aborted, its session gone) is cancelled; one that completed is not.
struct CancelOnDrop(Option<CancelToken>);

impl CancelOnDrop {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(token) = &self.0 {
            token.cancel();
        }
    }
}

/// Removes a running harness subagent's cancellation from the session's map when dropped, so a
/// run that ends any way (its task aborted included) leaves no entry a later cancellation would
/// reach. Only its own entry: one registered since under the same id stays.
pub(crate) struct CancelEntry<'a> {
    map: &'a Mutex<std::collections::HashMap<String, (u64, CancelToken)>>,
    id: String,
    seq: u64,
}

impl<'a> CancelEntry<'a> {
    /// Registers `token` as `id`'s cancellation until the entry is dropped.
    pub(crate) fn register(
        map: &'a Mutex<std::collections::HashMap<String, (u64, CancelToken)>>,
        id: &str,
        token: CancelToken,
    ) -> CancelEntry<'a> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        map.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned(), (seq, token));
        CancelEntry {
            map,
            id: id.to_owned(),
            seq,
        }
    }
}

impl Drop for CancelEntry<'_> {
    fn drop(&mut self) {
        let mut map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        if map.get(&self.id).is_some_and(|(seq, _)| *seq == self.seq) {
            map.remove(&self.id);
        }
    }
}

/// The budget kinds a harness subagent's budget is carved in from the frame that started it:
/// what its model calls spend, which its turn counts.
const CARVED: [BudgetKind; 3] = [BudgetKind::Tokens, BudgetKind::Cost, BudgetKind::ModelCalls];

/// The budget ledger of the harness frame a tool call was made in (Ratio's own, for the
/// evaluation that made it), so a subagent the call starts is charged to that frame.
#[derive(Debug, Clone)]
pub struct FrameLedger {
    pub ledgers: Ledgers,
    pub node: NodeId,
}

/// A harness subagent's budget, carved from what the frame that started it has left: each turn
/// holds the frame's remaining tokens, cost and model calls on the frame's ledger (and its
/// ancestors') as a reservation, runs with that as its cap, and is charged back what it spent,
/// the unspent rest given back. A frame's children together never spend more than its cap,
/// and a sibling started while a child holds the frame's budget gets only what is left.
#[derive(Debug)]
pub struct Carve {
    frame: FrameLedger,
    /// What was held when the subagent was started, for its first turn.
    first: Mutex<Option<(Reservation, Caps)>>,
}

impl Carve {
    /// Holds what `frame` has left for a subagent it starts now.
    ///
    /// # Errors
    ///
    /// When the frame has closed, or has none left of a kind it caps.
    pub fn at_spawn(frame: FrameLedger) -> Result<Carve, String> {
        let held = hold_remaining(&frame)?;
        Ok(Carve {
            frame,
            first: Mutex::new(Some(held)),
        })
    }

    /// The budget for one turn: what was held at the start for the first, what the frame has
    /// left then for each later one.
    fn begin(&self) -> Result<CarveHold, String> {
        let first = self
            .first
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let (reservation, caps) = match first {
            Some(held) => held,
            None => hold_remaining(&self.frame)?,
        };
        Ok(CarveHold {
            ledgers: self.frame.ledgers.clone(),
            reservation: Some(reservation),
            caps,
        })
    }
}

impl Drop for Carve {
    fn drop(&mut self) {
        // Held at the start for a turn that never ran: given back uncharged.
        if let Some((reservation, _)) = self
            .first
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = self.frame.ledgers.cancel(&reservation);
        }
    }
}

/// Holds on `frame`'s ledger what it has left of each carved kind.
fn hold_remaining(frame: &FrameLedger) -> Result<(Reservation, Caps), String> {
    let left = frame.ledgers.remaining(frame.node);
    let mut caps = Caps::NONE;
    for kind in CARVED {
        if let Some(n) = left.get(kind) {
            if n == 0 {
                return Err(format!(
                    "the harness frame that starts it has no {} left (a subagent it started \
                     before may hold it until it ends)",
                    kind.name()
                ));
            }
            caps.set(kind, Some(n));
        }
    }
    let held = Amounts {
        tokens: caps.tokens.unwrap_or(0),
        cost: caps.cost.unwrap_or(0),
        model_calls: caps.model_calls.unwrap_or(0),
        ..Amounts::default()
    };
    let reservation = frame
        .ledgers
        .hold(frame.node, held, None)
        .ok_or("the harness frame that starts it has closed")?;
    Ok((reservation, caps))
}

/// One turn's carve: its cap, and the reservation it is charged against.
struct CarveHold {
    ledgers: Ledgers,
    reservation: Option<Reservation>,
    caps: Caps,
}

impl CarveHold {
    /// Charges the frame what the turn spent and gives the rest back.
    fn complete(mut self, spent: Amounts) {
        if let Some(reservation) = self.reservation.take() {
            let _ = self.ledgers.complete(&reservation, spent);
        }
    }
}

impl Drop for CarveHold {
    fn drop(&mut self) {
        // A turn dropped before it completed: what it spent is not known, so all it held is
        // charged (towards "spent more", as Ratio's own ledgers lean).
        if let Some(reservation) = self.reservation.take() {
            let held = reservation.held;
            let _ = self.ledgers.complete(&reservation, held);
        }
    }
}

/// Who names a subagent's harness, which decides what it may name.
#[derive(Debug, Clone, Copy)]
pub enum HarnessNamer<'a> {
    /// The delegating model, through `spawn_agent`'s `harness`: only a package
    /// `harness.offered` lists.
    Model,
    /// An agent file's `harness` field, from the file's `origin` (`user`, `builtin`, `project`,
    /// `plugin:<name>`, `pack:<name>`), with the file's `harness_settings`.
    AgentFile {
        origin: &'a str,
        settings: &'a BTreeMap<String, String>,
    },
}

/// A subagent's harness, resolved.
#[derive(Debug, Clone)]
pub struct SubagentHarness {
    pub harness: Harness,
    /// What the user is told about the selection (settings that were ignored).
    pub notices: Vec<String>,
}

/// Resolves the harness a subagent runs (`spawn_agent`'s `harness`, an agent file's
/// `harness`): the daemon's registry, under `ratio.enabled`, `harness.offered` and the trust of
/// the file that names it. The engine never resolves a package itself.
pub trait SubagentHarnesses: std::fmt::Debug + Send + Sync {
    /// The harness package `name` (without the `ratio:` prefix) as `by` names it.
    ///
    /// # Errors
    ///
    /// Why it is refused: Ratio harnesses off, a package that is unknown, not offered, from a
    /// source that is not trusted, or that has no entry a subagent can start.
    fn resolve(&self, name: &str, by: HarnessNamer<'_>) -> Result<SubagentHarness, String>;
}

/// A scope no wider than `parent` in any dimension: each is the meet of `own` and `parent`,
/// as Ratio's attenuation takes it. The subagent's conversation is its own, so it keeps the
/// main context; it never writes memory (only the root agent's turn does). Its frame is one
/// deeper than the parent's, so a chain of delegations never escapes the depth limit.
///
/// # Errors
///
/// When the parent is already at its depth limit.
pub fn subagent_scope(parent: &Scope, own: &Scope) -> Result<Scope, String> {
    if parent.depth >= parent.max_depth {
        return Err(format!(
            "a subagent harness at frame depth {} passes the depth limit {}",
            parent.depth.saturating_add(1),
            parent.max_depth
        ));
    }
    let mut rules = own.rules.clone();
    // No allow rule the parent lacks; every ask and deny rule the parent has.
    rules.allow.retain(|rule| parent.rules.allow.contains(rule));
    rules.ask.extend(parent.rules.ask.iter().cloned());
    rules.deny.extend(parent.rules.deny.iter().cloned());
    let heap = match (own.heap, parent.heap) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    Ok(Scope {
        tools: own.tools.meet(&parent.tools),
        mode: own.mode.meet(parent.mode),
        rules,
        paths: own.paths.meet(&parent.paths),
        location: own.location.meet(parent.location),
        budget: own.budget.meet(&parent.budget),
        sees: own.sees.meet(parent.sees),
        depth: parent.depth + 1,
        max_depth: own.max_depth.min(parent.max_depth),
        width: own.width.min(parent.width),
        heap,
        attended: own.attended && parent.attended,
        memory_writes: false,
        context: Context::Main,
    })
}

/// How a harness turn ended, for whoever runs the session (an evaluation's result).
#[derive(Debug, Clone, PartialEq)]
pub struct HarnessTurn {
    /// The entry's reply, or the raised error's kind and message.
    pub reply: Result<Reply, (String, String)>,
    pub notices: Vec<String>,
    /// What the program recorded through `eval.label` and `eval.metric`.
    pub record: RunRecord,
    /// The turn's tape, when it was recorded.
    pub tape: Option<String>,
    /// The labels the conversation holds after the turn: the reply's (its value's and the main
    /// conversation's), or the main conversation's when the turn raised.
    pub labels: ::ratio::Labels,
}

/// Told how each turn of a session's harness ended.
pub trait HarnessWatch: std::fmt::Debug + Send + Sync {
    fn turn(&self, turn: &HarnessTurn);
}

/// What a harness turn needs of its agent.
pub(crate) struct AgentSide {
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) spec: String,
    pub(crate) model_id: String,
    pub(crate) client: Arc<dyn ChatClient>,
    pub(crate) local: bool,
    pub(crate) mode: PermissionMode,
    pub(crate) attended: bool,
    pub(crate) gate: Option<Arc<dyn BudgetGate>>,
    /// The turn's change set, for `turn.changes`.
    pub(crate) changes: Option<Arc<dyn crate::turn_changes::ChangeSource>>,
    /// The engine's assembled system prompt for this agent (`context.system_default`).
    pub(crate) system: String,
    /// The user and assistant messages earlier turns left in the conversation.
    pub(crate) history: Vec<ConvMessage>,
    /// The main conversation's reply text, as it streams, and the harness agents' calls.
    pub(crate) text: Option<Arc<dyn TextSink>>,
    pub(crate) observer: Option<Arc<dyn Observer>>,
    /// The tools the agent may call now (its universe after its profile and the variant's
    /// edits): the session frame's tool set, and what a `model.chat` offers.
    pub(crate) tools: Vec<imperium_api::ToolSpec>,
    /// What `session.info` answers.
    pub(crate) info: super::SessionFacts,
    /// The agent's latest plan (`session.plan`).
    pub(crate) plan: Option<Arc<Mutex<Option<imperium_protocol::session::Plan>>>>,
    /// Runs the program's tool calls through the agent's own path.
    pub(crate) dispatcher: Option<Arc<dyn super::Dispatcher>>,
    /// The agent's id, under which its store is kept (`root` for the session's harness).
    pub(crate) agent: String,
    /// For a subagent: the authority of whoever started it (the frame its `spawn_agent` call
    /// ran in, or the delegating agent's own). The subagent's session scope is the meet of its
    /// own and this, never wider.
    pub(crate) parent: Option<Arc<Scope>>,
    /// For a subagent whose package has a `@task` entry: the task it is started with.
    pub(crate) task: Option<super::TaskStart>,
    /// Cancels the turn's evaluation (a cancelled subagent).
    pub(crate) cancel: CancelToken,
    /// For a subagent started from a harness frame: its budget, carved from what that frame
    /// has left, and charged back to it.
    pub(crate) carve: Option<Arc<Carve>>,
}

/// The turn's usage, as the stream charged it, each call told to the observer.
#[derive(Default)]
struct Spent {
    total: Mutex<RatioUsage>,
    /// How many model calls were charged.
    calls: std::sync::atomic::AtomicU64,
    observer: Option<Arc<dyn Observer>>,
}

impl UsageSink for Spent {
    fn charge(&self, _spec: &str, usage: &RatioUsage) {
        let mut total = self.total.lock().unwrap_or_else(PoisonError::into_inner);
        total.input_tokens += usage.input_tokens;
        total.output_tokens += usage.output_tokens;
        total.cost += usage.cost;
    }

    fn charge_model_call(
        &self,
        spec: &str,
        model_id: &str,
        usage: &RatioUsage,
        duration: std::time::Duration,
    ) {
        self.charge(spec, usage);
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(observer) = &self.observer {
            observer.model_call_completed(
                spec,
                model_id,
                usage,
                u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            );
        }
    }
}

/// The session's scope for a harness turn: the agent's permission mode, its tools (none without
/// a dispatcher, but the turn's change set), the main conversation, whether anyone attends and
/// the run's caps.
/// For a subagent it is then narrowed to its parent's authority ([`subagent_scope`]).
fn scope(harness: &Harness, side: &AgentSide) -> Result<Scope, String> {
    let own = authority(
        side.mode,
        side.dispatcher
            .as_ref()
            .map(|_| side.tools.iter().map(|t| t.name.as_str())),
        side.changes.is_some(),
        side.attended,
        harness.cost_cap,
        harness.token_cap,
    );
    match &side.parent {
        Some(parent) => subagent_scope(parent, &own),
        None => Ok(own),
    }
}

/// An agent's authority as a Ratio scope: its permission mode, the tools it may call (`None`:
/// no tools), whether it has the turn's change set, whether anyone attends, and the caps.
pub(crate) fn authority<'a>(
    mode: PermissionMode,
    tools: Option<impl Iterator<Item = &'a str>>,
    changes: bool,
    attended: bool,
    cost_cap: Option<u64>,
    token_cap: Option<u64>,
) -> Scope {
    let mut scope = Scope::session();
    // An unknown mode name falls to the strictest.
    scope.mode = Mode::named(mode.as_str()).unwrap_or(Mode::Plan);
    let mut tools: Vec<&str> = match tools {
        Some(tools) => tools.collect(),
        None => Vec::new(),
    };
    if changes {
        tools.push(crate::turn_changes::TOOL);
    }
    // A name that is not a plain tool name (a pattern) widens nothing: it is left out.
    scope.tools = ToolSet::of(
        tools
            .into_iter()
            .filter(|t| !t.contains(['*', '?']))
            .filter_map(ToolPat::parse),
    );
    scope.attended = attended;
    scope.context = Context::Main;
    scope.location = Location::Any;
    scope.budget.cost = cost_cap;
    scope.budget.tokens = token_cap;
    scope
}

/// Runs one turn of `harness` for the message `text` (or, for a subagent with a task, its
/// `@task` entry).
pub(crate) async fn run(
    harness: &Harness,
    side: AgentSide,
    text: &str,
    index: i64,
) -> (HarnessTurn, Usage) {
    let spent = Arc::new(Spent {
        total: Mutex::default(),
        calls: std::sync::atomic::AtomicU64::new(0),
        observer: side.observer.clone(),
    });
    // A subagent started from a harness frame runs on what that frame has left.
    let carved = side.carve.as_ref().map(|carve| carve.begin()).transpose();
    let scope = carved.and_then(|carved| match scope(harness, &side) {
        Ok(mut scope) => {
            if let Some(carved) = &carved {
                scope.budget = scope.budget.meet(&carved.caps);
            }
            Ok((scope, carved))
        }
        Err(message) => {
            // Nothing ran: the hold is given back uncharged.
            if let Some(carved) = carved {
                carved.complete(Amounts::default());
            }
            Err(message)
        }
    });
    let (scope, carved) = match scope {
        Ok(scope) => scope,
        Err(message) => {
            let turn = HarnessTurn {
                reply: Err(("Denied".to_owned(), message)),
                notices: Vec::new(),
                record: RunRecord::default(),
                tape: None,
                labels: ::ratio::Labels::NONE,
            };
            return (turn, Usage::default());
        }
    };
    let mut config = HostConfig::new(side.runtime.clone(), scope);
    let location = if side.local {
        Location::Local
    } else {
        Location::Cloud
    };
    // What the card says the backend enforces and returns is what the client does (an `ncm:`
    // row, which has no schema route, enforces none).
    let support = side.client.seam_support();
    let ncm = side.spec.starts_with("ncm:");
    let card = Card {
        local: side.local,
        structured: match support.schema {
            Some(_) if ncm => Structured::None,
            Some(imperium_models::Enforced::Native) => Structured::JsonSchema,
            Some(imperium_models::Enforced::Grammar) => Structured::Grammar,
            None => Structured::None,
        },
        logprobs: support.logprobs,
        ..harness.card
    };
    let mut models = vec![ModelEntry {
        name: ROOT_MODEL.to_owned(),
        model_id: side.model_id.clone(),
        spec: side.spec.clone(),
        client: Arc::clone(&side.client),
        location,
        card,
    }];
    let mut aliases = BTreeMap::new();
    aliases.insert("default".to_owned(), ROOT_MODEL.to_owned());
    for (name, other) in &harness.aliases {
        match other {
            None => {
                aliases.insert(name.clone(), ROOT_MODEL.to_owned());
            }
            Some(id) => {
                if !models.iter().any(|m| m.name == *id) {
                    models.push(ModelEntry {
                        name: id.clone(),
                        model_id: id.clone(),
                        spec: side.spec.clone(),
                        client: Arc::clone(&side.client),
                        location,
                        // Its own card: the run's prices and window are its own model's, which
                        // this one is not.
                        card: Card {
                            max_output: None,
                            window: None,
                            prices: None,
                            ..card
                        },
                    });
                }
                aliases.insert(name.clone(), id.clone());
            }
        }
    }
    config.models = models;
    config.aliases = aliases;
    config.gate = side.gate.clone();
    config.usage = Some(spent.clone() as Arc<dyn UsageSink>);
    config.headless = harness.headless;
    config.harness_settings = harness.settings.clone();
    config.changes = side.changes.clone();
    config.system_default = side.system.clone();
    config.history = side.history.clone();
    // Only the packages Imperium ships and the user's own may replace the system prompt.
    config.entry_package = harness.program.name.clone();
    config.entry_may_replace = matches!(harness.source.as_str(), "std" | "user (shipped)" | "user");
    config.text = side.text.clone();
    config.observer = side.observer.clone();
    config.dispatcher = side.dispatcher.clone();
    config.redact_key = Some(harness.keys.redact());
    config.tool_specs = side.tools.clone();
    config.info = side.info.clone();
    config.plan = side.plan.clone();
    let host = RatioHost::new(config);
    let input = match side.task.clone() {
        Some(task) => EntryInput::Task(task),
        None => EntryInput::Turn(TurnInput {
            message: text.to_owned(),
            index,
            resumed: false,
        }),
    };
    let mut opened = Vec::new();
    let store = {
        let mut slot = harness.store.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            match AgentStore::open(&harness.keys, Arc::clone(&harness.journal), &side.agent) {
                Ok((store, notice)) => {
                    opened.extend(notice);
                    *slot = Some(store);
                }
                Err(message) => opened.push(format!("the harness has no store: {message}")),
            }
        }
        slot.as_ref().map(AgentStore::store)
    };
    let tape = harness.tape.as_ref().map(|tape| match tape {
        HarnessTape::Record => TapeMode::Record {
            key: harness.keys.tape(),
        },
        HarnessTape::Replay(text) => TapeMode::Replay {
            tape: text.clone(),
            key: harness.keys.tape(),
        },
    });
    // Dropped with the turn (its task aborted, its session gone): the evaluation is cancelled,
    // as an explicit cancellation of the token would.
    let mut cancel_on_drop = CancelOnDrop(Some(side.cancel.clone()));
    let outcome = super::run_entry(
        &host,
        &harness.program,
        &input,
        harness.limits,
        side.cancel.clone(),
        TurnExtras { store, tape },
    )
    .await;
    cancel_on_drop.disarm();
    let mut turn = match outcome {
        Ok(outcome) => HarnessTurn {
            labels: match &outcome.reply {
                Ok(reply) => reply.labels | host.main_labels(),
                Err(_) => host.main_labels(),
            },
            reply: outcome.reply,
            notices: outcome.notices,
            record: host.run_record(),
            tape: outcome.tape,
        },
        Err(message) => HarnessTurn {
            labels: host.main_labels(),
            reply: Err(("Invalid".to_owned(), message)),
            notices: host.take_notices(),
            record: host.run_record(),
            tape: None,
        },
    };
    // After every turn, completed or not: the store's records as one batch.
    if let Some(store) = harness
        .store
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        && let Err(message) = store.commit()
    {
        turn.notices
            .push(format!("the harness's state was not journalled: {message}"));
    }
    opened.append(&mut turn.notices);
    turn.notices = opened;
    if let Some(watch) = &harness.watch {
        watch.turn(&turn);
    }
    let calls = spent.calls.load(std::sync::atomic::Ordering::Relaxed);
    let spent = *spent.total.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(carved) = carved {
        carved.complete(Amounts {
            tokens: spent.input_tokens.saturating_add(spent.output_tokens),
            cost: spent.cost,
            model_calls: calls,
            ..Amounts::default()
        });
    }
    let usage = Usage {
        prompt_tokens: spent.input_tokens,
        completion_tokens: spent.output_tokens,
        cached_tokens: 0,
        charged: None,
        cost_unknown: false,
    };
    (turn, usage)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ::ratio::frame::{Dimension, Folder, FrameKind, Paths, Sees, SeesItem, check_within};

    use super::*;

    /// Ratio's own check of a frame against its parent's record. The subagent's conversation is
    /// its own, never its parent's, so the one dimension not compared is the context.
    fn within(parent: &Scope, child: &Scope) -> Result<(), Dimension> {
        let mut child = child.clone();
        child.context = Context::Fresh;
        check_within(parent, &child, FrameKind::Harness)
    }

    fn tools(names: &[&str]) -> ToolSet {
        ToolSet::of(names.iter().filter_map(|n| ToolPat::parse(n)))
    }

    fn rules(allow: &[&str], ask: &[&str], deny: &[&str]) -> ::ratio::frame::Rules {
        let set = |r: &[&str]| r.iter().map(|r| Arc::from(*r)).collect::<BTreeSet<_>>();
        ::ratio::frame::Rules {
            allow: set(allow),
            ask: set(ask),
            deny: set(deny),
        }
    }

    /// A parent narrowed in every dimension a frame can be.
    fn narrow() -> Scope {
        let mut scope = Scope::session();
        scope.tools = tools(&["read_file", "grep"]);
        scope.mode = Mode::Plan;
        scope.rules = rules(&["read_file"], &["grep"], &["run_command"]);
        scope.paths = Paths::Within([Folder::parse("/work").unwrap()].into_iter().collect());
        scope.location = Location::Local;
        scope.budget.tokens = Some(1_000);
        scope.budget.cost = Some(50);
        scope.sees = Sees::NONE.with(SeesItem::Turn);
        scope.depth = 2;
        scope.max_depth = 4;
        scope.width = 3;
        scope.heap = Some(1 << 20);
        scope.attended = false;
        scope.memory_writes = false;
        scope.context = Context::Fresh;
        scope
    }

    fn parents() -> Vec<Scope> {
        let session = Scope::session();
        let native = authority(
            PermissionMode::Default,
            Some(["read_file", "write_file", "spawn_agent"].into_iter()),
            true,
            true,
            Some(10),
            None,
        );
        vec![session, native, narrow()]
    }

    /// What a subagent's own authority can be: the widest scope, an agent's, and one wider than
    /// the narrow parent in every dimension.
    fn owns() -> Vec<Scope> {
        let mut wide = Scope::session();
        wide.rules = rules(&["read_file", "run_command", "write_file"], &[], &[]);
        let agent = authority(
            PermissionMode::Full,
            Some(["read_file", "write_file", "run_command", "grep"].into_iter()),
            true,
            true,
            None,
            Some(1_000_000),
        );
        vec![Scope::session(), wide, agent, narrow()]
    }

    /// RatioHost stage 6: a subagent's session scope is never wider than the authority of
    /// whoever started it, whatever its own is, and never writes memory.
    #[test]
    fn a_subagents_scope_is_never_wider_than_its_parents() {
        for parent in parents() {
            for own in owns() {
                let child = subagent_scope(&parent, &own).unwrap();
                assert_eq!(within(&parent, &child), Ok(()), "{parent:?}\n{own:?}");
                assert!(!child.memory_writes);
                assert_eq!(child.context, Context::Main);
            }
        }
        // The narrow parent's caps carry over to a subagent that has none of its own.
        let child = subagent_scope(&narrow(), &Scope::session()).unwrap();
        assert_eq!(child.budget.tokens, Some(1_000));
        assert_eq!(child.budget.cost, Some(50));
        assert_eq!(child.mode, Mode::Plan);
        assert!(!child.tools.allows("write_file"));
        assert!(!child.attended);
        assert_eq!(child.depth, 3);
    }

    /// The twin: the same check fails for a child widened in any one dimension, so the test
    /// above would catch a scope that let one through.
    #[test]
    fn a_child_widened_in_any_dimension_fails_the_check() {
        let parent = narrow();
        let child = subagent_scope(&parent, &Scope::session()).unwrap();
        type Widen = fn(&mut Scope);
        let widenings: [(Dimension, Widen); 11] = [
            (Dimension::Tools, |s| s.tools = ToolSet::all()),
            (Dimension::Mode, |s| s.mode = Mode::Full),
            (Dimension::Rules, |s| s.rules.deny.clear()),
            (Dimension::Paths, |s| s.paths = Paths::Any),
            (Dimension::Location, |s| s.location = Location::Any),
            (Dimension::Sees, |s| s.sees = Sees::ALL),
            (Dimension::Depth, |s| s.depth -= 1),
            (Dimension::Width, |s| s.width += 1),
            (Dimension::Heap, |s| s.heap = None),
            (Dimension::Attended, |s| s.attended = true),
            (Dimension::Budget(::ratio::frame::BudgetKind::Tokens), |s| {
                s.budget.tokens = None
            }),
        ];
        for (dimension, widen) in widenings {
            let mut wider = child.clone();
            widen(&mut wider);
            assert_eq!(within(&parent, &wider), Err(dimension));
        }
    }

    /// A parent at its depth limit starts no subagent harness: a chain of delegations never
    /// escapes the limit.
    #[test]
    fn a_parent_at_its_depth_limit_starts_no_subagent() {
        let mut parent = narrow();
        parent.depth = parent.max_depth;
        let refused = subagent_scope(&parent, &Scope::session()).unwrap_err();
        assert!(refused.contains("depth limit"), "{refused}");
    }

    /// A frame's ledger with `tokens` as its cap, and a child frame under it (where the
    /// `spawn_agent` call is made).
    fn frame(tokens: u64) -> (FrameLedger, NodeId) {
        let caps = Caps {
            tokens: Some(tokens),
            ..Caps::NONE
        };
        let (ledgers, root) = Ledgers::new(caps, 4);
        let node = ledgers.open(root, Caps::NONE, 4).unwrap();
        (FrameLedger { ledgers, node }, root)
    }

    /// What a child spends, as a turn charges it.
    fn spend(carve: &Carve, tokens: u64) -> Caps {
        let hold = carve.begin().unwrap();
        let caps = hold.caps;
        hold.complete(Amounts {
            tokens,
            ..Amounts::default()
        });
        caps
    }

    /// Two children of a frame capped at C together spend at most C: the first holds what the
    /// frame has left while it runs, so the second is refused then, and after the first is
    /// charged what it spent the second gets only the rest.
    #[test]
    fn two_children_of_a_capped_frame_together_spend_at_most_its_cap() {
        let (frame, root) = frame(50);
        let first = Carve::at_spawn(frame.clone()).unwrap();
        let refused = Carve::at_spawn(frame.clone()).unwrap_err();
        assert!(refused.contains("no tokens left"), "{refused}");
        assert_eq!(spend(&first, 30).tokens, Some(50));
        let second = Carve::at_spawn(frame.clone()).unwrap();
        // Each child spends all of its carve.
        assert_eq!(spend(&second, 20).tokens, Some(20));
        assert_eq!(frame.ledgers.spent(root).tokens, 50);
        // A later turn of either gets nothing: the frame is spent.
        assert!(first.begin().is_err());
    }

    /// A frame that has spent 49 of its 50 tokens gives a child at most 1.
    #[test]
    fn a_frame_that_spent_49_of_50_gives_a_child_at_most_1() {
        let (frame, root) = frame(50);
        let used = frame
            .ledgers
            .hold(
                frame.node,
                Amounts {
                    tokens: 49,
                    ..Amounts::default()
                },
                None,
            )
            .unwrap();
        frame
            .ledgers
            .complete(
                &used,
                Amounts {
                    tokens: 49,
                    ..Amounts::default()
                },
            )
            .unwrap();
        let carve = Carve::at_spawn(frame.clone()).unwrap();
        assert_eq!(spend(&carve, 1).tokens, Some(1));
        assert_eq!(frame.ledgers.spent(root).tokens, 50);
    }

    /// A subagent refused or ended before its first turn holds nothing; a turn dropped before
    /// it completed is charged all it held.
    #[test]
    fn an_unused_carve_is_given_back_and_a_dropped_turn_charged_in_full() {
        let (frame, root) = frame(50);
        drop(Carve::at_spawn(frame.clone()).unwrap());
        assert_eq!(frame.ledgers.reserved(root).tokens, 0);
        assert_eq!(frame.ledgers.spent(root).tokens, 0);
        let carve = Carve::at_spawn(frame.clone()).unwrap();
        drop(carve.begin().unwrap());
        assert_eq!(frame.ledgers.spent(root).tokens, 50);
    }

    /// A child's session scope is capped at its carve, below the frame's own cap.
    #[test]
    fn a_childs_budget_is_its_carve() {
        let (frame, _) = frame(50);
        let mut parent = Scope::session();
        parent.budget.tokens = Some(50);
        let carve = Carve::at_spawn(frame).unwrap();
        let hold = carve.begin().unwrap();
        let mut child = subagent_scope(&parent, &Scope::session()).unwrap();
        child.budget = child.budget.meet(&hold.caps);
        assert_eq!(child.budget.tokens, Some(50));
        hold.complete(Amounts {
            tokens: 10,
            ..Amounts::default()
        });
        let hold = carve.begin().unwrap();
        assert_eq!(hold.caps.tokens, Some(40));
        hold.complete(Amounts::default());
    }

    /// A run's cancellation entry goes when the run does, and only its own: one registered
    /// since under the same id stays.
    #[test]
    fn a_cancel_entry_removes_only_itself() {
        let map = Mutex::new(std::collections::HashMap::new());
        let old = CancelEntry::register(&map, "t1", CancelToken::new());
        let new = CancelEntry::register(&map, "t1", CancelToken::new());
        drop(old);
        assert!(lock_map(&map).contains_key("t1"));
        drop(new);
        assert!(lock_map(&map).is_empty());
    }

    fn lock_map<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A turn that completes leaves its token alone; one dropped first cancels it.
    #[test]
    fn only_a_dropped_turn_cancels_its_token() {
        let token = CancelToken::new();
        let mut guard = CancelOnDrop(Some(token.clone()));
        guard.disarm();
        drop(guard);
        assert!(!token.is_cancelled());
        drop(CancelOnDrop(Some(token.clone())));
        assert!(token.is_cancelled());
    }
}
