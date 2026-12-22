//! Dispatch: a Ratio program's tool calls go through the engine's own permission and tool path,
//! exactly as a model's calls in the native loop do.
//!
//! Before anything else, the host checks the call against the frame's `CallScope`, read from
//! Imperium's own record of the frame (never the `FrameCtx` Ratio passes in), then the secrecy
//! of its arguments (the per-call flag and the values' own labels, so a host bypassing Ratio's
//! guard still refuses). Then a [`Dispatcher`] runs it: in a session, the agent whose turn the
//! harness runs, through the same steps as the native loop (the frame's mode, rules and folders
//! through `imperium_policy::scope`, then the profile, the session's rules and mode, the safety
//! floor, hooks, approvals and events).
//!
//! **Cancellation.** The host owns the class table ([`ClassTable`]): reads are `abort`, web reads
//! and MCP tools the user's configuration marks read-only are remote `abort`, every other tool is
//! `drain`, bounded (browser tools and MCP tools by their own clamps, everything else at Ratio's
//! [`MAX_DRAIN`](::ratio::host::MAX_DRAIN)). A call cancelled while it waits for an approval or a
//! hook is withdrawn: [`CallGate`] makes withdrawing and starting one decision under one lock,
//! so exactly one of them wins and a withdrawn call never runs. A started `abort` call is
//! dropped; a started `drain` call runs to its end, its deadline or its bound, and its result
//! is discarded. After a session stop every call drains.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ::ratio::frame::{Mode, Paths, Scope};
use ::ratio::host::{CancelOutcome, DeniedBy, HostError, ToolCall, ToolClass, ToolResult};
use ::ratio::{CancelToken, Value};
use imperium_api::{PermissionMode, RuleAction};
use imperium_policy::scope::{CallScope, rule_of};

use super::approvals::ApprovalDesk;
use super::models::sleep_until;

/// The longest a browser tool runs once started (its own page loads time out sooner).
pub const BROWSER_BOUND: Duration = Duration::from_secs(120);

/// The tools a call can be stopped at once in: they only read, here.
const LOCAL_ABORT: &[&str] = &[
    "read_file",
    "grep",
    "glob",
    "list_dir",
    "memory_search",
    "memory_read",
];

/// The tools a call can be stopped at once in, which reach a remote server.
const REMOTE_ABORT: &[&str] = &["web_search", "web_fetch"];

/// The tools that are not secrecy sinks: they read, here, and send nothing anywhere. Every other
/// tool is a sink (a command, the network, a write, an MCP server, another agent).
const NOT_SINKS: &[&str] = &[
    "read_file",
    "grep",
    "glob",
    "list_dir",
    "command_output",
    "command_stop",
    "tool_search",
    "load_skill",
    "preview_close",
    "memory_search",
    "memory_read",
    crate::turn_changes::TOOL,
];

/// The built-ins that run any tool by name: always sinks.
const ANY_TOOL: &[&str] = &[
    "tools.call_tool",
    "tools.mcp_call",
    "tools.dispatch",
    "tools.dispatch_all",
];

/// Imperium's class table: what happens to a call in flight when its branch is cancelled.
#[derive(Debug, Clone, Default)]
pub struct ClassTable {
    /// Classes the user's configuration sets: MCP tools it marks read-only (remote `abort`),
    /// and an MCP server's `timeout_s` as its tools' drain bound. A server's own claim never
    /// lands here.
    configured: BTreeMap<String, ToolClass>,
}

impl ClassTable {
    /// The table with `tool`'s class set by the user's configuration (a drain bound is clamped
    /// to Ratio's maximum).
    #[must_use]
    pub fn with(mut self, tool: &str, class: ToolClass) -> ClassTable {
        let class = match class.max_running {
            Some(max) => ToolClass {
                max_running: Some(max.min(::ratio::host::MAX_DRAIN)),
                ..class
            },
            None => class,
        };
        self.configured.insert(tool.to_owned(), class);
        self
    }

    /// An MCP tool the user's configuration marks read-only: a remote `abort`.
    #[must_use]
    pub fn read_only_mcp(self, tool: &str) -> ClassTable {
        self.with(tool, ToolClass::abort(true))
    }

