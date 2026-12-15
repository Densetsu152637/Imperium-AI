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
use imperium_api::Priority;
use imperium_api::{PermissionMode, Usage};
use imperium_protocol::session::SessionEvent;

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

/// A running harness subagent's run, by its id: its cancellation and the authority it runs
/// within.
pub(crate) type RunEntries = Mutex<std::collections::HashMap<String, RunEntry>>;

/// One harness subagent run in [`RunEntries`].
pub(crate) struct RunEntry {
    seq: u64,
    pub(crate) token: CancelToken,
    /// The authority its run may not exceed (its parent's, met with whoever resumed it).
    pub(crate) parent: Arc<Scope>,
}

/// Removes a running harness subagent's cancellation from the session's map when dropped, so a
/// run that ends any way (its task aborted included) leaves no entry a later cancellation would
/// reach. Only its own entry: one registered since under the same id stays.
pub(crate) struct CancelEntry<'a> {
    map: &'a RunEntries,
    id: String,
    seq: u64,
}

impl<'a> CancelEntry<'a> {
    /// Registers `token` as `id`'s cancellation until the entry is dropped.
    pub(crate) fn register(
        map: &'a RunEntries,
        id: &str,
        token: CancelToken,
        parent: Arc<Scope>,
    ) -> CancelEntry<'a> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        map.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned(), RunEntry { seq, token, parent });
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
        if map.get(&self.id).is_some_and(|entry| entry.seq == self.seq) {
            map.remove(&self.id);
        }
    }
}

/// The budget kinds a harness subagent's budget is carved in from the frame that started it:
/// what its model calls spend, which its turn counts.
const CARVED: [BudgetKind; 3] = [BudgetKind::Tokens, BudgetKind::Cost, BudgetKind::ModelCalls];

/// The most shares a frame's remaining budget is split into for a subagent's turn without a
/// budget of its own: its share is what the frame has left over min(width, this), so a frame
/// with little left (8 model calls under the default width 16) still funds one.
const MAX_SHARES: u64 = 4;

/// Held while a turn reads what a frame has left and holds its carve, so carves made at once
/// never see the same remainder (Ratio's own admissions are outside it: see `docs/05`).
static CARVING: Mutex<()> = Mutex::new(());

/// The budget ledger of the harness frame a tool call was made in (Ratio's own, for the
/// evaluation that made it), so a subagent the call starts is charged to that frame.
#[derive(Debug, Clone)]
pub struct FrameLedger {
    pub ledgers: Ledgers,
    pub node: NodeId,
    /// The frame's width limit: by default a subagent's turn takes this share of what the
    /// frame has left.
    pub width: u32,
}

/// The frame a harness subagent's run (its turns until it reports) is charged to: the frame of
/// the call that started or resumed it, and whether a carved kind was capped on that frame's
/// path when the call was made (a frame that closed since keeps the answer).
#[derive(Debug, Clone)]
pub struct RunFrame {
    ledger: FrameLedger,
    capped: bool,
}

impl RunFrame {
    #[must_use]
    pub fn new(ledger: FrameLedger) -> RunFrame {
        let left = ledger.ledgers.remaining(ledger.node);
        let capped = CARVED.iter().any(|&kind| left.get(kind).is_some());
        RunFrame { ledger, capped }
    }
}

/// The amount of `kind` in `amounts`.
fn amount(amounts: &Amounts, kind: BudgetKind) -> u64 {
    match kind {
        BudgetKind::Tokens => amounts.tokens,
        BudgetKind::Cost => amounts.cost,
        BudgetKind::ModelCalls => amounts.model_calls,
        BudgetKind::Steps => amounts.steps,
        BudgetKind::ToolCalls => amounts.tool_calls,
        BudgetKind::Wall => 0,
    }
}

/// A harness subagent's budget: what `spawn_agent`'s `budget` gave it for its whole life, and
/// what it has spent of that. Each turn runs capped at the least of what it has left of that
/// budget and its share of what the frame charged for the turn has left (by default
/// `1 / width` of it), holds that on the frame's ledger (and its ancestors') while it runs,
/// and is charged what it spent when it ends, the rest given back. A frame's children
/// together never spend more than its cap, several can run at once, and the frame keeps budget
/// for its own calls. Nothing is held when no carved kind is capped on the frame's path.
#[derive(Debug, Default)]
pub struct Carve {
    given: Caps,
    spent: Mutex<Amounts>,
}

