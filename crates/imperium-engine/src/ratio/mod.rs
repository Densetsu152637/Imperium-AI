//! RatioHost: Imperium as a host of Ratio, the language the Emperor, Consul and worker
//! harnesses are written in. [`RatioHost`] implements Ratio's
//! [`Host`] trait over the engine, so a Ratio package can be an agent's loop while Imperium keeps
//! every authority decision: the frame records (`open_frame` checks every child against
//! Imperium's own record of its parent), the budgets ([`BudgetGate`] before every model call),
//! the approvals (refused unattended) and the secrecy sinks.
//!
//! Stage 1 is the smallest slice that runs Consul end to end: models (`generate` and `stream`
//! over the rendered request, with the stream bounds and the usage of a cancelled request),
//! token counting, model cards, frames, approvals, events, the clock, the seed and timers, and
//! the engine operations of Consul's prepared program (`ops.rs`). Tool calls answer
//! `Unsupported` until dispatch arrives in stage 3, so no command can run before the headless
//! sandbox exists.
//!
//! Stage 2 adds conversations (`conv.rs`: handles, forks, rollback within the turn, a chained
//! digest, labels), `chat` on them, the main system prompt an entry sets (`system` replaces,
//! `system_append` appends to the engine's assembled prompt; a `Replace` only from the `std`
//! and `user` sources), deadlines as request timeouts, and the model request seam (a schema as
//! `response_format` or a grammar, log probabilities, the temperature and the other sampling
//! fields, the completions route).
//! A prompt Imperium would have to render itself (`context.append_user`, the `instructions` of
//! `model.chat` and `model.chat_as`) answers `Unsupported` until Ratio's render function is in
//! the pin.
//!
//! Stage 3 dispatches tool calls through the agent's own path (`gate.rs`): a program's own
//! (`tools.call_tool`, `tools.mcp_call`) and, on host API 5, a model's on a conversation
//! (`model.chat` offers the agent's tools and returns the model's calls; `tools.dispatch`,
//! `tools.dispatch_all` and `tools.refuse` answer them, each result paired with its call).
//!
//! **Executors.** Ratio polls host futures from its own scheduler, with no tokio context, so
//! every asynchronous call runs as a task on Imperium's runtime and the returned future only
//! awaits it.

// The host this module is written for (Ratio chapter 10, "Versions").
const _: () = assert!(::ratio::HOST_API_VERSION == 5);

mod approvals;
mod conv;
mod frames;
mod gate;
mod harness;
mod models;
mod observe;
mod ops;
mod program;
mod store;
mod turn;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use ::ratio::frame::{FrameCtx, FrameKind, FrameOrigin, Location, Mode, Scope};
use ::ratio::host::{
    ApprovalKind, ApprovalRequest, ChatRequest as RatioChatRequest, ConvId, ConvSelector,
    CountMethod, Countable, DeniedBy, Digest, EffectCtx, FrameOutcome, Host, HostError, HostFuture,
    Labelled, ModelCard, ModelRef, ModelRequest, ModelResponse, ModelStream, Operation, RatioEvent,
    SinkRule, StreamItem, TokenCount, ToolClass, ToolInvocation, ToolOutcome, WallClock,
    operation_rule,
};
use ::ratio::{Labels, Prepared, Value};

use imperium_api::ChatMessage;
use imperium_models::{Enforced, RequestSeam, TokenLogprob};

use crate::{BudgetGate, BudgetVerdict};

/// The pinned Ratio library itself, for the daemon's registry (its sources and packages).
pub use ::ratio as lang;

pub use approvals::{Answer, ApprovalDesk, ApprovalInfo};
pub use conv::{ConvCall, ConvMessage, ConvView, Conversations, MAIN_CONVERSATION, chain};
pub(crate) use gate::{AgentDispatch, DispatchJob};
pub use gate::{
    BROWSER_BOUND, CallGate, CallOutcome, ClassTable, DispatchCall, DispatchFuture, Dispatched,
    Dispatcher, call_scope, check_secrecy, check_tools, is_sink,
};
pub(crate) use harness::{AgentSide, ROOT as HARNESS_ROOT, authority, run as run_harness_turn};
pub(crate) use harness::{CancelEntry, RunEntries, TurnCarve};
pub use harness::{
    Carve, FrameLedger, Harness, HarnessNamer, HarnessTape, HarnessTurn, HarnessWatch, ROOT_MODEL,
    RunFrame, SubagentHarness, SubagentHarnesses, scope_meet, subagent_scope, within_caller,
};
pub use models::{LastUsage, ModelEntry, UsageSink, chat_messages, estimate_tokens};
pub use observe::{CallDone, Observer, SafePoints, TextSink};
pub use ops::{MAX_SETTING_BYTES, MainMessage, RunRecord};
pub use program::{MainSystemText, Program, ProgramError, compile};
pub use store::{AgentStore, Batch, DISCARDED, Head, Keys, MemoryJournal, StoreJournal};
pub use turn::{
    EntryInput, Reply, TapeMode, TaskStart, TurnExtras, TurnInput, TurnOutcome, run_entry,
    run_turn, run_turn_with,
};

use approvals::Pending;
use frames::FrameRecords;
use models::{StreamRequest, Task, sleep_until};

/// The most output-only events a host keeps for its session's notices and logs.
const MAX_EVENTS: usize = 4096;

/// How a session's `RatioHost` is built.
pub struct HostConfig {
    /// Imperium's runtime: every asynchronous call runs as a task on it.
    pub runtime: tokio::runtime::Handle,
    /// The root of the session's frame paths (`turn` for a `@turn` entry).
    pub root: String,
    /// The session's scope: the agent's effective authority (its tools, mode, rules, paths,
    /// location, budgets and whether anyone attends).
    pub scope: Scope,
    /// The models a program may name.
    pub models: Vec<ModelEntry>,
    /// Names that stand for one of `models` (`princeps` for the run's own endpoint).
    pub aliases: BTreeMap<String, String>,
    /// Asked before every model call.
    pub gate: Option<Arc<dyn BudgetGate>>,
    /// Charged with the usage of every model call.
    pub usage: Option<Arc<dyn UsageSink>>,
    /// Whether the session is a headless run (`eval.is_headless`).
    pub headless: bool,
    /// `[harness.settings."<package>"]` of the user's configuration (`meta.setting`).
    pub harness_settings: BTreeMap<String, BTreeMap<String, String>>,
    /// The turn's change set, which `tools.call_tool("turn.changes", ...)` answers (the frame's
    /// scope must also allow the tool).
    pub changes: Option<Arc<dyn crate::turn_changes::ChangeSource>>,
    /// The engine's assembled system prompt for the agent's role (`context.system_default`).
    pub system_default: String,
    /// What earlier turns left in the main conversation.
    pub history: Vec<ConvMessage>,
    /// The package whose entry the session runs, and whether its source (`std`, `user`) may
    /// replace the main system prompt; any other source may only append to it.
    pub entry_package: String,
    pub entry_may_replace: bool,
    /// Where the main conversation's reply text goes as it streams.
    pub text: Option<Arc<dyn TextSink>>,
    /// Told of harness agents' model calls and of a conversation becoming labelled.
    pub observer: Option<Arc<dyn Observer>>,
    /// What waits for the next safe point (steering, background notices).
    pub safe_points: Option<Arc<dyn SafePoints>>,
    /// Runs the program's tool calls through the engine's dispatch (the agent whose turn the
    /// harness runs). Without one, a tool call is checked and then answered `Unsupported`.
    pub dispatcher: Option<Arc<dyn Dispatcher>>,
    /// The class table's entries from the user's configuration (read-only MCP tools, MCP
    /// timeouts).
    pub classes: ClassTable,
    /// The session's `k_redact`: a labelled value the host shows (an approval's summary, an
    /// event's argument) is `[secret: <digest>]` under it. `None`: a key of the host's own,
    /// drawn when it is made.
    pub redact_key: Option<[u8; 32]>,
    /// The specs of the tools the agent has (its universe after its profile and the variant's
    /// edits): what a `model.chat` offers, met with the frame's tool set and the request's.
    pub tool_specs: Vec<imperium_api::ToolSpec>,
    /// What `session.info` answers.
    pub info: SessionFacts,
    /// The agent's latest plan (`session.plan`).
    pub plan: Option<Arc<Mutex<Option<imperium_protocol::session::Plan>>>>,
}