    /// An MCP tool bounded by its server's `timeout_s`.
    #[must_use]
    pub fn mcp_timeout(self, tool: &str, timeout_s: u64) -> ClassTable {
        self.with(
            tool,
            ToolClass::drain(Duration::from_secs(timeout_s.max(1))),
        )
    }

    /// A tool's class: the configuration's, else the built-in table's, else `drain` at Ratio's
    /// bound (an unlisted tool).
    #[must_use]
    pub fn class(&self, tool: &str) -> ToolClass {
        if let Some(class) = self.configured.get(tool) {
            return *class;
        }
        if LOCAL_ABORT.contains(&tool) {
            return ToolClass::abort(false);
        }
        if REMOTE_ABORT.contains(&tool) {
            return ToolClass::abort(true);
        }
        if tool.starts_with("browser_") {
            return ToolClass::drain(BROWSER_BOUND);
        }
        ToolClass::UNLISTED
    }

    /// Every tool the table names.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = LOCAL_ABORT
            .iter()
            .chain(REMOTE_ABORT)
            .map(|t| (*t).to_owned())
            .chain(self.configured.keys().cloned())
            .collect();
        names.push("browser_open".to_owned());
        names.sort();
        names.dedup();
        names
    }
}

/// What a call waiting to start registered to take back: a pending approval in a broker. Called
/// under the gate's lock when the call is withdrawn.
type Withdraw = Box<dyn FnOnce() + Send>;

enum GateState {
    Waiting(Vec<Withdraw>),
    Started,
    Withdrawn,
}

/// One call's start-or-withdraw decision, made once under one lock.
pub struct CallGate {
    state: Mutex<GateState>,
}

impl fmt::Debug for CallGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = match &*self.lock() {
            GateState::Waiting(_) => "waiting",
            GateState::Started => "started",
            GateState::Withdrawn => "withdrawn",
        };
        f.debug_struct("CallGate").field("state", &state).finish()
    }
}

impl Default for CallGate {
    fn default() -> Self {
        CallGate {
            state: Mutex::new(GateState::Waiting(Vec::new())),
        }
    }
}

impl CallGate {
    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers what a withdrawal takes back (a pending approval). `false` when the call was
    /// already withdrawn: `withdraw` then ran at once, and the caller asks nothing.
    pub fn on_withdraw(&self, withdraw: impl FnOnce() + Send + 'static) -> bool {
        let mut state = self.lock();
        match &mut *state {
            GateState::Waiting(list) => {
                list.push(Box::new(withdraw));
                true
            }
            GateState::Withdrawn => {
                drop(state);
                withdraw();
                false
            }
            GateState::Started => true,
        }
    }

    /// The call is about to run: `false` when it was withdrawn, and it must not run.
    pub fn start(&self) -> bool {
        let mut state = self.lock();
        match &*state {
            GateState::Waiting(_) => {
                *state = GateState::Started;
                true
            }
            GateState::Started => true,
            GateState::Withdrawn => false,
        }
    }

    /// Withdraws the call if it has not started: every pending request it registered is taken
    /// back (a later answer is discarded) and it never runs. `false` when it already started.
    pub fn withdraw(&self) -> bool {
        let mut state = self.lock();
        match std::mem::replace(&mut *state, GateState::Withdrawn) {
            GateState::Waiting(list) => {
                for withdraw in list {
                    withdraw();
                }
                true
            }
            GateState::Withdrawn => true,
            GateState::Started => {
                *state = GateState::Started;
                false
            }
        }
    }

    /// Whether the call started running.
    pub fn started(&self) -> bool {
        matches!(&*self.lock(), GateState::Started)
    }
}

/// How a dispatched call ended, as the native loop decided it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome {
    /// It ran and succeeded.
    Ok,
    /// It ran and reported failure (or its arguments were invalid).
    Failed,
    /// It was refused before it ran.
    Denied(DeniedBy),
    /// A `tool.before` hook blocked it (the hook's message).
    Blocked(String),
}

/// A dispatched call's result: the text the model would be shown, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dispatched {
    pub text: String,
    pub outcome: CallOutcome,
}