impl Carve {
    /// A carve of `given` (only its tokens, cost and model calls count; `Caps::NONE`: no budget
    /// of its own, only a share of each frame it runs under).
    #[must_use]
    pub fn new(given: Caps) -> Carve {
        Carve {
            given,
            spent: Mutex::default(),
        }
    }

    /// Whether a subagent started now from `frame` gets a budget it can run on.
    ///
    /// # Errors
    ///
    /// The budget asks for more than the frame has left, or the frame has too little left for
    /// a share.
    pub fn check(&self, frame: Option<&RunFrame>) -> Result<(), String> {
        if let Some(frame) = frame.filter(|frame| frame.capped) {
            let left = frame.ledger.ledgers.remaining(frame.ledger.node);
            for kind in CARVED {
                if let (Some(given), Some(left)) = (self.given.get(kind), left.get(kind))
                    && given > left
                {
                    return Err(format!(
                        "its budget asks for {given} {} and the frame has {left} left",
                        kind.name()
                    ));
                }
            }
        }
        self.plan(frame).map(|_| ())
    }

    /// The caps one turn charged to `frame` runs with.
    fn plan(&self, frame: Option<&RunFrame>) -> Result<Caps, String> {
        let spent = *self.spent.lock().unwrap_or_else(PoisonError::into_inner);
        let left = frame
            .filter(|frame| frame.capped)
            .map(|frame| frame.ledger.ledgers.remaining(frame.ledger.node));
        let shares = frame.map_or(MAX_SHARES, |frame| {
            u64::from(frame.ledger.width).clamp(1, MAX_SHARES)
        });
        let mut caps = Caps::NONE;
        for kind in CARVED {
            let own = self
                .given
                .get(kind)
                .map(|given| given.saturating_sub(amount(&spent, kind)));
            if own == Some(0) {
                return Err(format!("it has spent its budget of {}", kind.name()));
            }
            let share = left.and_then(|left| left.get(kind)).map(|left| match own {
                // A budget of its own is taken whole, within what the frame has left.
                Some(own) => own.min(left),
                None => left / shares,
            });
            if share == Some(0) {
                return Err(format!(
                    "the harness frame it is charged to has too little {} left for a subagent's \
                     share",
                    kind.name()
                ));
            }
            caps.set(kind, share.or(own));
        }
        Ok(caps)
    }

    /// The budget for one turn charged to `frame`: held on the frame's ledger when a carved
    /// kind is capped there.
    fn begin(self: &Arc<Self>, frame: Option<&RunFrame>) -> Result<CarveHold, String> {
        // What is left is read and the carve held as one step.
        let _carving = CARVING.lock().unwrap_or_else(PoisonError::into_inner);
        let caps = self.plan(frame)?;
        let held = match frame.filter(|frame| frame.capped) {
            Some(frame) => {
                let amounts = Amounts {
                    tokens: caps.tokens.unwrap_or(0),
                    cost: caps.cost.unwrap_or(0),
                    model_calls: caps.model_calls.unwrap_or(0),
                    ..Amounts::default()
                };
                let reservation = frame
                    .ledger
                    .ledgers
                    .hold(frame.ledger.node, amounts, None)
                    .ok_or(
                        "the harness frame it is charged to has closed; resume it from a frame \
                         that is running",
                    )?;
                Some((frame.ledger.ledgers.clone(), reservation))
            }
            None => None,
        };
        Ok(CarveHold {
            carve: Arc::clone(self),
            held,
            caps,
            done: false,
        })
    }
}

/// A turn's charge, as its own run and the carve count it.
fn add(spent: &mut Amounts, more: &Amounts) {
    spent.tokens = spent.tokens.saturating_add(more.tokens);
    spent.cost = spent.cost.saturating_add(more.cost);
    spent.model_calls = spent.model_calls.saturating_add(more.model_calls);
}