/// What `session.info` answers about the session the harness runs in.
#[derive(Debug, Clone, Default)]
pub struct SessionFacts {
    pub id: String,
    pub title: String,
    pub environment: String,
    pub folders: Vec<String>,
    pub model: String,
    pub turn_index: i64,
    /// `agents.max_steps`: the model calls a turn may make.
    pub max_steps: u32,
}

impl HostConfig {
    /// A session with no models, rooted at `turn`.
    pub fn new(runtime: tokio::runtime::Handle, scope: Scope) -> HostConfig {
        HostConfig {
            runtime,
            root: "turn".to_owned(),
            scope,
            models: Vec::new(),
            aliases: BTreeMap::new(),
            gate: None,
            usage: None,
            headless: false,
            harness_settings: BTreeMap::new(),
            changes: None,
            system_default: String::new(),
            history: Vec::new(),
            entry_package: String::new(),
            entry_may_replace: false,
            text: None,
            observer: None,
            safe_points: None,
            dispatcher: None,
            classes: ClassTable::default(),
            redact_key: None,
            tool_specs: Vec::new(),
            info: SessionFacts::default(),
            plan: None,
        }
    }
}

/// Imperium's host for Ratio turns.
pub struct RatioHost {
    runtime: tokio::runtime::Handle,
    root: String,
    scope: Scope,
    frames: FrameRecords,
    models: Vec<ModelEntry>,
    aliases: BTreeMap<String, String>,
    gate: Option<Arc<dyn BudgetGate>>,
    usage: Option<Arc<dyn UsageSink>>,
    headless: bool,
    settings: ops::Settings,
    desk: Arc<ApprovalDesk>,
    seed: Mutex<[u8; 32]>,
    events: Mutex<Vec<String>>,
    notices: Mutex<Vec<String>>,
    /// The kinds of dropped request options already noticed this session.
    dropped: Mutex<std::collections::BTreeSet<&'static str>>,
    record: Mutex<RunRecord>,
    convs: Conversations,
    system_default: String,
    entry_package: String,
    entry_may_replace: bool,
    /// Whether this turn's message was appended to the main conversation.
    turn_appended: Mutex<bool>,
    text: Option<Arc<dyn TextSink>>,
    observer: Option<Arc<dyn Observer>>,
    safe_points: Option<Arc<dyn SafePoints>>,
    /// Conversations whose labelling the observer was told of.
    announced: Mutex<std::collections::BTreeSet<i64>>,
    prepared: Mutex<Option<Arc<Prepared>>>,
    changes: Option<Arc<dyn crate::turn_changes::ChangeSource>>,
    dispatcher: Option<Arc<dyn Dispatcher>>,
    classes: ClassTable,
    /// Set by `session.control stop`: every call in flight then drains.
    stopped: Arc<AtomicBool>,
    /// Numbers a program's own calls (`ratio-<n>`).
    calls: AtomicU64,
    redact_key: [u8; 32],
    tool_specs: Vec<imperium_api::ToolSpec>,
    info: SessionFacts,
    plan: Option<Arc<Mutex<Option<imperium_protocol::session::Plan>>>>,
}

impl std::fmt::Debug for RatioHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RatioHost")
            .field("models", &self.models)
            .field("headless", &self.headless)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 32 bytes from the operating system's generator.
fn fresh_seed() -> [u8; 32] {
    let mut seed = [0u8; 32];
    // A failed draw leaves zeros, and the seed carries no authority (it is on the tape).
    let _ = getrandom::fill(&mut seed);
    seed
}

/// The text a labelled value is shown as outside the daemon: `[secret: <digest>]`, the digest
/// HMAC-SHA-256 under the session's `k_redact` of the value's text, so the same secret is the
/// same placeholder within a session without revealing it, and a client cannot test a guess
/// without the key.
pub fn redacted(key: &[u8; 32], text: &str) -> String {
    format!(
        "[secret: {}]",
        ::ratio::tape::redaction_digest(key, text.as_bytes()).hex()
    )
}

/// The text a value stands for when it is redacted: its text, else its rendering.
fn value_text(value: &Value) -> String {
    match value.as_text() {
        Some(text) => text.to_owned(),
        None => format!("{value:?}"),
    }
}

fn ready<T: Send + 'static>(r: Result<T, HostError>) -> HostFuture<Result<T, HostError>> {
    Box::pin(std::future::ready(r))
}

fn labelled_args(args: &[(Arc<str>, Value)]) -> bool {
    args.iter().any(|(_, v)| !v.scan().is_empty())
}

/// What a host without a dispatcher answers for a tool call: nothing could run it.
fn no_tools(tool: &str) -> HostError {
    HostError::unsupported(format!(
        "`{tool}`: this session runs no Ratio program's tool calls (it has no dispatcher)"
    ))
}

impl RatioHost {
    /// `turn.changes`: the files the turn has changed, from the session's checkpoint. Read
    /// only; the frame's scope must allow the tool, and the source leaves out what the agent
    /// could not read through its tools.
    fn turn_changes(&self) -> HostFuture<Result<ToolOutcome, HostError>> {
        let tool = crate::turn_changes::TOOL;
        let Some(source) = self.changes.clone() else {
            return ready(Err(HostError::NotFound {
                message: format!("no tool `{tool}`: this session has no change set"),
            }));
        };
        self.spawn(async move {
            let report = source
                .changes()
                .await
                .map_err(|message| HostError::Invalid {
                    message: format!("`{tool}`: {message}"),
                })?;
            let value = Value::record(vec![
                ("call_id", Value::text(tool)),
                ("name", Value::text(tool)),
                ("text", Value::text(&report.to_json())),
            ])
            .map_err(|fault| HostError::Invalid {
                message: format!("`{tool}`: the result is too large to return ({fault:?})"),
            })?;
            Ok(ToolOutcome { value })
        })
    }

    pub(super) fn has_changes(&self) -> bool {
        self.changes.is_some()
    }