/// A call to run through the engine's dispatch.
#[derive(Debug, Clone)]
pub struct DispatchCall {
    /// The call's id (a program's own call gets one from its effect key).
    pub id: String,
    /// The tool, as the model or program named it.
    pub name: String,
    /// The arguments, as JSON text.
    pub arguments: String,
    /// The frame's scope, from Imperium's own record of the frame.
    pub scope: Arc<Scope>,
    /// The frame's budget ledger (Ratio's, of the evaluation that made the call): what a
    /// subagent the call starts is carved from and charged to.
    pub ledger: super::FrameLedger,
    /// Starts the call, or withdraws it while it waits.
    pub gate: Arc<CallGate>,
    /// The session's approval desk (a dispatcher without a broker of its own asks here).
    pub desk: Arc<ApprovalDesk>,
    /// The frame's tool set is narrower than the session's: a tool that runs other tools
    /// (`run_script`, a subagent) would run them past the frame's set, so it is refused.
    pub tools_narrowed: bool,
    /// The turn's message is in the main conversation (`context.append_turn` or
    /// `context.append_task` ran): what the engine put in it is in view (RATIO-CTX-GATE).
    pub turn_appended: bool,
    /// The tools the frame offers its model, which the answer to an unknown name points at; empty
    /// for a program's own call.
    pub offered: Vec<String>,
}

/// The future a dispatcher returns.
pub type DispatchFuture = Pin<Box<dyn Future<Output = Dispatched> + Send>>;

/// What runs a program's tool calls: the agent whose turn the harness runs.
pub trait Dispatcher: fmt::Debug + Send + Sync {
    /// Runs `call` through the engine's checks and the tool. Must mark `call.gate` started
    /// right before the tool runs (and not run it when that fails), and register a pending
    /// approval's withdrawal with it. Dropping the future stops the call.
    fn dispatch(&self, call: DispatchCall) -> DispatchFuture;
}

/// A call waiting for the agent whose turn the harness runs, with where its result goes.
pub(crate) struct DispatchJob {
    pub(crate) call: DispatchCall,
    /// Dropped by the host when it stops the call (an abort, a deadline, a withdrawal): the
    /// agent then drops the call.
    pub(crate) reply: tokio::sync::oneshot::Sender<Dispatched>,
}

/// The dispatcher of a session's harness turn: each call goes to the agent, which runs it
/// through the native loop's path between the harness's own steps.
pub(crate) struct AgentDispatch(pub(crate) tokio::sync::mpsc::UnboundedSender<DispatchJob>);

impl fmt::Debug for AgentDispatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AgentDispatch")
    }
}

impl Dispatcher for AgentDispatch {
    fn dispatch(&self, call: DispatchCall) -> DispatchFuture {
        let (reply, answer) = tokio::sync::oneshot::channel();
        let sent = self.0.send(DispatchJob { call, reply }).is_ok();
        Box::pin(async move {
            let gone = || Dispatched {
                text: "The turn ended before this call ran, so it did not run.".to_owned(),
                outcome: CallOutcome::Failed,
            };
            if !sent {
                return gone();
            }
            answer.await.unwrap_or_else(|_| gone())
        })
    }
}

/// The frame's `CallScope` as `imperium_policy` decides on it.
#[must_use]
pub fn call_scope(scope: &Scope) -> CallScope {
    let mode = match scope.mode {
        Mode::Plan => PermissionMode::Plan,
        Mode::Ask => PermissionMode::Ask,
        Mode::Default => PermissionMode::Default,
        Mode::Auto => PermissionMode::Auto,
        Mode::AcceptEdits => PermissionMode::AcceptEdits,
        Mode::Full => PermissionMode::Full,
    };
    let rules = scope
        .rules
        .deny
        .iter()
        .filter_map(|r| rule_of(r, RuleAction::Deny))
        .chain(
            scope
                .rules
                .ask
                .iter()
                .filter_map(|r| rule_of(r, RuleAction::Ask)),
        )
        .collect();
    let folders = match &scope.paths {
        Paths::Any => None,
        Paths::Within(folders) => Some(folders.iter().map(ToString::to_string).collect()),
    };
    CallScope {
        mode,
        rules,
        folders,
    }
}

/// The frame's own check, before every other: the tool must be in the frame's tool set.
///
/// # Errors
///
/// `Denied { by: attenuation }` for a tool outside it.
pub fn check_tools(scope: &Scope, tool: &str) -> Result<(), HostError> {
    if scope.tools.allows(tool) {
        Ok(())
    } else {
        Err(HostError::Denied {
            by: DeniedBy::Attenuation,
            message: format!("`{tool}` is outside the frame's tools"),
        })
    }
}