/// One turn's carve: its cap, and the reservation it is charged against.
struct CarveHold {
    carve: Arc<Carve>,
    held: Option<(Ledgers, Reservation)>,
    caps: Caps,
    /// Charged already.
    done: bool,
}

impl CarveHold {
    /// Charges what the turn spent (to the frame and to the subagent's own budget) and gives
    /// the rest back.
    fn complete(mut self, spent: Amounts) {
        self.charge(Some(spent));
    }

    /// `None`: what the turn spent is not known, so all it held is charged.
    fn charge(&mut self, spent: Option<Amounts>) {
        let held = self.held.take();
        let spent =
            spent.unwrap_or_else(|| held.as_ref().map_or_else(Amounts::default, |(_, r)| r.held));
        if let Some((ledgers, reservation)) = held {
            let _ = ledgers.complete(&reservation, spent);
        }
        add(
            &mut self
                .carve
                .spent
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            &spent,
        );
        self.done = true;
    }
}

impl Drop for CarveHold {
    fn drop(&mut self) {
        // A turn dropped before it completed (towards "spent more", as Ratio's own ledgers
        // lean).
        if !self.done {
            self.charge(None);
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
    Ok(Scope {
        depth: parent.depth + 1,
        memory_writes: false,
        context: Context::Main,
        ..scope_meet(own, parent)
    })
}

/// The meet of two scopes in every dimension Ratio attenuates: what both allow. The deeper
/// depth is kept, and `a`'s context.
#[must_use]
pub fn scope_meet(a: &Scope, b: &Scope) -> Scope {
    let mut rules = a.rules.clone();
    // No allow rule `b` lacks; every ask and deny rule `b` has.
    rules.allow.retain(|rule| b.rules.allow.contains(rule));
    rules.ask.extend(b.rules.ask.iter().cloned());
    rules.deny.extend(b.rules.deny.iter().cloned());
    let heap = match (a.heap, b.heap) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    };
    Scope {
        tools: a.tools.meet(&b.tools),
        mode: a.mode.meet(b.mode),
        rules,
        paths: a.paths.meet(&b.paths),
        location: a.location.meet(b.location),
        budget: a.budget.meet(&b.budget),
        sees: a.sees.meet(b.sees),
        depth: a.depth.max(b.depth),
        max_depth: a.max_depth.min(b.max_depth),
        width: a.width.min(b.width),
        heap,
        attended: a.attended && b.attended,
        memory_writes: a.memory_writes && b.memory_writes,
        context: a.context,
    }
}

/// Whether a frame of scope `caller` may send a running harness subagent a message
/// (`queue_agent`, `steer_agent`): only when the subagent's run is no wider than the caller in
/// any dimension (its parent's authority within the caller's; depth, context and memory
/// writes, which a subagent's own frame sets, are not compared).
///
/// # Errors
///
/// The first dimension in which the subagent's run is wider.
pub fn within_caller(caller: &Scope, parent: &Scope) -> Result<(), String> {
    let mut run = parent.clone();
    run.depth = caller.depth;
    run.memory_writes = false;
    run.context = Context::Fresh;
    ::ratio::frame::check_within(caller, &run, ::ratio::frame::FrameKind::Block)
        .map_err(|dimension| format!("its run is wider than this frame in {dimension:?}"))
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
    /// The run's own model, and the runtime every model call of the turn goes through.
    pub(crate) model: crate::ResolvedModel,
    pub(crate) model_runtime: Arc<crate::runtime::ModelRuntime>,
    /// How the turn's model calls are made: the agent's holder to a local model, its queue
    /// priority, and where the runtime's events go.
    pub(crate) holder: String,
    pub(crate) priority: Priority,
    pub(crate) emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
    /// The models the program's alias ids resolve to (through the session's model table), by
    /// id. An id not in it stays at the run's own endpoint.
    pub(crate) alias_models: BTreeMap<String, crate::ResolvedModel>,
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
    /// For a harness subagent: its budget, and the frame its turn is charged to.
    pub(crate) carve: Option<TurnCarve>,
}

/// The card of an alias that resolved to a model of its own: the run's card with that model's
/// prices (micro-units of money per million tokens) and window.
fn alias_card(model: &crate::ResolvedModel, run: Card) -> Card {
    let micros = |usd: f64| (usd * 1_000_000.0).round().max(0.0) as u64;
    Card {
        max_output: None,
        window: model.context_window,
        prices: model.pricing.as_ref().map(|p| ::ratio::frame::Prices {
            input: micros(p.input_usd_per_mtok),
            output: micros(p.output_usd_per_mtok),
        }),
        local: model.local,
        ..run
    }
}

/// A harness subagent's budget for one turn: its own carve, and the frame of its run.
pub(crate) struct TurnCarve {
    pub(crate) carve: Arc<Carve>,
    pub(crate) frame: Option<RunFrame>,
}

/// The turn's usage, as the stream charged it.
#[derive(Default)]
struct Spent {
    total: Mutex<RatioUsage>,
    /// How many model calls were charged.
    calls: std::sync::atomic::AtomicU64,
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
        _model_id: &str,
        usage: &RatioUsage,
        _duration: std::time::Duration,
    ) {
        self.charge(spec, usage);
        // The call's `ModelCallCompleted` is the runtime's, told as the call ends.
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
    });
    // A subagent started from a harness frame runs on what that frame has left.
    let carved = side
        .carve
        .as_ref()
        .map(|turn| turn.carve.begin(turn.frame.as_ref()))
        .transpose();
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
    // What the card says the backend enforces and returns is what the client does (an `ncm:`
    // row, which has no schema route, enforces none).
    let support = side.model_runtime.seam_support(&side.model);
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
    let entry = |name: &str, model: &crate::ResolvedModel, card: Card| {
        ModelEntry::new(name, model.clone(), Arc::clone(&side.model_runtime), card).calling_as(
            &side.agent,
            &side.holder,
            side.priority,
            Arc::clone(&side.emit),
        )
    };
    let mut models = vec![entry(ROOT_MODEL, &side.model, card)];
    let mut aliases = BTreeMap::new();
    aliases.insert("default".to_owned(), ROOT_MODEL.to_owned());
    for (name, other) in &harness.aliases {
        match other {
            None => {
                aliases.insert(name.clone(), ROOT_MODEL.to_owned());
            }
            Some(id) => {
                if !models.iter().any(|m| m.name == *id) {
                    models.push(match side.alias_models.get(id) {
                        // A model of the session's table: its own endpoint, prices and window.
                        Some(model) => entry(id, model, alias_card(model, card)),
                        // Pinned to the run's own endpoint (a headless run's alias), with
                        // another model id. Its card is its own: the run's prices and window
                        // are the run's model's, which this one is not.
                        None => {
                            let pinned = crate::ResolvedModel {
                                model: id.clone(),
                                ..side.model.clone()
                            };
                            entry(
                                id,
                                &pinned,
                                Card {
                                    max_output: None,
                                    window: None,
                                    prices: None,
                                    ..card
                                },
                            )
                        }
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

    /// A frame's ledger with `tokens` as its cap and this width, and a child frame under it
    /// (where the `spawn_agent` call is made).
    fn frame(tokens: Option<u64>, width: u32) -> (RunFrame, NodeId) {
        let caps = Caps {
            tokens,
            ..Caps::NONE
        };
        let (ledgers, root) = Ledgers::new(caps, 4);
        let node = ledgers.open(root, Caps::NONE, 4).unwrap();
        let ledger = FrameLedger {
            ledgers,
            node,
            width,
        };
        (RunFrame::new(ledger), root)
    }

    fn tokens(n: u64) -> Amounts {
        Amounts {
            tokens: n,
            ..Amounts::default()
        }
    }

    /// A model call the frame makes itself (a local model, so it is priced).
    fn model_call() -> ::ratio::frame::ModelCall {
        ::ratio::frame::ModelCall {
            input: 10,
            max_tokens: Some(10),
            card: Card {
                max_output: Some(10),
                window: None,
                prices: None,
                local: true,
                structured: Structured::None,
                logprobs: false,
            },
            min_reply: 1,
        }
    }

    /// Two children of a frame capped at C run at once, each holding its share of what is left
    /// (C / width, then half the rest), and together spend at most C even when each spends all
    /// it holds; the frame keeps budget for its own model call while they run.
    #[test]
    fn parallel_children_of_a_capped_frame_together_spend_at_most_its_cap() {
        let (frame, root) = frame(Some(400), 2);
        let (a, b) = (Arc::new(Carve::default()), Arc::new(Carve::default()));
        a.check(Some(&frame)).unwrap();
        b.check(Some(&frame)).unwrap();
        let first = a.begin(Some(&frame)).unwrap();
        let second = b.begin(Some(&frame)).unwrap();
        assert_eq!(first.caps.tokens, Some(200));
        assert_eq!(second.caps.tokens, Some(100));
        // The parent's own call is admitted while both hold their carves.
        match frame
            .ledger
            .ledgers
            .admit_model(frame.ledger.node, &model_call())
        {
            ::ratio::frame::Admission::Admitted(r) => {
                frame.ledger.ledgers.cancel(&r).unwrap();
            }
            other => panic!("the parent's call was not admitted: {other:?}"),
        }
        first.complete(tokens(200));
        second.complete(tokens(100));
        assert!(frame.ledger.ledgers.spent(root).tokens <= 400);
        assert_eq!(a.spent.lock().unwrap().tokens, 200);
    }

    /// A frame that has spent 49 of its 50 tokens gives a child at most 1, and one with
    /// nothing left for a share refuses the spawn.
    #[test]
    fn a_frame_that_spent_49_of_50_gives_a_child_at_most_1() {
        let (frame, root) = frame(Some(50), 1);
        let used = frame
            .ledger
            .ledgers
            .hold(frame.ledger.node, tokens(49), None)
            .unwrap();
        frame.ledger.ledgers.complete(&used, tokens(49)).unwrap();
        let carve = Arc::new(Carve::default());
        let hold = carve.begin(Some(&frame)).unwrap();
        assert_eq!(hold.caps.tokens, Some(1));
        hold.complete(tokens(1));
        assert_eq!(frame.ledger.ledgers.spent(root).tokens, 50);
        let refused = Carve::default().check(Some(&frame)).unwrap_err();
        assert!(refused.contains("too little tokens left"), "{refused}");
    }

    /// `spawn_agent`'s `budget` caps the child for its whole life, within what the frame has
    /// left: one asking for more than that is refused, and each turn runs on what is left of it.
    #[test]
    fn a_given_budget_caps_the_child_for_its_life() {
        let (frame, _) = frame(Some(1_000), 16);
        let asks = |n| {
            Arc::new(Carve::new(Caps {
                tokens: Some(n),
                ..Caps::NONE
            }))
        };
        let refused = asks(2_000).check(Some(&frame)).unwrap_err();
        assert!(refused.contains("asks for 2000 tokens"), "{refused}");
        let carve = asks(300);
        carve.check(Some(&frame)).unwrap();
        let hold = carve.begin(Some(&frame)).unwrap();
        assert_eq!(hold.caps.tokens, Some(300));
        hold.complete(tokens(250));
        // A later turn, resumed by the user (no frame): what is left of its own budget.
        let hold = carve.begin(None).unwrap();
        assert_eq!(hold.caps.tokens, Some(50));
        hold.complete(tokens(50));
        let spent = carve.begin(None).err().unwrap();
        assert!(spent.contains("spent its budget"), "{spent}");
    }

    /// Nothing is held for a frame whose path caps no carved kind, even once it has closed (a
    /// harness root's turn that ended); a capped frame that closed refuses a further turn.
    #[test]
    fn an_uncapped_frame_holds_nothing_and_a_closed_capped_one_refuses() {
        let (open, _) = frame(None, 16);
        open.ledger.ledgers.close(open.ledger.node);
        let carve = Arc::new(Carve::default());
        let hold = carve.begin(Some(&open)).unwrap();
        assert!(hold.held.is_none());
        assert_eq!(hold.caps, Caps::NONE);
        hold.complete(tokens(5));
        let (capped, _) = frame(Some(100), 2);
        capped.ledger.ledgers.close(capped.ledger.node);
        let refused = carve.begin(Some(&capped)).err().unwrap();
        assert!(refused.contains("has closed"), "{refused}");
    }

    /// A turn dropped before it completed is charged all it held; nothing else is held.
    #[test]
    fn a_dropped_turn_is_charged_in_full() {
        let (frame, root) = frame(Some(400), 4);
        let carve = Arc::new(Carve::default());
        drop(carve.begin(Some(&frame)).unwrap());
        assert_eq!(frame.ledger.ledgers.spent(root).tokens, 100);
        assert_eq!(frame.ledger.ledgers.reserved(root).tokens, 0);
    }

    /// Carves made at once never see the same remainder: what all of them hold together stays
    /// within what the frame had left.
    #[test]
    fn concurrent_carves_hold_no_more_than_the_frame_has_left() {
        let (frame, _) = frame(Some(1_000), 1);
        let frame = Arc::new(frame);
        let start = Arc::new(std::sync::Barrier::new(8));
        let holds: Vec<_> = (0..8)
            .map(|_| {
                let (frame, start) = (Arc::clone(&frame), Arc::clone(&start));
                std::thread::spawn(move || {
                    start.wait();
                    Arc::new(Carve::default()).begin(Some(&frame)).ok()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        let held: u64 = holds
            .iter()
            .flatten()
            .filter_map(|hold| hold.held.as_ref())
            .map(|(_, reservation)| reservation.held.tokens)
            .sum();
        assert!(held <= 1_000, "held {held} of 1000");
        // Width 1: the first takes all of it, and every other is refused.
        assert_eq!(holds.iter().flatten().count(), 1);
        for hold in holds.into_iter().flatten() {
            hold.complete(Amounts::default());
        }
    }

    /// A frame's share is over min(width, 4): one with 8 model calls under the default width
    /// 16 still starts a subagent without a budget, which gets 2.
    #[test]
    fn a_share_is_over_at_most_4() {
        let caps = Caps {
            model_calls: Some(8),
            ..Caps::NONE
        };
        let (ledgers, root) = Ledgers::new(caps, 16);
        let node = ledgers.open(root, Caps::NONE, 16).unwrap();
        let frame = RunFrame::new(FrameLedger {
            ledgers,
            node,
            width: ::ratio::frame::DEFAULT_WIDTH,
        });
        let carve = Arc::new(Carve::default());
        carve.check(Some(&frame)).unwrap();
        let hold = carve.begin(Some(&frame)).unwrap();
        assert_eq!(hold.caps.model_calls, Some(2));
        hold.complete(Amounts::default());
    }

    /// A frame sends a running harness subagent nothing when the subagent's run is wider than
    /// the frame (here: attended, or able to reach a hosted model, where the frame is not).
    #[test]
    fn a_narrower_frame_cannot_reach_a_wider_run() {
        let run = Scope::session();
        assert!(within_caller(&Scope::session(), &run).is_ok());
        let mut unattended = Scope::session();
        unattended.attended = false;
        let refused = within_caller(&unattended, &run).unwrap_err();
        assert!(refused.contains("Attended"), "{refused}");
        let mut local = Scope::session();
        local.location = Location::Local;
        let refused = within_caller(&local, &run).unwrap_err();
        assert!(refused.contains("Location"), "{refused}");
        // A run already within the frame is reached.
        assert!(within_caller(&local, &scope_meet(&run, &local)).is_ok());
    }

    /// A child's session scope is capped at its carve, below the frame's own cap.
    #[test]
    fn a_childs_budget_is_its_carve() {
        let (frame, _) = frame(Some(400), 2);
        let mut parent = Scope::session();
        parent.budget.tokens = Some(400);
        let carve = Arc::new(Carve::default());
        let hold = carve.begin(Some(&frame)).unwrap();
        let mut child = subagent_scope(&parent, &Scope::session()).unwrap();
        child.budget = child.budget.meet(&hold.caps);
        assert_eq!(child.budget.tokens, Some(200));
        hold.complete(Amounts::default());
    }

    /// A run's cancellation entry goes when the run does, and only its own: one registered
    /// since under the same id stays.
    #[test]
    fn a_cancel_entry_removes_only_itself() {
        let map = Mutex::new(std::collections::HashMap::new());
        let parent = Arc::new(Scope::session());
        let old = CancelEntry::register(&map, "t1", CancelToken::new(), Arc::clone(&parent));
        let new = CancelEntry::register(&map, "t1", CancelToken::new(), parent);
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