    pub fn new(config: HostConfig) -> Arc<RatioHost> {
        let convs = Conversations::new(config.system_default.clone());
        convs.seed_main(config.history.clone());
        Arc::new(RatioHost {
            runtime: config.runtime,
            frames: FrameRecords::new(&config.root, config.scope.clone()),
            root: config.root,
            scope: config.scope,
            models: config.models,
            aliases: config.aliases,
            gate: config.gate,
            usage: config.usage,
            headless: config.headless,
            settings: Arc::new(config.harness_settings),
            desk: Arc::new(ApprovalDesk::default()),
            seed: Mutex::new(fresh_seed()),
            events: Mutex::new(Vec::new()),
            notices: Mutex::new(Vec::new()),
            dropped: Mutex::new(std::collections::BTreeSet::new()),
            record: Mutex::new(RunRecord::default()),
            convs,
            system_default: config.system_default,
            entry_package: config.entry_package,
            entry_may_replace: config.entry_may_replace,
            turn_appended: Mutex::new(false),
            text: config.text,
            observer: config.observer,
            safe_points: config.safe_points,
            announced: Mutex::new(std::collections::BTreeSet::new()),
            prepared: Mutex::new(None),
            changes: config.changes,
            dispatcher: config.dispatcher,
            classes: config.classes,
            stopped: Arc::new(AtomicBool::new(false)),
            calls: AtomicU64::new(0),
            redact_key: config.redact_key.unwrap_or_else(fresh_seed),
            tool_specs: config.tool_specs,
            info: config.info,
            plan: config.plan,
        })
    }

    /// `session.control stop`: every call in flight drains, whatever its class.
    pub fn stop_session(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// The class table this host answers `tool_class` from.
    pub fn classes(&self) -> &ClassTable {
        &self.classes
    }

    /// The session's scope, as the host was made with it.
    pub fn session_scope(&self) -> Scope {
        self.scope.clone()
    }

    /// The root of the session's frame paths.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// The session's approvals, for its clients.
    pub fn desk(&self) -> &ApprovalDesk {
        &self.desk
    }

    /// Imperium pins what it loaded: packages by name and IR hash (imports included), the
    /// harnesses their frames may enter and their `with` block sites. Only these open harness
    /// and block frames.
    pub fn load_packages(
        &self,
        packages: impl IntoIterator<Item = (Arc<str>, [u8; 32])>,
        harnesses: impl IntoIterator<Item = FrameOrigin>,
        blocks: impl IntoIterator<Item = ([u8; 32], u32)>,
    ) {
        self.frames.load(packages, harnesses, blocks);
    }

    /// Pins everything a prepared program loads (`Prepared::loaded`).
    pub fn load(&self, prepared: &Arc<Prepared>) {
        let loaded = prepared.loaded();
        self.load_packages(loaded.packages, loaded.harnesses, loaded.blocks);
        *lock(&self.prepared) = Some(Arc::clone(prepared));
    }

    /// Imperium starts a harness entry (the turn's): its frame, which opens on the evaluation's
    /// first step, is accepted once, at the session's path.
    pub fn start_entry(&self, origin: FrameOrigin) {
        self.frames.start_entry(origin);
    }

    /// A new turn: a fresh seed from the operating system's generator.
    pub fn new_turn(&self) {
        *lock(&self.seed) = fresh_seed();
        *lock(&self.turn_appended) = false;
        self.convs.new_turn();
    }

    /// The session's conversations.
    pub fn conversations(&self) -> &Conversations {
        &self.convs
    }

    /// Every frame opened so far, with the permission mode it opened with.
    pub fn opened_frames(&self) -> Vec<(String, Mode)> {
        self.frames.opened()
    }

    /// The output-only events shown so far (logs, traces), labelled parts redacted.
    pub fn events(&self) -> Vec<String> {
        lock(&self.events).clone()
    }

    /// The notices the host left for the session (a refused main system prompt).
    pub fn notices(&self) -> Vec<String> {
        lock(&self.notices).clone()
    }

    /// The notices left since the last call, taken: a turn's outcome carries only its own.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.notices))
    }

    /// What the program recorded through `eval.label` and `eval.metric`.
    pub fn run_record(&self) -> RunRecord {
        lock(&self.record).clone()
    }

    /// The labels the main conversation holds now.
    pub fn main_labels(&self) -> Labels {
        self.convs.labels(MAIN_CONVERSATION).unwrap_or(Labels::NONE)
    }

    /// The main conversation as the program appended to it.
    pub fn main_conversation(&self) -> Vec<MainMessage> {
        self.convs
            .main_messages()
            .into_iter()
            .map(|m| MainMessage {
                role: m.role,
                text: m.text,
            })
            .collect()
    }