/// Whether a call of `builtin` to `tool` is a secrecy sink.
#[must_use]
pub fn is_sink(builtin: &str, tool: &str) -> bool {
    ANY_TOOL.contains(&builtin) || !NOT_SINKS.contains(&tool)
}

/// The secrecy check at dispatch: a call to a sink is refused when the per-call flag says an
/// argument is labelled, or when any argument is, read from the values themselves (so a host
/// called without Ratio's guard still refuses).
///
/// # Errors
///
/// `Denied { by: secrecy }`.
pub fn check_secrecy(
    builtin: &str,
    tool: &str,
    args: &[(Arc<str>, Value)],
    flag: bool,
) -> Result<(), HostError> {
    let labelled = flag || args.iter().any(|(_, v)| !v.scan().is_empty());
    if labelled && is_sink(builtin, tool) {
        return Err(HostError::Denied {
            by: DeniedBy::Secrecy,
            message: format!("`{tool}` is a secrecy sink, and an argument is labelled secret"),
        });
    }
    Ok(())
}

/// Runs `run` under the call's class, deadline and token: see the module documentation.
///
/// # Errors
///
/// `Timeout` at the deadline or the drain bound; `Cancelled` with how the call ended.
pub(super) async fn run_gated(
    run: impl Future<Output = Dispatched>,
    gate: Arc<CallGate>,
    class: ToolClass,
    cancel: CancelToken,
    deadline: Option<Instant>,
    stopped: Arc<AtomicBool>,
    in_defer: bool,
) -> Result<Dispatched, HostError> {
    let bound = class.max_running.map(|max| Instant::now() + max);
    let timeout = |what: &str| HostError::Timeout {
        message: format!("the call passed its {what}"),
    };
    let mut run = std::pin::pin!(run);
    // The call is polled first, so one that starts at once is running before a token that has
    // already fired is looked at.
    // At the deadline or the bound, a call that has not started is withdrawn first: a pending
    // approval is taken back (`PermissionWithdrawn`), and a later answer never starts it.
    tokio::select! {
        biased;
        out = &mut run => return Ok(out),
        () = sleep_until(deadline) => {
            gate.withdraw();
            return Err(timeout("deadline"));
        }
        () = sleep_until(bound) => {
            gate.withdraw();
            return Err(timeout("bound"));
        }
        () = cancel.cancelled(), if !in_defer => {}
    }
    if gate.withdraw() {
        return Err(HostError::Cancelled(CancelOutcome::Withdrawn));
    }
    if stopped.load(Ordering::SeqCst) || class.class == ::ratio::host::CancelClass::Drain {
        // Runs to its end, its deadline or its bound; its result is discarded.
        tokio::select! {
            biased;
            _ = &mut run => Err(HostError::Cancelled(CancelOutcome::Drained)),
            () = sleep_until(deadline) => Err(timeout("deadline")),
            () = sleep_until(bound) => Err(timeout("bound")),
        }
    } else {
        Err(HostError::Cancelled(if class.remote {
            CancelOutcome::Abandoned
        } else {
            CancelOutcome::Aborted
        }))
    }
}

/// What a tool call turned into once its checks passed.
pub(super) enum Begun {
    /// `turn.changes`, which the host answers itself.
    Changes,
    /// A call for the dispatcher.
    Dispatch(DispatchCall),
    /// A model's calls on a conversation (`tools.dispatch`, `tools.dispatch_all`).
    Model(ModelCalls),
}

/// The calls a `tools.dispatch` or `tools.dispatch_all` was given, checked, in the calls' order,
/// with the conversation their results join.
pub(super) struct ModelCalls {
    /// The frame that writes to the conversation.
    owner: String,
    conv: i64,
    /// `dispatch_all`: answered with every result; `dispatch`: with the one.
    all: bool,
    steps: Vec<Step>,
}

/// One model call of a dispatch, after the host's own checks.
enum Step {
    /// Refused here, before the agent saw it: its result.
    Refused(ToolResult),
    /// `turn.changes`, which the host answers itself.
    Changes(ToolCall),
    /// For the agent, through the native loop's path.
    Run(ToolCall, DispatchCall),
}

