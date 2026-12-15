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

use ::ratio::frame::{Card, Context, Location, Mode, Scope, Structured, ToolPat, ToolSet};
use ::ratio::host::Usage as RatioUsage;
use ::ratio::{CancelToken, Limits};
use imperium_api::{PermissionMode, Usage};
use imperium_models::ChatClient;

use super::{
    AgentStore, ConvMessage, HostConfig, Keys, ModelEntry, Observer, Program, RatioHost, Reply,
    RunRecord, StoreJournal, TapeMode, TextSink, TurnExtras, TurnInput, UsageSink,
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
const ROOT: &str = "root";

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
}

/// The turn's usage, as the stream charged it, each call told to the observer.
#[derive(Default)]
struct Spent {
    total: Mutex<RatioUsage>,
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
fn scope(harness: &Harness, side: &AgentSide) -> Scope {
    let mut scope = Scope::session();
    // An unknown mode name falls to the strictest.
    scope.mode = Mode::named(side.mode.as_str()).unwrap_or(Mode::Plan);
    let mut tools: Vec<&str> = match &side.dispatcher {
        Some(_) => side.tools.iter().map(|t| t.name.as_str()).collect(),
        None => Vec::new(),
    };
    if side.changes.is_some() {
        tools.push(crate::turn_changes::TOOL);
    }
    // A name that is not a plain tool name (a pattern) widens nothing: it is left out.
    scope.tools = ToolSet::of(
        tools
            .into_iter()
            .filter(|t| !t.contains(['*', '?']))
            .filter_map(ToolPat::parse),
    );
    scope.attended = side.attended;
    scope.context = Context::Main;
    scope.location = Location::Any;
    scope.budget.cost = harness.cost_cap;
    scope.budget.tokens = harness.token_cap;
    scope
}

/// Runs one turn of `harness` for the message `text`.
pub(crate) async fn run(
    harness: &Harness,
    side: AgentSide,
    text: &str,
    index: i64,
) -> (HarnessTurn, Usage) {
    let spent = Arc::new(Spent {
        total: Mutex::default(),
        observer: side.observer.clone(),
    });
    let mut config = HostConfig::new(side.runtime.clone(), scope(harness, &side));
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
    let input = TurnInput {
        message: text.to_owned(),
        index,
        resumed: false,
    };
    let mut opened = Vec::new();
    let store = {
        let mut slot = harness.store.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            match AgentStore::open(&harness.keys, Arc::clone(&harness.journal), ROOT) {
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
    let outcome = super::run_turn_with(
        &host,
        &harness.program,
        &input,
        harness.limits,
        CancelToken::new(),
        TurnExtras { store, tape },
    )
    .await;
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
    let spent = *spent.total.lock().unwrap_or_else(PoisonError::into_inner);
    let usage = Usage {
        prompt_tokens: spent.input_tokens,
        completion_tokens: spent.output_tokens,
        cached_tokens: 0,
        charged: None,
        cost_unknown: false,
    };
    (turn, usage)
}