    fn record(&self) -> MutexGuard<'_, RunRecord> {
        lock(&self.record)
    }

    fn append_main(&self, role: &'static str, text: String, labels: Labels) {
        let _ = self
            .convs
            .append("", MAIN_CONVERSATION, ConvMessage::new(role, text, labels));
        self.note_labelled(MAIN_CONVERSATION);
    }

    /// Tells the observer when a conversation holds its first labelled message.
    fn note_labelled(&self, conv: i64) {
        if let Some(observer) = &self.observer
            && let Some((message, labels)) = self.convs.first_labelled(conv)
            && lock(&self.announced).insert(conv)
        {
            observer.conversation_labelled(conv, message, labels.bits());
        }
    }

    fn notice(&self, message: String) {
        let mut notices = lock(&self.notices);
        if notices.len() < MAX_EVENTS {
            notices.push(message);
        }
    }

    /// The entry a program names, by its name or an alias of it.
    fn model(&self, name: &str) -> Result<&ModelEntry, HostError> {
        let name = self.aliases.get(name).map_or(name, String::as_str);
        self.models
            .iter()
            .find(|m| m.name == name)
            .ok_or_else(|| HostError::NotFound {
                message: format!("no model `{name}` in this session"),
            })
    }

    /// A model's name from a `ModelRef` value (its text, or a `Named { id }`).
    fn model_name(&self, value: &Value) -> Option<String> {
        if let Some(text) = value.as_text() {
            return Some(text.to_owned());
        }
        let prepared = lock(&self.prepared).clone()?;
        let json = ::ratio::interp::to_json_text(&prepared, value);
        serde_json::from_str::<serde_json::Value>(&json)
            .ok()
            .as_ref()
            .and_then(ops::model_name_of)
    }

    /// The frame's model, else the session's first.
    fn frame_model(&self, frame: &FrameCtx) -> Option<&ModelEntry> {
        frame
            .settings
            .model
            .as_ref()
            .and_then(|v| self.model_name(v))
            .and_then(|n| self.model(&n).ok())
            .or_else(|| self.models.first())
    }

    /// Whether the frame at `path` has someone to ask, by Imperium's record.
    fn attended(&self, frame: &FrameCtx) -> bool {
        self.frames
            .scope_of(&frame.path)
            .is_some_and(|s| s.attended)
    }

    /// The session's budgets, asked before a model call.
    fn admit(&self, frame: &FrameCtx, entry: &ModelEntry) -> Result<(), HostError> {
        let Some(gate) = &self.gate else {
            return Ok(());
        };
        match gate.check(&entry.spec) {
            BudgetVerdict::Go => Ok(()),
            BudgetVerdict::Blocked(message) => Err(HostError::Denied {
                by: DeniedBy::Rule,
                message,
            }),
            BudgetVerdict::Ask { message, .. } => Err(HostError::Denied {
                by: if self.attended(frame) {
                    DeniedBy::User
                } else {
                    DeniedBy::Unattended
                },
                message: format!("{message} (a Ratio turn cannot wait for the approval)"),
            }),
        }
    }

    /// Starts a model request through the stream every model call takes.
    fn open_stream(
        &self,
        frame: &FrameCtx,
        cx: EffectCtx,
        req: &ModelRequest,
    ) -> Result<models::HostStream, HostError> {
        let entry = self.model(&req.model.0)?.clone();
        let labels = request_labels(req);
        if (req.secret || !labels.is_empty()) && entry.location != Location::Local {
            return Err(HostError::secrecy(format!(
                "Imperium refuses a secret to the hosted model `{}`",
                req.model.0
            )));
        }
        let opts = options_of(&req.options);
        let (mut seam, sampling_dropped) =
            self.seam_for(frame, &entry, opts.as_ref(), req.temperature)?;
        if req.require_schema && req.schema.is_none() {
            return Err(HostError::Invalid {
                message: "a schema is required and none was given".to_owned(),
            });
        }
        // A schema that is not JSON is never written to a request, so it cannot be enforced.
        if req.require_schema
            && req
                .schema
                .as_deref()
                .is_some_and(|s| serde_json::from_str::<serde_json::Value>(s).is_err())
        {
            return Err(HostError::Invalid {
                message: "the required schema is not valid JSON".to_owned(),
            });
        }
        // A schema is sent only where the backend can enforce it; a call that requires the
        // enforcement fails here, before anything is sent or spent.
        let can_enforce = structured_of(&entry);
        if req.require_schema && !can_enforce {
            return Err(HostError::unsupported(format!(
                "`{}` requires the reply schema to be enforced, which the model `{}` does not \
                 do",
                req.builtin, req.model.0
            )));
        }
        if can_enforce {
            seam.schema = req.schema.as_deref().map(str::to_owned);
        }
        let logprobs_dropped = req.logprobs && !entry.card.logprobs;
        if req.logprobs && entry.card.logprobs {
            seam.logprobs = Some(sampling_u8(frame, opts.as_ref(), "logprobs").unwrap_or(0));
        }
        let raw = if req.raw {
            if !entry.client.seam_support().raw {
                return Err(HostError::unsupported(format!(
                    "`{}` (a raw completion) needs a completions route, which the model `{}` \
                     does not have",
                    req.builtin, req.model.0
                )));
            }
            Some(models::rendered_text(&req.rendered))
        } else {
            None
        };
        self.admit(frame, &entry)?;
        self.notice_dropped(frame, req);
        for what in sampling_dropped {
            self.notice_unapplied(what, &entry);
        }
        if logprobs_dropped {
            self.notice_unapplied("log probabilities", &entry);
        }
        let messages = if raw.is_some() {
            Vec::new()
        } else {
            models::chat_messages(&req.rendered)?
        };
        let input_estimate = estimate_tokens(&models::rendered_text(&req.rendered));
        Ok(self.start_stream(
            frame,
            cx,
            StreamRequest {
                entry,
                messages,
                tools: Vec::new(),
                max_tokens: req.max_tokens,
                input_estimate,
                labels,
                usage: self.usage.clone(),
                seam,
                raw,
                extras: Arc::default(),
                observe: None,
            },
            false,
        ))
    }

    /// Starts `request`, reported to the observer as a harness agent's call unless it is the
    /// main conversation's own chat (`main`).
    fn start_stream(
        &self,
        frame: &FrameCtx,
        cx: EffectCtx,
        mut request: StreamRequest,
        main: bool,
    ) -> models::HostStream {
        if !main && let Some(observer) = &self.observer {
            request.observe = Some(models::Observe {
                observer: Arc::clone(observer),
                agent: frame.path.to_string(),
                harness: frame.harness.to_string(),
                model: request.entry.name.clone(),
            });
        }
        models::start(&self.runtime, cx, request)
    }

    /// The seam a request sets from the program's sampling (the call's `opts`, else the
    /// frame's): the temperature (`temperature`, then the built-in's own default), `top_p`,
    /// `top_k`, `seed`, `min_p` and `frequency_penalty`. The schema and log probabilities are
    /// added by the caller, which knows what the call asked for.
    ///
    /// A sampling field goes only where the client sends it and the model takes it (never to a
    /// reasoning model); otherwise it is left out and named in the second value, for the
    /// caller's notice. A value out of its range fails the call.
    fn seam_for(
        &self,
        frame: &FrameCtx,
        entry: &ModelEntry,
        opts: Option<&Value>,
        default_temperature: Option<f64>,
    ) -> Result<(RequestSeam, Vec<&'static str>), HostError> {
        let float = |name: &str| {
            sampling_value(frame, opts, name)
                .and_then(|v| v.as_float().or_else(|| v.as_int().map(|i| i as f64)))
        };
        let ranged = |name: &str, what: &str, lo: f64, hi: f64| {
            let value = float(name);
            match value {
                Some(v) if !(lo..=hi).contains(&v) => Err(HostError::Invalid {
                    message: format!("{what} of {v} is outside {lo} to {hi}"),
                }),
                _ => Ok(value),
            }
        };
        let temperature = ranged("temperature", "a temperature", 0.0, 2.0)?.or(default_temperature);
        if let Some(t) = temperature
            && !(0.0..=2.0).contains(&t)
        {
            return Err(HostError::Invalid {
                message: format!("a temperature of {t} is outside 0 to 2"),
            });
        }
        let top_p = ranged("top_p", "a top-p", 0.0, 1.0)?;
        let min_p = ranged("min_p", "a min-p", 0.0, 1.0)?;
        let frequency_penalty = ranged("frequency_penalty", "a frequency penalty", -2.0, 2.0)?;
        let top_k = match sampling_value(frame, opts, "top_k").and_then(|v| v.as_int()) {
            Some(k) => Some(u32::try_from(k).map_err(|_| HostError::Invalid {
                message: format!("a top-k of {k} is not a count"),
            })?),
            None => None,
        };
        let seed = sampling_value(frame, opts, "seed").and_then(|v| v.as_int());

        let support = entry.client.seam_support();
        let reasoning = !imperium_models::takes_temperature(&entry.model_id);
        let takes = support.temperature && !reasoning;
        let on = |sends: bool| sends && !reasoning;
        let mut dropped = Vec::new();
        let mut keep = |set: bool, sends: bool, what: &'static str| {
            if set && !sends {
                dropped.push(what);
            }
            set && sends
        };
        let keep_temperature = keep(temperature.is_some(), takes, "a temperature");
        let keep_top_p = keep(top_p.is_some(), on(support.sampling.top_p), "a top-p");
        let keep_top_k = keep(top_k.is_some(), on(support.sampling.top_k), "a top-k");
        let keep_seed = keep(seed.is_some(), on(support.sampling.seed), "a seed");
        let keep_min_p = keep(min_p.is_some(), on(support.sampling.min_p), "a min-p");
        let keep_penalty = keep(
            frequency_penalty.is_some(),
            on(support.sampling.frequency_penalty),
            "a frequency penalty",
        );
        Ok((
            RequestSeam {
                temperature: temperature.filter(|_| keep_temperature),
                top_p: top_p.filter(|_| keep_top_p),
                top_k: top_k.filter(|_| keep_top_k),
                seed: seed.filter(|_| keep_seed),
                min_p: min_p.filter(|_| keep_min_p),
                frequency_penalty: frequency_penalty.filter(|_| keep_penalty),
                ..RequestSeam::default()
            },
            dropped,
        ))
    }

    /// A notice, once per session and kind, for an option a call asked for that the model's
    /// client does not apply: the call went without it.
    fn notice_unapplied(&self, what: &'static str, entry: &ModelEntry) {
        if lock(&self.dropped).insert(what) {
            self.notice(format!(
                "a Ratio program asked for {what} on a call to the model `{}`, whose endpoint \
                 does not apply it; the call went without it",
                entry.name
            ));
        }
    }

    /// A notice, once per session and kind, for what a program asked of a model call that
    /// Imperium does not send yet: the reasoning effort and thinking.
    fn notice_dropped(&self, frame: &FrameCtx, req: &ModelRequest) {
        let opts = options_of(&req.options);
        // A field present with no value (`none`) asks for nothing.
        let in_opts = |field: &str| {
            opts.as_ref()
                .and_then(|o| o.field(field))
                .is_some_and(|v| !v.is_none())
        };
        let set = |value: &Option<Value>| value.as_ref().is_some_and(|v| !v.is_none());
        let asked = [
            ("effort", set(&frame.settings.effort) || in_opts("effort")),
            (
                "thinking",
                set(&frame.settings.thinking) || in_opts("thinking"),
            ),
        ];
        for (what, set) in asked {
            if set && lock(&self.dropped).insert(what) {
                self.notice(format!(
                    "a Ratio program asked for {what} on a model call, which Imperium does not \
                     send yet; the call went without it"
                ));
            }
        }
    }

    fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T, HostError>> + Send + 'static,
    ) -> HostFuture<Result<T, HostError>> {
        let task = Task {
            handle: self.runtime.spawn(work),
            abort_on_drop: true,
        };
        Box::pin(async move {
            task.await.unwrap_or_else(|e| {
                Err(HostError::Invalid {
                    message: format!("the host's task ended: {e}"),
                })
            })
        })
    }

    /// Waits for the user's answer, or withdraws the request (atomically with the answer)
    /// when the token fires or the deadline passes.
    async fn wait_for_answer(
        &self,
        pending: Pending,
        cx: &EffectCtx,
        what: &str,
    ) -> Result<Answer, HostError> {
        let Pending { id, mut receiver } = pending;
        let answered = tokio::select! {
            a = &mut receiver => Some(a.ok()),
            () = cx.cancel.cancelled() => None,
            () = sleep_until(cx.deadline) => None,
        };
        let answer = match answered {
            Some(a) => a,
            None if self.desk.withdraw(id) => {
                return Err(if cx.cancel.is_cancelled() {
                    HostError::Cancelled(::ratio::host::CancelOutcome::Withdrawn)
                } else {
                    HostError::Timeout {
                        message: format!("`{what}` passed its deadline"),
                    }
                });
            }
            // The answer won the race.
            None => receiver.await.ok(),
        };
        answer.ok_or_else(|| HostError::Denied {
            by: DeniedBy::User,
            message: format!("the approval of `{what}` was dropped"),
        })
    }
}