/// A typed result's text, unlabelled.
fn plain(text: String) -> ::ratio::host::Labelled<String> {
    ::ratio::host::Labelled::plain(text)
}

/// How a call the agent ran ended, as the program's `ToolResult`.
fn result_of(call: &ToolCall, done: Dispatched) -> ToolResult {
    let text = plain(done.text);
    match done.outcome {
        CallOutcome::Ok => ToolResult::ok(call, text),
        CallOutcome::Failed => ToolResult::failed(call, text),
        CallOutcome::Denied(by) => ToolResult::denied(call, by, text),
        // The hook is named by the event it ran on; its message is the text.
        CallOutcome::Blocked(_) => ToolResult::blocked(call, "tool.before", text),
    }
}

impl super::RatioHost {
    /// The checks a call passes before it is dispatched, in order: the frame's record, the
    /// frame's tool set (its `CallScope`), the secrecy of its arguments; then what runs it.
    pub(super) fn begin_call(
        &self,
        frame: &::ratio::frame::FrameCtx,
        call: &::ratio::host::ToolInvocation,
    ) -> Result<Begun, HostError> {
        // The frame's scope from Imperium's own record, never from the context passed in: a
        // frame forged wider than what was opened gets what was opened.
        let scope = self
            .frames
            .scope_of(&frame.path)
            .ok_or_else(|| HostError::Denied {
                by: DeniedBy::Attenuation,
                message: format!("no record of the frame `{}`", frame.path),
            })?;
        let builtin = &*call.builtin;
        if matches!(builtin, "tools.dispatch" | "tools.dispatch_all") {
            check_secrecy(builtin, &call.tool, &call.args, call.secret)?;
            return self
                .begin_model_calls(frame, call, &scope)
                .map(Begun::Model);
        }
        let tool = &*call.tool;
        check_tools(&scope, tool)?;
        check_secrecy(builtin, tool, &call.args, call.secret)?;
        if tool == crate::turn_changes::TOOL {
            return Ok(Begun::Changes);
        }
        let arguments = match builtin {
            "tools.call_tool" | "tools.mcp_call" => self.arguments_json(call.arg("arguments"))?,
            _ => {
                return Err(HostError::unsupported(format!(
                    "`{builtin}`: a typed tool built-in's result is not built yet; call the tool \
                     through `tools.call_tool(\"{tool}\", arguments)`"
                )));
            }
        };
        if self.dispatcher.is_none() {
            return Err(super::no_tools(tool));
        }
        let n = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        let tools_narrowed = scope.tools != self.scope.tools;
        let width = scope.width;
        Ok(Begun::Dispatch(DispatchCall {
            id: format!("ratio-{n}"),
            name: tool.to_owned(),
            arguments,
            scope,
            ledger: super::FrameLedger {
                ledgers: frame.ledgers.clone(),
                node: frame.node,
                width,
            },
            gate: Arc::new(CallGate::default()),
            desk: Arc::clone(&self.desk),
            tools_narrowed,
            turn_appended: *super::lock(&self.turn_appended),
            offered: Vec::new(),
        }))
    }

    /// A `Json` argument as JSON text (`{}` when the program gave none).
    fn arguments_json(&self, value: Option<&Value>) -> Result<String, HostError> {
        let Some(value) = value.filter(|v| !v.is_none()) else {
            return Ok("{}".to_owned());
        };
        let prepared = super::lock(&self.prepared).clone();
        match prepared {
            Some(prepared) => Ok(::ratio::interp::to_json_text(&prepared, value)),
            None => Err(HostError::Invalid {
                message: "the call's arguments cannot be read: no program is loaded".to_owned(),
            }),
        }
    }