/// The `opts` argument of a request, if the program gave one.
fn options_of(options: &[(Arc<str>, Value)]) -> Option<Value> {
    options
        .iter()
        .find(|(n, _)| &**n == "opts")
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_none())
}

/// A sampling field: the call's `opts.sampling`, else the frame's `sampling` setting.
fn sampling_value(frame: &FrameCtx, opts: Option<&Value>, name: &str) -> Option<Value> {
    opts.and_then(|o| o.field("sampling"))
        .filter(|s| !s.is_none())
        .and_then(|s| s.field(name))
        .or_else(|| frame.settings.sampling.as_ref().and_then(|s| s.field(name)))
        .filter(|v| !v.is_none())
}

fn sampling_u8(frame: &FrameCtx, opts: Option<&Value>, name: &str) -> Option<u8> {
    sampling_value(frame, opts, name)
        .and_then(|v| v.as_int())
        .map(|n| u8::try_from(n.clamp(0, 20)).unwrap_or(20))
}

/// Whether a schema may be sent to the model: its card says the backend enforces one, and it is
/// not a row Imperium never sends one to (`ncm:`: no schema route, the reply is validated).
fn structured_of(entry: &ModelEntry) -> bool {
    entry.card.structured != ::ratio::host::Structured::None && !entry.spec.starts_with("ncm:")
}

/// The labels of a model request: its rendered parts' and its options'.
fn request_labels(req: &ModelRequest) -> Labels {
    req.options
        .iter()
        .fold(req.rendered.labels(), |acc, (_, v)| acc | v.scan())
}

/// Removes a pending approval from the desk when its call is dropped unanswered (an answered
/// or withdrawn one is already gone, and this does nothing).
struct Withdraw {
    host: Arc<RatioHost>,
    id: u64,
}

impl Drop for Withdraw {
    fn drop(&mut self) {
        self.host.desk.withdraw(self.id);
    }
}

impl Host for RatioHost {
    fn generate(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ModelRequest,
    ) -> HostFuture<Result<ModelResponse, HostError>> {
        let remote = self
            .model(&req.model.0)
            .is_ok_and(|e| e.location != Location::Local);
        // The labels every delta carries: the rendered request's and the options'.
        let labels = request_labels(&req);
        let mut stream = match self.open_stream(&frame, cx, &req) {
            Ok(s) => s,
            Err(e) => return ready(Err(e)),
        };
        // The same path as `stream`, collected: a cancelled `generate` spends what it reports.
        let schema_asked = req.schema.is_some();
        let required = req.require_schema;
        let builtin = req.builtin.clone();
        Box::pin(async move {
            let got = collect(&mut stream, None).await?;
            if got.end.finish == ::ratio::host::Finish::Cancelled {
                return Err(HostError::Cancelled(if remote {
                    ::ratio::host::CancelOutcome::Abandoned
                } else {
                    ::ratio::host::CancelOutcome::Aborted
                }));
            }
            // Enforced only when the client wrote the schema to the request: a call that
            // required it gets no unconstrained reply in its place.
            if required && got.enforced.is_none() {
                return Err(HostError::unsupported(format!(
                    "`{builtin}` requires the reply schema to be enforced, and the request went \
                     without it"
                )));
            }
            Ok(got.into_response(labels, schema_asked))
        })
    }

    fn stream(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ModelRequest,
    ) -> Box<dyn ModelStream> {
        match self.open_stream(&frame, cx, &req) {
            Ok(s) => Box::new(s),
            Err(e) => Box::new(Refused(Some(e))),
        }
    }

    fn embed(
        self: Arc<Self>,
        _frame: FrameCtx,
        _cx: EffectCtx,
        _texts: Vec<Labelled<String>>,
        _model: Option<ModelRef>,
    ) -> HostFuture<Result<Vec<Vec<f32>>, HostError>> {
        ready(Err(HostError::unsupported(
            "`model.embed` is not answered by RatioHost yet (memory, stage 7)",
        )))
    }