    /// The checks of a model's calls on a conversation: each must be pending on it (once), and
    /// then each is checked on its own. A tool outside the frame's set is refused here as
    /// `Denied { attenuation }`, and a call with labelled arguments as `Denied { secrecy }`;
    /// only in a frame whose tool set is the session's own does a tool outside it go to the
    /// agent, which refuses it as the native loop refuses a model's call to it (a tool the
    /// profile removed, an unknown name), so the twins are decided alike.
    fn begin_model_calls(
        &self,
        frame: &::ratio::frame::FrameCtx,
        call: &::ratio::host::ToolInvocation,
        scope: &Arc<Scope>,
    ) -> Result<ModelCalls, HostError> {
        let builtin = &*call.builtin;
        let conv = call
            .arg("conv")
            .and_then(Value::as_int)
            .ok_or_else(|| HostError::Invalid {
                message: format!("`{builtin}`: `conv` is missing"),
            })?;
        let calls = call.tool_calls()?;
        if calls.is_empty() {
            return Err(HostError::Invalid {
                message: format!("`{builtin}`: no tool call was given"),
            });
        }
        let pending = self.convs.pending_calls(conv)?;
        let mut seen = std::collections::BTreeSet::new();
        for c in &calls {
            if !seen.insert(c.id.clone()) {
                return Err(HostError::Invalid {
                    message: format!("`{builtin}`: the call `{}` is given twice", c.id),
                });
            }
            if !pending.iter().any(|p| *p.id == *c.id && *p.name == *c.name) {
                return Err(HostError::Invalid {
                    message: format!(
                        "`{builtin}`: the call `{}` to `{}` is not pending on conversation {conv}",
                        c.id, c.name
                    ),
                });
            }
        }
        if self.dispatcher.is_none() {
            return Err(super::no_tools(&calls[0].name));
        }
        let offered: Vec<String> = self
            .offered_specs(frame, None)
            .into_iter()
            .map(|t| t.name)
            .collect();
        let steps = calls
            .into_iter()
            .map(|c| {
                let name = c.name.to_string();
                // Only a frame with the session's own tool set hands an outside tool to the
                // agent: a narrower frame never lets one through, whatever the agent would do.
                let narrowed = self.scope.tools.allows(&name) || scope.tools != self.scope.tools;
                if !scope.tools.allows(&name) && narrowed {
                    let mut text = format!(
                        "error: {name} is not among this harness frame's tools; it was not run."
                    );
                    if self.unknown_to_session(&name) && !offered.is_empty() {
                        text.push('\n');
                        text.push_str(&crate::agent::call_repair::name_hint(&name, &offered));
                    }
                    return Step::Refused(ToolResult::denied(
                        &c,
                        DeniedBy::Attenuation,
                        plain(text),
                    ));
                }
                if call.secret || !c.arguments.labels.is_empty() {
                    let text = format!(
                        "error: {name} was refused: an argument is labelled secret and {name} \
                         could send it out of this machine; it was not run."
                    );
                    if is_sink(builtin, &name) {
                        return Step::Refused(ToolResult::denied(
                            &c,
                            DeniedBy::Secrecy,
                            plain(text),
                        ));
                    }
                }
                if name == crate::turn_changes::TOOL
                    && scope.tools.allows(&name)
                    && !crate::agent::call_repair::unreadable(&c.arguments.value)
                {
                    return Step::Changes(c);
                }
                let dispatch = DispatchCall {
                    id: c.id.to_string(),
                    name,
                    arguments: c.arguments.value.clone(),
                    scope: Arc::clone(scope),
                    ledger: super::FrameLedger {
                        ledgers: frame.ledgers.clone(),
                        node: frame.node,
                        width: scope.width,
                    },
                    gate: Arc::new(CallGate::default()),
                    desk: Arc::clone(&self.desk),
                    tools_narrowed: scope.tools != self.scope.tools,
                    turn_appended: *super::lock(&self.turn_appended),
                    offered: offered.clone(),
                };
                Step::Run(c, dispatch)
            })
            .collect();
        Ok(ModelCalls {
            owner: self.owner_of(frame, conv),
            conv,
            all: builtin == "tools.dispatch_all",
            steps,
        })
    }

    /// Whether the session has no tool `name` at all, as far as its model was told: with tool
    /// loading on, the tools behind `call_tool` are not listed, so none is called unknown.
    fn unknown_to_session(&self, name: &str) -> bool {
        !self
            .tool_specs
            .iter()
            .any(|t| t.name == name || t.name == "call_tool")
    }

    /// Runs a model's checked calls in order, each through the dispatcher under its own class,
    /// the effect's deadline and token, and appends each result to the conversation as it
    /// ends, paired with its call. The answer is the typed results Ratio pairs with the calls
    /// by id. A cancellation or a deadline ends the dispatch with that error; the results
    /// already appended stay.
    pub(super) fn dispatch_model_calls(
        self: &Arc<Self>,
        calls: ModelCalls,
        cx: ::ratio::host::EffectCtx,
        in_defer: bool,
    ) -> ::ratio::host::HostFuture<Result<::ratio::host::ToolOutcome, HostError>> {
        let host = Arc::clone(self);
        self.spawn(async move {
            let ModelCalls {
                owner,
                conv,
                all,
                steps,
            } = calls;
            let mut results = Vec::with_capacity(steps.len());
            for step in steps {
                let result = match step {
                    Step::Refused(result) => {
                        if let Some(points) = &host.safe_points {
                            // Another made-up name each time is the same mistake.
                            let unknown = host.unknown_to_session(&result.name);
                            let tool: &str = if unknown {
                                "unknown tool"
                            } else {
                                &result.name
                            };
                            points.refused(tool);
                        }
                        result
                    }
                    Step::Changes(call) => match host.turn_changes().await {
                        Ok(outcome) => ToolResult::ok(
                            &call,
                            plain(
                                outcome
                                    .value
                                    .field("text")
                                    .and_then(|t| t.as_text().map(str::to_owned))
                                    .unwrap_or_default(),
                            ),
                        ),
                        Err(HostError::NotFound { message } | HostError::Invalid { message }) => {
                            ToolResult::failed(&call, plain(format!("error: {message}")))
                        }
                        Err(e) => ToolResult::failed(&call, plain(format!("error: {e:?}"))),
                    },
                    Step::Run(call, dispatch) => {
                        let Some(dispatcher) = host.dispatcher.clone() else {
                            return Err(super::no_tools(&dispatch.name));
                        };
                        let class = host.classes.class(&dispatch.name);
                        let gate = Arc::clone(&dispatch.gate);
                        let done = run_gated(
                            dispatcher.dispatch(dispatch),
                            gate,
                            class,
                            cx.cancel.clone(),
                            cx.deadline,
                            Arc::clone(&host.stopped),
                            in_defer,
                        )
                        .await?;
                        result_of(&call, done)
                    }
                };
                host.convs.answer_call(
                    &owner,
                    conv,
                    &result.call_id,
                    result.text.value.clone(),
                    result.text.labels,
                )?;
                results.push(result);
            }
            Ok(if all {
                ::ratio::host::ToolOutcome::results(&results)
            } else {
                ::ratio::host::ToolOutcome::result(&results[0])
            })
        })
    }

    /// Runs a checked call through the dispatcher under its class, deadline and token, and
    /// turns how it ended into the built-in's result or error. The dispatcher is called before
    /// anything is spawned, so a request it queues (an approval) is pending before the call's
    /// future is first polled.
    pub(super) fn dispatch_call(
        self: &Arc<Self>,
        call: DispatchCall,
        cx: ::ratio::host::EffectCtx,
        in_defer: bool,
    ) -> ::ratio::host::HostFuture<Result<::ratio::host::ToolOutcome, HostError>> {
        let Some(dispatcher) = self.dispatcher.clone() else {
            return super::ready(Err(super::no_tools(&call.name)));
        };
        let class = self.classes.class(&call.name);
        let gate = Arc::clone(&call.gate);
        let (id, name) = (call.id.clone(), call.name.clone());
        let run = dispatcher.dispatch(call);
        let stopped = Arc::clone(&self.stopped);
        self.spawn(async move {
            let done = run_gated(
                run,
                gate,
                class,
                cx.cancel.clone(),
                cx.deadline,
                stopped,
                in_defer,
            )
            .await?;
            outcome_of(done, &id, &name)
        })
    }
}