    fn count_tokens(
        self: Arc<Self>,
        frame: FrameCtx,
        _cx: Option<EffectCtx>,
        model: ModelRef,
        what: Countable,
    ) -> HostFuture<Result<TokenCount, HostError>> {
        let estimated = |text: &str| TokenCount {
            tokens: estimate_tokens(text),
            method: CountMethod::Estimated,
        };
        // The tokenizer counts bare text. A rendered request goes through no chat template here,
        // so its count is an estimate however it is made.
        let (text, labelled, bare) = match what {
            Countable::Text(t) => {
                let labelled = t.is_labelled();
                (t.value, labelled, true)
            }
            Countable::Rendered(r) => (models::rendered_text(&r), !r.labels().is_empty(), false),
        };
        let Some(entry) = self.frame_model(&frame).cloned() else {
            return ready(Ok(estimated(&text)));
        };
        // The tokenizer is the frame's model's: a count for another model is an estimate.
        let own = self.model(&model.0).is_ok_and(|m| m.name == entry.name);
        if !bare || !own {
            return ready(Ok(estimated(&text)));
        }
        // A secret is never sent to a hosted model's tokenizer: it is estimated instead.
        if labelled && entry.location != Location::Local {
            return ready(Ok(estimated(&text)));
        }
        self.spawn(async move {
            match entry.client.tokenizer() {
                Some(tokenizer) => match tokenizer.count_tokens(&text).await {
                    // The model's own tokenizer, through its server.
                    Ok(n) => Ok(TokenCount {
                        tokens: n,
                        method: CountMethod::Exact,
                    }),
                    // The server could not count: the estimate, as the engine does.
                    Err(_) => Ok(estimated(&text)),
                },
                None => Ok(estimated(&text)),
            }
        })
    }

    fn resolve_model(&self, _frame: &FrameCtx, model: &ModelRef) -> Result<ModelCard, HostError> {
        let entry = self.model(&model.0)?;
        Ok(ModelCard {
            name: Arc::from(entry.name.as_str()),
            location: entry.location,
            card: entry.card,
        })
    }

    fn call_tool(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        call: ToolInvocation,
    ) -> HostFuture<Result<ToolOutcome, HostError>> {
        match self.begin_call(&frame, &call) {
            Ok(gate::Begun::Changes) => self.turn_changes(),
            Ok(gate::Begun::Dispatch(dispatch)) => self.dispatch_call(dispatch, cx, call.in_defer),
            Ok(gate::Begun::Model(calls)) => self.dispatch_model_calls(calls, cx, call.in_defer),
            Err(e) => ready(Err(e)),
        }
    }

    fn tool_class(&self, _frame: &FrameCtx, tool: &str) -> ToolClass {
        self.classes.class(tool)
    }

    fn is_secret_path(&self, _frame: &FrameCtx, _path: &str) -> bool {
        // `ratio.secrets` is off: no value is labelled.
        false
    }

    fn source_labels(
        &self,
        _frame: &FrameCtx,
        _builtin: &str,
        _args: &[(Arc<str>, Value)],
    ) -> Labels {
        Labels::NONE
    }

    fn conversation(&self, frame: &FrameCtx, which: ConvSelector) -> Result<ConvId, HostError> {
        match which {
            ConvSelector::Main => Ok(self.convs.main()),
            ConvSelector::Current => self.current_conversation(frame),
        }
    }

    fn conversation_digest(&self, _frame: &FrameCtx, conv: ConvId) -> Result<Digest, HostError> {
        self.convs.digest(conv.0 as i64)
    }

    fn conversation_labels(&self, _frame: &FrameCtx, conv: ConvId) -> Result<Labels, HostError> {
        self.convs.labels(conv.0 as i64)
    }

    fn chat(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        conv: ConvId,
        req: RatioChatRequest,
    ) -> HostFuture<Result<ModelResponse, HostError>> {
        match self.begin_chat(&frame, cx, conv, &req) {
            Ok(call) => {
                let host = Arc::clone(&self);
                let (owner, id, labels) = (call.owner.clone(), call.conv, call.labels);
                let collected = self.spawn(call.run());
                // The reply joins the conversation in the poll that hands it to the program:
                // a call dropped or cancelled before then adds nothing.
                Box::pin(async move {
                    let got = collected.await?;
                    // A reply Ratio would refuse joins nothing: checked before it is appended.
                    check_tool_calls(&got.tool_calls)?;
                    let calls = got
                        .tool_calls
                        .iter()
                        .map(|c| ConvCall {
                            id: c.id.clone(),
                            name: c.function.name.clone(),
                            arguments: c.function.arguments.clone(),
                        })
                        .collect();
                    // Labelled as the conversation is: the model read it. Its calls join it
                    // with it, pending until each is dispatched or refused.
                    let labels =
                        host.convs
                            .append_reply(&owner, id, got.text.clone(), calls, labels)?;
                    host.note_labelled(id);
                    Ok(got.into_response(labels, false))
                })
            }
            Err(e) => ready(Err(e)),
        }
    }

    fn open_frame(&self, parent: &FrameCtx, child: &FrameCtx) -> Result<(), HostError> {
        if child.kind == FrameKind::Entry
            && let Some(system) = &child.main_system
        {
            // No prompt is silently left unapplied, and none is applied that its source may not
            // set: the turn fails before any model call.
            if !system.is_append() && !self.entry_may_replace {
                let message = format!(
                    "the package `{}` sets `system`, which replaces the engine's system prompt; \
                     only a package from the `std` or `user` source may (it may use \
                     `system_append`); the turn did not run",
                    self.entry_package
                );
                self.notice(message.clone());
                return Err(HostError::Denied {
                    by: DeniedBy::Attenuation,
                    message,
                });
            }
        }
        // The parent's context from Imperium's own record, read before the child's record goes
        // on (an entry's sits at its parent's path).
        let parent_context = self
            .frames
            .scope_of(&parent.path)
            .map_or(::ratio::frame::Context::None, |s| s.context);
        self.frames.open(parent, child)?;
        if child.kind == FrameKind::Entry
            && let Some(system) = &child.main_system
        {
            self.convs.set_main_system(match system {
                ::ratio::frame::MainSystem::Replace(text) => text.to_string(),
                ::ratio::frame::MainSystem::Append(text) => {
                    imperium_api::framing::ratio::join_sections(&[
                        &self.system_default,
                        text.as_ref(),
                    ])
                }
            });
        }
        self.convs.open_frame(
            &parent.path,
            parent_context,
            &child.path,
            child.kind == FrameKind::Block,
            child.scope.context,
        );
        Ok(())
    }

    fn close_frame(&self, frame: &FrameCtx, _outcome: FrameOutcome) {
        self.convs.close(&frame.path);
        self.frames.close(&frame.path);
    }

    fn operate(
        self: Arc<Self>,
        frame: FrameCtx,
        _cx: EffectCtx,
        op: Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        ready(self.answer(&frame, &op))
    }