/// The built-in's result, or its error, for how a dispatched call ended.
fn outcome_of(
    done: Dispatched,
    id: &str,
    name: &str,
) -> Result<::ratio::host::ToolOutcome, HostError> {
    match done.outcome {
        CallOutcome::Ok => {
            let value = Value::record(vec![
                ("call_id", Value::text(id)),
                ("name", Value::text(name)),
                ("text", Value::text(&done.text)),
            ])
            .map_err(|fault| HostError::Invalid {
                message: format!("`{name}`: the result is too large to return ({fault:?})"),
            })?;
            Ok(::ratio::host::ToolOutcome { value })
        }
        CallOutcome::Failed => Err(HostError::ToolFailed {
            message: ::ratio::host::Labelled::plain(done.text),
            data: Value::none(),
        }),
        CallOutcome::Denied(by) => Err(HostError::Denied {
            by,
            message: done.text,
        }),
        CallOutcome::Blocked(_) => Err(HostError::Denied {
            by: DeniedBy::Hook,
            message: done.text,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_table_matches_ratios_chapter() {
        let table = ClassTable::default();
        assert_eq!(table.class("read_file"), ToolClass::abort(false));
        assert_eq!(table.class("web_fetch"), ToolClass::abort(true));
        assert_eq!(table.class("write_file"), ToolClass::UNLISTED);
        assert_eq!(table.class("run_command"), ToolClass::UNLISTED);
        // A server's own read-only claim never makes a tool abort; only the configuration does.
        assert_eq!(table.class("mcp__s__lookup"), ToolClass::UNLISTED);
        let table = table
            .read_only_mcp("mcp__s__lookup")
            .mcp_timeout("mcp__s__slow", 30)
            .with(
                "mcp__s__huge",
                ToolClass::drain(Duration::from_secs(1 << 20)),
            );
        assert_eq!(table.class("mcp__s__lookup"), ToolClass::abort(true));
        assert_eq!(
            table.class("mcp__s__slow").max_running,
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            table.class("mcp__s__huge").max_running,
            Some(::ratio::host::MAX_DRAIN)
        );
        assert_eq!(table.class("browser_open").max_running, Some(BROWSER_BOUND));
        for name in table.names() {
            assert!(table.class(&name).is_bounded(), "{name}");
        }
    }

    #[test]
    fn withdrawing_and_starting_are_one_decision() {
        let gate = CallGate::default();
        let taken = Arc::new(AtomicBool::new(false));
        let t = Arc::clone(&taken);
        assert!(gate.on_withdraw(move || t.store(true, Ordering::SeqCst)));
        assert!(gate.withdraw());
        assert!(
            taken.load(Ordering::SeqCst),
            "the pending request is taken back"
        );
        assert!(!gate.start(), "a withdrawn call never starts");
        // Registered after the withdrawal: taken back at once.
        let late = Arc::new(AtomicBool::new(false));
        let l = Arc::clone(&late);
        assert!(!gate.on_withdraw(move || l.store(true, Ordering::SeqCst)));
        assert!(late.load(Ordering::SeqCst));

        let gate = CallGate::default();
        assert!(gate.start());
        assert!(!gate.withdraw(), "a started call is not withdrawn");
        assert!(gate.started());
    }

    #[test]
    fn a_sink_refuses_a_labelled_argument_with_or_without_the_flag() {
        let secret = Value::text("k").with_labels(::ratio::Labels::source(0));
        let args = vec![(Arc::from("command"), secret)];
        assert!(matches!(
            check_secrecy("tools.run_command", "run_command", &args, false),
            Err(HostError::Denied {
                by: DeniedBy::Secrecy,
                ..
            })
        ));
        assert!(check_secrecy("tools.read_file", "read_file", &args, true).is_ok());
        assert!(check_secrecy("tools.call_tool", "read_file", &[], true).is_err());
        assert!(check_secrecy("tools.write_file", "write_file", &[], false).is_ok());
    }

    #[test]
    fn a_frames_scope_maps_onto_the_policys_call_scope() {
        let mut scope = Scope::session();
        scope.mode = Mode::Plan;
        scope.rules.deny.insert(Arc::from("run_command(rm *)"));
        scope.rules.ask.insert(Arc::from("write_file"));
        scope.rules.allow.insert(Arc::from("web_fetch"));
        scope.paths = Paths::Within(
            [::ratio::frame::Folder::parse("/work").expect("a folder")]
                .into_iter()
                .collect(),
        );
        let c = call_scope(&scope);
        assert_eq!(c.mode, PermissionMode::Plan);
        assert_eq!(
            c.rules.len(),
            2,
            "allow rules widen nothing and are left out"
        );
        assert_eq!(c.folders, Some(vec!["/work".to_owned()]));
    }
}