    fn approve(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ApprovalRequest,
    ) -> HostFuture<Result<bool, HostError>> {
        if !self.attended(&frame) {
            return ready(Err(HostError::Denied {
                by: DeniedBy::Unattended,
                message: "no one to ask in an unattended frame".to_owned(),
            }));
        }
        let kind = match req.kind {
            ApprovalKind::Declassify => "declassify",
            ApprovalKind::Request => "request",
        };
        // The user is asked, but Imperium shows no secret.
        let summary = if req.summary.is_labelled() {
            redacted(&self.redact_key, &req.summary.value)
        } else {
            req.summary.value.clone()
        };
        let pending = self.desk.request(kind, summary);
        let host = Arc::clone(&self);
        // Dropped unanswered (the call's future was dropped, its task aborted, polled or not):
        // the request leaves the desk. Made here and moved in, so it drops with the future.
        let withdraw = Withdraw {
            host: Arc::clone(&host),
            id: pending.id,
        };
        self.spawn(async move {
            let _withdraw = withdraw;
            let answer = host.wait_for_answer(pending, &cx, kind).await?;
            Ok(answer.approve)
        })
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wall_clock(&self) -> WallClock {
        let now = chrono::Local::now();
        WallClock {
            utc_micros: now.timestamp_micros(),
            offset_minutes: now.offset().local_minus_utc() / 60,
        }
    }

    fn seed(&self) -> [u8; 32] {
        *lock(&self.seed)
    }

    fn timer(&self, at: Instant) -> HostFuture<()> {
        // Fires on Imperium's runtime, whoever polls it: tokio's sleep is made inside the task,
        // since `timer` is called from Ratio's scheduler with no tokio context.
        let task = Task {
            handle: self.runtime.spawn(sleep_until(Some(at))),
            abort_on_drop: true,
        };
        Box::pin(async move {
            let _ = task.await;
        })
    }

    fn emit(&self, _frame: &FrameCtx, event: RatioEvent) -> Result<(), HostError> {
        if (event.secret || labelled_args(&event.args))
            && operation_rule(&event.builtin) == SinkRule::Refuse
        {
            return Err(HostError::secrecy(format!(
                "Imperium refuses a secret to `{}`",
                event.builtin
            )));
        }
        let shown: Vec<String> = event
            .args
            .iter()
            .map(|(n, v)| {
                if v.scan().is_empty() {
                    format!("{n}={}", v.as_text().unwrap_or(v.kind_name()))
                } else {
                    format!("{n}={}", redacted(&self.redact_key, &value_text(v)))
                }
            })
            .collect();
        let mut events = lock(&self.events);
        if events.len() < MAX_EVENTS {
            events.push(format!("{} {}", event.builtin, shown.join(" ")));
        }
        Ok(())
    }
}

/// A conversation's message as the chat request sends it: an assistant message with its calls,
/// a tool result paired with its call by id.
fn chat_message(m: &ConvMessage) -> ChatMessage {
    match m.role {
        "assistant" => ChatMessage::Assistant {
            content: (!m.text.is_empty() || m.calls.is_empty()).then(|| m.text.clone()),
            tool_calls: m
                .calls
                .iter()
                .map(|c| imperium_api::ToolCall {
                    id: c.id.clone(),
                    kind: "function".to_owned(),
                    function: imperium_api::FunctionCall {
                        name: c.name.clone(),
                        arguments: c.arguments.clone(),
                    },
                })
                .collect(),
        },
        "tool" => ChatMessage::Tool {
            tool_call_id: m.answers.clone().unwrap_or_default(),
            content: m.text.clone(),
        },
        "system" => ChatMessage::System {
            content: m.text.clone(),
        },
        _ => ChatMessage::user(m.text.clone()),
    }
}

/// What a collected reply holds.
struct Collected {
    text: String,
    end: ::ratio::host::StreamEnd,
    tokens: Option<Vec<TokenLogprob>>,
    enforced: Option<Enforced>,
    tool_calls: Vec<imperium_api::ToolCall>,
}

/// The checks Ratio makes of a reply's tool calls (`HOST_API_VERSION` 5), made before the reply
/// joins its conversation: at most [`MAX_TOOL_CALLS`](::ratio::host::MAX_TOOL_CALLS), ids
/// non-empty and distinct, arguments JSON text.
fn check_tool_calls(calls: &[imperium_api::ToolCall]) -> Result<(), HostError> {
    let failed = |message: String| HostError::ModelFailed {
        message: Labelled::plain(message),
    };
    if calls.len() > ::ratio::host::MAX_TOOL_CALLS {
        return Err(failed(format!(
            "the model made {} tool calls in one reply, more than {}",
            calls.len(),
            ::ratio::host::MAX_TOOL_CALLS
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    for c in calls {
        if c.id.is_empty() || !seen.insert(c.id.as_str()) {
            return Err(failed(format!(
                "the model's call to `{}` has an empty or repeated id",
                c.function.name
            )));
        }
        if serde_json::from_str::<serde_json::Value>(&c.function.arguments).is_err() {
            return Err(failed(format!(
                "the model's call `{}` to `{}` has arguments that are not JSON",
                c.id, c.function.name
            )));
        }
    }
    Ok(())
}

impl Collected {
    fn into_response(self, labels: Labels, schema_asked: bool) -> ModelResponse {
        ModelResponse {
            // A secret request reaches a local model only, and its reply is secret.
            text: Labelled::new(self.text, labels),
            usage: self.end.usage,
            tokens: self.tokens.map(|t| {
                t.into_iter()
                    .map(|t| ::ratio::host::TokenLogprob {
                        token: t.token,
                        logprob: t.logprob,
                        top: t.top,
                    })
                    .collect()
            }),
            finish: self.end.finish,
            // Each call is labelled as the reply is: the model wrote it.
            tool_calls: self
                .tool_calls
                .iter()
                .map(|c| {
                    ::ratio::host::ToolCall::new(
                        &c.id,
                        &c.function.name,
                        Labelled::new(c.function.arguments.clone(), labels),
                    )
                })
                .collect(),
            // Claimed only for a request with a schema, and only as the client reported it.
            constrained: self.enforced.filter(|_| schema_asked).map(|e| match e {
                Enforced::Native => ::ratio::host::Mechanism::Native,
                Enforced::Grammar => ::ratio::host::Mechanism::Grammar,
            }),
        }
    }
}

/// Reads a stream to its end, handing each delta to `sink`.
async fn collect(
    stream: &mut models::HostStream,
    sink: Option<&Arc<dyn TextSink>>,
) -> Result<Collected, HostError> {
    let mut text = String::new();
    loop {
        match std::future::poll_fn(|cx| stream.poll_next(cx)).await {
            StreamItem::Delta(d) => {
                if let Some(sink) = sink
                    && d.labels.is_empty()
                {
                    sink.delta(&d.value);
                }
                text.push_str(&d.value);
            }
            StreamItem::End(end) => {
                let extras = stream.extras.lock().unwrap_or_else(PoisonError::into_inner);
                return Ok(Collected {
                    text,
                    end,
                    tokens: extras.tokens.clone(),
                    enforced: extras.enforced,
                    // A call with no arguments is sent as `{}`, as the native loop reads it.
                    tool_calls: extras
                        .tool_calls
                        .iter()
                        .cloned()
                        .map(|mut c| {
                            if c.function.arguments.trim().is_empty() {
                                c.function.arguments = "{}".to_owned();
                            }
                            c
                        })
                        .collect(),
                });
            }
            StreamItem::Failed(e, _) => return Err(e),
        }
    }
}

/// A chat call that passed its checks and is ready to run.
struct ChatCall {
    host: Arc<RatioHost>,
    stream: models::HostStream,
    owner: String,
    conv: i64,
    labels: Labels,
    main: bool,
    remote: bool,
}

impl ChatCall {
    /// Reads the reply to its end; the caller appends it once it is delivered.
    async fn run(mut self) -> Result<Collected, HostError> {
        let sink = self.main.then(|| self.host.text.clone()).flatten();
        let got = collect(&mut self.stream, sink.as_ref()).await?;
        if got.end.finish == ::ratio::host::Finish::Cancelled {
            // A cancelled call adds nothing to the conversation.
            return Err(HostError::Cancelled(if self.remote {
                ::ratio::host::CancelOutcome::Abandoned
            } else {
                ::ratio::host::CancelOutcome::Aborted
            }));
        }
        Ok(got)
    }
}

impl RatioHost {
    /// `context.current()`: the frame's conversation by its `context` setting (a block's is
    /// its nearest non-block ancestor's).
    fn current_conversation(&self, frame: &FrameCtx) -> Result<ConvId, HostError> {
        // A frame that never opened through `open_frame` (the session's own) by Imperium's
        // record of it, never by the context passed in.
        let context = self
            .frames
            .scope_of(&frame.path)
            .map_or(::ratio::frame::Context::None, |s| s.context);
        self.convs.current(&frame.path, context)
    }

    /// The checks of a `model.chat` and the start of its request.
    fn begin_chat(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: EffectCtx,
        conv: ConvId,
        req: &RatioChatRequest,
    ) -> Result<ChatCall, HostError> {
        if req.instructions.is_some() {
            // Imperium never renders a prompt itself; Ratio's render function is not in the
            // pin yet. Nothing is sent and the conversation is unchanged.
            return Err(HostError::unsupported(format!(
                "`{}` with instructions needs Ratio's prompt render function, which is not in \
                 this release's pin; no model was called and the conversation is unchanged",
                req.builtin
            )));
        }
        let id = conv.0 as i64;
        let main = id == MAIN_CONVERSATION;
        if main && !*lock(&self.turn_appended) {
            return Err(HostError::Invalid {
                message: "the main conversation has no message of this turn yet: call \
                          `context.append_turn` first"
                    .to_owned(),
            });
        }
        let owner = if main {
            String::new()
        } else {
            self.convs.owner(&frame.path)
        };
        let name = req
            .model
            .as_ref()
            .map(|m| m.0.to_string())
            .or_else(|| self.frame_model(frame).map(|m| m.name.clone()))
            .ok_or_else(|| HostError::NotFound {
                message: "no model in this session".to_owned(),
            })?;
        let entry = self.model(&name)?.clone();
        let view = self.convs.view(&owner, id)?;
        let pending = self.convs.pending_calls(id)?;
        if let Some(call) = pending.first() {
            return Err(HostError::Invalid {
                message: format!(
                    "conversation {id} has unanswered tool calls (`{}` to `{}` first): dispatch \
                     or refuse each before the next model call",
                    call.id, call.name
                ),
            });
        }
        let tools = self.offered_specs(frame, req.tools.as_ref());
        let labels = view.labels
            | req
                .options
                .iter()
                .fold(Labels::NONE, |acc, (_, v)| acc | v.scan());
        if (req.secret || !labels.is_empty()) && entry.location != Location::Local {
            return Err(HostError::secrecy(format!(
                "Imperium refuses a labelled conversation to the hosted model `{name}`"
            )));
        }
        let opts = options_of(&req.options);
        let (seam, sampling_dropped) = self.seam_for(frame, &entry, opts.as_ref(), None)?;
        self.admit(frame, &entry)?;
        for what in sampling_dropped {
            self.notice_unapplied(what, &entry);
        }
        // The safe point only once every check passed: a refused call takes nothing in. What
        // it takes in is unlabelled, so the labels checked above still hold.
        let view = if main {
            self.take_safe_point();
            self.convs.view(&owner, id)?
        } else {
            view
        };
        let mut messages = Vec::with_capacity(view.messages.len() + 1);
        if !view.system.is_empty() {
            messages.push(ChatMessage::System {
                content: view.system.clone(),
            });
        }
        messages.extend(view.messages.iter().map(chat_message));
        let input_estimate = messages
            .iter()
            .map(|m| estimate_tokens(&m.to_wire().to_string()))
            .sum::<u64>()
            + tools
                .iter()
                .map(|t| estimate_tokens(&t.to_wire().to_string()))
                .sum::<u64>();
        let remote = entry.location != Location::Local;
        let stream = self.start_stream(
            frame,
            cx,
            StreamRequest {
                entry,
                messages,
                tools,
                max_tokens: req.max_tokens,
                input_estimate,
                labels,
                usage: self.usage.clone(),
                seam,
                raw: None,
                extras: Arc::default(),
                observe: None,
            },
            main,
        );
        Ok(ChatCall {
            host: Arc::clone(self),
            stream,
            owner,
            conv: id,
            labels,
            main,
            remote,
        })
    }

    /// The specs a `model.chat` offers: the agent's tools that the frame's set (from Imperium's
    /// record of the frame) allows, and the request's set too when it names one (`None`: the
    /// frame's offered set). Never a tool outside the frame's scope.
    fn offered_specs(
        &self,
        frame: &FrameCtx,
        asked: Option<&::ratio::frame::ToolSet>,
    ) -> Vec<imperium_api::ToolSpec> {
        let Some(scope) = self.frames.scope_of(&frame.path) else {
            return Vec::new();
        };
        if self.dispatcher.is_none() {
            // Nothing could run a call the model made.
            return Vec::new();
        }
        self.tool_specs
            .iter()
            .filter(|t| scope.tools.allows(&t.name))
            .filter(|t| asked.is_none_or(|set| set.allows(&t.name)))
            .cloned()
            .collect()
    }

    /// The safe point before a model call on the main conversation: what waited is taken in,
    /// steering then background notices, framed as the native loop frames them. Returns the
    /// steering texts and the number of notices taken.
    fn take_safe_point(&self) -> (Vec<String>, usize) {
        let Some(points) = &self.safe_points else {
            return (Vec::new(), 0);
        };
        let steering = points.steering();
        for text in &steering {
            let text = imperium_api::framing::defuse_harness_tags(text);
            self.append_main(
                "user",
                format!(
                    "<steering>
{text}
</steering>"
                ),
                Labels::NONE,
            );
        }
        let notices = points.notices();
        for text in &notices {
            let text = imperium_api::framing::defuse_harness_tags(text);
            self.append_main(
                "user",
                format!(
                    "<background-notice>
{text}
</background-notice>"
                ),
                Labels::NONE,
            );
        }
        (steering, notices.len())
    }
}

/// The stream of a request refused before it started.
struct Refused(Option<HostError>);

impl ModelStream for Refused {
    fn poll_next(&mut self, _cx: &mut std::task::Context<'_>) -> std::task::Poll<StreamItem> {
        match self.0.take() {
            Some(e) => std::task::Poll::Ready(StreamItem::Failed(e, None)),
            None => std::task::Poll::Pending,
        }
    }
}
