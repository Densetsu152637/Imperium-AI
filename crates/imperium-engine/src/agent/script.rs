//! Code mode: the `run_script` tool.
//!
//! The agent writes a short Python program whose functions are its own tools. The program runs
//! in a confined worker ([`imperium_script`]) that suspends at every call and every name it
//! reads; this driver answers each one on the agent's own task. A call is built into an
//! ordinary [`ToolCall`] and runs through [`Agent::run_call`], the path of a direct call, so the
//! same refusals, hooks, permission rules, approvals and events apply to it. Only what the
//! program prints (bounded), a traceback when it failed, and a one-line summary of the calls
//! it made go back to the model.
//!
//! The worker is untrusted. Every call it reports is admitted against the tools the program
//! may call *now* ([`Agent::script_resolve`]), and [`Agent::program_refusal`] checks the call
//! again at dispatch, before anything else looks at it.

use std::time::Duration;

use imperium_script::{
    Admission, Call, HandleTable, Limits, MontyObject, ObjectRef, ScriptError, ScriptEvent,
    ScriptRunner,
};
use serde_json::{Map, Value};

use super::*;

/// The tool's name.
pub(super) const RUN_SCRIPT: &str = "run_script";

/// What an approval request for a call a program made starts with (after the bridge's marker).
pub(super) const SUMMARY_PREFIX: &str = "From a program: ";

/// What the system prompt says about the tool while it is offered.
pub(super) const SCRIPT_SENTENCE: &str = "For counting, filtering, arithmetic or combining many results, write a run_script program that calls your tools and prints only the answer.";

/// Most characters of an inner call's failure the program sees as its exception message.
const ERROR_CHARS: usize = 2_000;
/// Most characters of a traceback in the result.
const TRACEBACK_CHARS: usize = 2_000;
/// Most characters of the summary line.
const SUMMARY_CHARS: usize = 300;
/// Largest inner result passed into a program, in bytes.
const MAX_INNER_RESULT: usize = 4 * 1024 * 1024;
/// How deep a Python value may nest on its way into a tool's arguments.
const MAX_DEPTH: usize = 32;
/// The function a program calls to reach a tool by any name: `tool("name", **arguments)`.
const TOOL_FUNCTION: &str = "tool";
/// How often an inner call that is waiting for an approval looks again at the program's wall
/// deadline (the wait does not count against it, so the deadline moves while it lasts).
const WAIT_RECHECK: Duration = Duration::from_millis(250);

/// Tools a program may not call: ones that act on the agent's own conversation or tool list,
/// that wait on people or other agents, that write memory, that install or remove extensions,
/// and the tool itself and the two loader tools (a program calls tools directly).
const REFUSED: [&str; 26] = [
    RUN_SCRIPT,
    TOOL_SEARCH,
    CALL_TOOL,
    "spawn_agent",
    "await_tasks",
    "steer_agent",
    "queue_agent",
    "list_agents",
    "resume_agent",
    "delegate_chunks",
    "keep_as_knowledge",
    "ask_agent",
    "list_knowledge_agents",
    "ask_user",
    "request_clarification",
    "start_session",
    "update_plan",
    "update_state",
    LOAD_SKILL,
    ACTIVATE_PLUGIN,
    "context_load",
    "memory_remember",
    "memory_edit",
    "memory_forget",
    "install_extension",
    "uninstall_extension",
];

/// Whether a program may not call the tool `name`.
pub(super) fn script_refused(name: &str) -> bool {
    REFUSED.contains(&name)
}

/// The six pieces of per-call state of the agent a program saves and puts back.
#[derive(Debug, Default)]
struct Saved {
    pending_rewrite: Option<String>,
    rewritten_from: Option<String>,
    ran_rewritten: Option<String>,
    call_started: bool,
    call_args_failed: bool,
    last_tool_ok: bool,
}

/// The program an agent is running now. Present from the program's start to its end; it says
/// which calls came from a program and carries what the program's approvals may still wait.
#[derive(Debug)]
pub(super) struct Program {
    /// The id of the `run_script` call.
    parent: String,
    /// The program's code, for the classifier's input.
    code: String,
    /// What is left of the program's total wait for approvals.
    approval_left: Duration,
    /// How long the program has waited for approvals (its wall budget leaves that out). Shared,
    /// so an inner call's wall deadline can be read while the call holds the agent.
    clock: Arc<Mutex<WaitClock>>,
    saved: Saved,
}

/// A program's time spent waiting for approvals, including a wait under way.
#[derive(Debug, Default)]
struct WaitClock {
    /// The waits that ended.
    waited: Duration,
    /// When the wait under way began.
    since: Option<Instant>,
}

impl WaitClock {
    /// The time waited so far, the wait under way included.
    fn waited(&self) -> Duration {
        self.waited
            .saturating_add(self.since.map_or(Duration::ZERO, |since| since.elapsed()))
    }
}

#[derive(Deserialize)]
struct Args {
    code: String,
}

/// One tool call a program made, for the summary line.
struct Made {
    tool: String,
    ok: bool,
}

/// How a program ended.
enum Ended {
    /// The program ran to its end or raised; its worker is gone.
    Done(Result<(), ScriptError>),
    Stopped,
    TooManyCalls(usize),
    /// The wall budget ran out while the program's call of this tool ran; the call was stopped.
    OutOfTime(String),
}

impl Agent {
    /// Whether this agent is offered `run_script`: a runner exists, the mode is on for the
    /// agent's model (`auto` means a model on this machine), and the agent is one that may run
    /// programs (not a single-call agent, a fork whose frozen list lacks the tool, or a workspace
    /// that starts no process on this machine).
    pub(super) fn code_mode(&self) -> bool {
        self.shared.script.is_some()
            && !self.single_call
            && self.shared.workspace.host_processes_allowed()
            && match &self.fork {
                // A question's fork answers with its source's frozen tool list: it runs programs
                // only if the source was offered `run_script` and the setting is still on for
                // the model (a list frozen before the setting was turned off does not count).
                Some(fork) => {
                    fork.program && mode_on(self.shared.harness.code_mode, self.model.local)
                }
                None => mode_on(self.shared.harness.code_mode, self.model.local),
            }
    }

    /// The code-mode sentence for the system prompt: empty unless `run_script` is offered.
    pub(super) fn script_prompt(&self) -> String {
        if self.code_mode() {
            SCRIPT_SENTENCE.to_string()
        } else {
            String::new()
        }
    }

    /// Whether a program of this agent is running.
    pub(super) fn in_program(&self) -> bool {
        lock(&self.program).is_some()
    }

    /// The id of the running program's own call.
    pub(super) fn program_parent(&self) -> Option<String> {
        lock(&self.program)
            .as_ref()
            .map(|program| program.parent.clone())
    }

    /// The running program's code.
    pub(super) fn program_code(&self) -> Option<String> {
        lock(&self.program)
            .as_ref()
            .map(|program| program.code.clone())
    }

    /// What is left of the running program's wait for approvals; `None` outside a program.
    pub(super) fn program_approval_left(&self) -> Option<Duration> {
        lock(&self.program)
            .as_ref()
            .map(|program| program.approval_left)
    }

    /// The running program starts waiting for an approval: until [`Agent::note_program_wait`]
    /// its wall deadline moves with the wait.
    pub(super) fn program_wait_begins(&self) {
        if let Some(program) = lock(&self.program).as_ref() {
            lock(&program.clock).since = Some(Instant::now());
        }
    }

    /// Records time the running program spent waiting for an approval; the wait has ended.
    pub(super) fn note_program_wait(&self, waited: Duration) {
        if let Some(program) = lock(&self.program).as_mut() {
            let mut clock = lock(&program.clock);
            clock.waited = clock.waited.saturating_add(waited);
            clock.since = None;
            drop(clock);
            program.approval_left = program.approval_left.saturating_sub(waited);
        }
    }

    /// How long the running program has waited for approvals.
    fn program_waited(&self) -> Duration {
        lock(&self.program)
            .as_ref()
            .map_or(Duration::ZERO, |program| lock(&program.clock).waited())
    }

    /// The running program's approval clock, to read while one of its calls holds the agent.
    fn program_clock(&self) -> Option<Arc<Mutex<WaitClock>>> {
        lock(&self.program)
            .as_ref()
            .map(|program| Arc::clone(&program.clock))
    }

    /// Marks a hook's payload as one for a call a program made.
    pub(super) fn mark_program_call(&self, payload: &mut Value) {
        if let Some(parent) = self.program_parent() {
            payload["parent_call_id"] = Value::from(parent);
            payload["from_program"] = Value::from(true);
        }
    }

    /// The folders the file calls of the latest program worked in, taken for the turn loop.
    pub(super) fn take_program_touched(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *lock(&self.program_touched))
    }

    /// Why a call made while a program runs may not run, whatever the program's worker said:
    /// the tool is one programs may not call, or is not among the agent's tools now.
    pub(super) fn program_refusal(&self, name: &str) -> Option<String> {
        if !self.in_program() {
            return None;
        }
        if script_refused(name) {
            return Some(refused_message(name));
        }
        (!self.in_universe(name))
            .then(|| format!("{name} is not one of your tools; it was not run"))
    }

    /// The engine's tool a name stands for, when a program may call it now: the name is in the
    /// agent's tools as they are at this moment and is not one a program may not call.
    fn script_resolve(&self, name: &str) -> Option<String> {
        let engine = self.engine_name(name).unwrap_or_else(|| name.to_string());
        if script_refused(&engine) || script_refused(name) {
            return None;
        }
        self.in_universe(&engine).then_some(engine)
    }

    /// Starts a program: saves the six per-call fields and clears them, so an inner call sets
    /// and reads them as a direct call does.
    fn begin_program(&self, parent: &str, code: &str, approvals: Duration) {
        let saved = Saved {
            pending_rewrite: lock(&self.pending_rewrite).take(),
            rewritten_from: lock(&self.rewritten_from).take(),
            ran_rewritten: lock(&self.ran_rewritten).take(),
            call_started: self.call_started.swap(false, Ordering::SeqCst),
            call_args_failed: self.call_args_failed.swap(false, Ordering::SeqCst),
            last_tool_ok: self.last_tool_ok.load(Ordering::SeqCst),
        };
        lock(&self.program_touched).clear();
        *lock(&self.program) = Some(Program {
            parent: parent.to_string(),
            code: code.to_string(),
            approval_left: approvals,
            clock: Arc::new(Mutex::new(WaitClock::default())),
            saved,
        });
    }

    /// Ends the running program, if any: puts the six fields back and clears the program, so
    /// the agent's next direct call is not taken for one a program made. Safe to call at any
    /// time; a program whose call was dropped mid-way (its turn was cancelled) is ended by the
    /// next round of tool calls before anything runs (the turn loop) and by any call that starts
    /// afresh ([`Agent::run_tool`]).
    pub(super) fn end_program(&self) {
        let Some(program) = lock(&self.program).take() else {
            return;
        };
        let saved = program.saved;
        *lock(&self.pending_rewrite) = saved.pending_rewrite;
        *lock(&self.rewritten_from) = saved.rewritten_from;
        *lock(&self.ran_rewritten) = saved.ran_rewritten;
        self.call_started
            .store(saved.call_started, Ordering::SeqCst);
        self.call_args_failed
            .store(saved.call_args_failed, Ordering::SeqCst);
        self.last_tool_ok
            .store(saved.last_tool_ok, Ordering::SeqCst);
    }

    /// Runs one `run_script` call: the tool's own hooks, the program, and its result. `name`
    /// and `arguments` are the call as the tool runner resolved it, so this file reads no raw
    /// call field (see `catalog`'s raw-read guard).
    pub(super) async fn run_script_call(
        &mut self,
        call: &ToolCall,
        name: &str,
        arguments: &str,
    ) -> String {
        let Some(runner) = self.shared.script.clone().filter(|_| self.code_mode()) else {
            return self.tool_finished(
                call,
                name,
                false,
                format!("error: {name} is not one of your tools; it was not run"),
                None,
            );
        };
        let args: Args = match parse(arguments) {
            Ok(args) => args,
            Err(error) => {
                self.call_args_failed.store(true, Ordering::SeqCst);
                return self.tool_finished(call, name, false, format!("error: {error}"), None);
            }
        };
        let limit = self.shared.harness.script_code_chars as usize;
        let length = args.code.chars().count();
        if length > limit {
            self.call_args_failed.store(true, Ordering::SeqCst);
            return self.tool_finished(
                call,
                name,
                false,
                format!(
                    "error: the program is {length} characters and the limit is {limit} \
                     (harness.script_code_chars); write a shorter one. It was not run."
                ),
                None,
            );
        }
        let summary = self.annotate("run a program".to_string());
        // A hook on `run_script` gates the program as a whole: it may block it or rewrite the
        // code, which then runs through these same checks. It does not see the calls the
        // program makes; those reach hooks one by one.
        match self.before_tool(name, arguments).await {
            Hooked::Run => {}
            Hooked::Blocked(blocked) => {
                return self.tool_finished(call, name, false, blocked, None);
            }
            Hooked::Rewrite(new) => {
                *lock(&self.pending_rewrite) = Some(new);
                return String::new();
            }
        }
        let Some(started) = self.tool_started(call, name, summary) else {
            return self.tool_finished(call, name, false, super::tools::WITHDRAWN.into(), None);
        };
        let (ok, output) = self.drive_program(call, &args.code, runner).await;
        let output = self.after_tool(name, arguments, ok, output).await;
        self.tool_finished(call, name, ok, output, Some(started))
    }

    /// Runs the program to its end and assembles what the model reads.
    async fn drive_program(
        &mut self,
        call: &ToolCall,
        code: &str,
        runner: Arc<dyn ScriptRunner>,
    ) -> (bool, String) {
        let harness = &self.shared.harness;
        let limits = Limits {
            memory_mb: u64::from(harness.script_memory_mb),
            exec: Duration::from_secs(u64::from(harness.script_exec_secs)),
            suspensions: harness.script_suspensions as usize,
            ..Limits::default()
        };
        let budgets = Budgets {
            calls: harness.script_calls as usize,
            wall: Duration::from_secs(harness.script_wall_secs),
            output: harness.script_output_chars as usize,
        };
        let approvals = Duration::from_secs(harness.script_approval_wait_secs);
        self.begin_program(&call.id, code, approvals);
        let result = self
            .run_program(call, code, runner.as_ref(), &limits, &budgets)
            .await;
        self.end_program();
        result
    }

    async fn run_program(
        &mut self,
        call: &ToolCall,
        code: &str,
        runner: &dyn ScriptRunner,
        limits: &Limits,
        budgets: &Budgets,
    ) -> (bool, String) {
        let begun = Instant::now();
        let mut printed = Printed::new(budgets.output);
        let mut made: Vec<Made> = Vec::new();
        // Waiting for a free worker counts against the wall budget.
        let mut program = match tokio::time::timeout(budgets.wall, runner.start(code, limits)).await
        {
            Ok(Ok(program)) => program,
            Ok(Err(error)) => return (false, format!("error: {error}")),
            Err(_) => {
                return (
                    false,
                    "error: no worker was free in time, so the program did not run".to_string(),
                );
            }
        };
        let mut handles = HandleTable::new();
        let mut inner = 0_usize;
        let ended = loop {
            if self.shared.controls.is_stopped() {
                break Ended::Stopped;
            }
            // The wall budget leaves out the time spent waiting on approvals.
            let deadline = begun + budgets.wall + self.program_waited();
            match program.next_until(Some(deadline)).await {
                ScriptEvent::Print(text) => printed.push(&text),
                ScriptEvent::NameLookup(name) => {
                    let function = self.lookup(&name, &mut handles);
                    if let Err(error) = program.resume_name(function).await {
                        break Ended::Done(Err(error));
                    }
                }
                ScriptEvent::Call(requested) => {
                    let verdict = self.admitted(&requested, &handles);
                    if inner >= budgets.calls && verdict.is_ok() {
                        break Ended::TooManyCalls(budgets.calls);
                    }
                    let answer = match verdict {
                        Err(why) => Err(why),
                        Ok((tool, spec)) => {
                            inner += 1;
                            let arguments = tool_arguments(&spec, &requested);
                            match arguments {
                                Err(why) => {
                                    made.push(Made { tool, ok: false });
                                    Err(why)
                                }
                                Ok(arguments) => {
                                    let wall_end = begun + budgets.wall;
                                    let Some(ran) = self
                                        .run_inner(call, inner, &tool, arguments, wall_end)
                                        .await
                                    else {
                                        made.push(Made {
                                            tool: tool.clone(),
                                            ok: false,
                                        });
                                        break Ended::OutOfTime(tool);
                                    };
                                    made.push(Made {
                                        tool,
                                        ok: ran.is_ok(),
                                    });
                                    ran
                                }
                            }
                        }
                    };
                    let resumed = match answer {
                        Ok(text) => program.resume_value(MontyObject::string(text)).await,
                        Err(message) => program.resume_error(message).await,
                    };
                    if let Err(error) = resumed {
                        break Ended::Done(Err(error));
                    }
                }
                ScriptEvent::Done(result) => break Ended::Done(result),
            }
        };
        // A program that did not end by itself still has its worker; this kills it and waits.
        match &ended {
            Ended::Done(_) => drop(program),
            Ended::Stopped | Ended::TooManyCalls(_) | Ended::OutOfTime(_) => {
                program.finish().await;
            }
        }
        assemble(&ended, printed, &made)
    }

    /// Answers a name the program read: a host function when the program may call a tool of
    /// that name (or the name `tool`, and the names it may not call, which raise when called),
    /// `None` for `NameError`.
    fn lookup(&self, name: &str, handles: &mut HandleTable) -> Option<String> {
        if name == TOOL_FUNCTION {
            handles.issue(TOOL_FUNCTION, TOOL_FUNCTION);
            return Some(name.to_string());
        }
        if script_refused(name) {
            // Not issued: the call raises "cannot be called from a program".
            return Some(name.to_string());
        }
        let tool = self.script_resolve(name)?;
        handles.issue(name, &tool);
        Some(name.to_string())
    }

    /// Decides a call the worker reported, as it stands now: the tool it names and that tool's
    /// spec, or the reason it may not run. The worker is untrusted, so the name is resolved
    /// again here whatever it looked up earlier.
    fn admitted(&self, call: &Call, handles: &HandleTable) -> Result<(String, ToolSpec), String> {
        let named = if call.function == TOOL_FUNCTION {
            if handles.issued(TOOL_FUNCTION).is_none() {
                return Err(format!(
                    "{TOOL_FUNCTION} is not a function this program was given"
                ));
            }
            match call.args.first().and_then(|value| value.as_ref().as_str()) {
                Some(name) => name.to_string(),
                None => {
                    return Err("tool() takes the tool's name first: tool(\"name\", ...)".into());
                }
            }
        } else {
            call.function.clone()
        };
        if script_refused(&named) {
            return Err(refused_message(&named));
        }
        let tool = if call.function == TOOL_FUNCTION {
            self.script_resolve(&named)
                .ok_or_else(|| format!("{named} is not a tool this program may call"))?
        } else {
            match handles.admit(&named, |name| self.script_resolve(name)) {
                Admission::Admitted(tool) => tool,
                Admission::Refused(why) => return Err(why),
            }
        };
        let spec = self
            .tool_universe()
            .0
            .into_iter()
            .find(|spec| spec.name == tool)
            .ok_or_else(|| format!("{named} is not a tool this program may call"))?;
        Ok((tool, spec))
    }

    /// Runs one call of a program as a direct call and returns its text, or its failure as the
    /// message the program's exception carries. The call gets what is left of the program's
    /// wall budget (`wall_end`, moved on by the program's waits for approvals, which it does not
    /// count): `None` when it ran out and the call was stopped.
    async fn run_inner(
        &mut self,
        outer: &ToolCall,
        number: usize,
        tool: &str,
        arguments: String,
        wall_end: Instant,
    ) -> Option<Result<String, String>> {
        let inner = ToolCall {
            id: format!("{}:{number}", outer.id),
            kind: "function".to_string(),
            function: imperium_api::FunctionCall {
                name: tool.to_string(),
                arguments: arguments.clone(),
            },
        };
        let clock = self.program_clock();
        // A program's call re-enters the dispatch that started the program; the future is boxed
        // so the recursion has a finite size.
        let ran = within_wall(Box::pin(self.run_call(&inner)), wall_end, clock).await;
        let Some(output) = ran else {
            // Dropped mid-way: what the call set for itself is cleared, and it is reported as
            // finished, so no client is left showing it running.
            *lock(&self.pending_rewrite) = None;
            *lock(&self.rewritten_from) = None;
            *lock(&self.ran_rewritten) = None;
            self.call_started.store(false, Ordering::SeqCst);
            self.call_args_failed.store(false, Ordering::SeqCst);
            self.note_program_call(outer, tool, &arguments, false);
            self.tool_finished(
                &inner,
                tool,
                false,
                "error: the program ran out of time (harness.script_wall_secs) while this call \
                 ran; it was stopped"
                    .to_string(),
                None,
            );
            return None;
        };
        let ok = self.last_tool_ok.load(Ordering::SeqCst);
        // The arguments the call ran with, when a hook rewrote them.
        let rewritten = lock(&self.ran_rewritten).take();
        // The note that a hook rewrote the call is for the model reading a direct call's
        // result; the program's value is the tool's text alone.
        let output = if rewritten.is_some() {
            output
                .strip_prefix(REWRITE_NOTE)
                .map(str::to_string)
                .unwrap_or(output)
        } else {
            output
        };
        let ran_with = rewritten.unwrap_or(arguments);
        self.note_program_call(outer, tool, &ran_with, ok);
        if ok && let Some(dir) = instructions::touched_dir(&self.workspace, tool, &ran_with) {
            let mut touched = lock(&self.program_touched);
            if !touched.contains(&dir) {
                touched.push(dir);
            }
        }
        if ok && output.len() > MAX_INNER_RESULT {
            return Some(Err(format!(
                "the result of {tool} is {} bytes; a program takes at most {MAX_INNER_RESULT}",
                output.len()
            )));
        }
        Some(if ok {
            Ok(output)
        } else {
            Err(truncate(&output, ERROR_CHARS))
        })
    }

    /// Records a call of the running program with the agent's state, so what it read counts
    /// as read (knowledge cards); the conversation holds only the program's own call.
    fn note_program_call(&self, outer: &ToolCall, tool: &str, arguments: &str, ok: bool) {
        let arguments = serde_json::from_str(arguments).unwrap_or(Value::Null);
        self.shared.agents.note_program_call(
            &self.id,
            crate::agents::ProgramCall {
                parent: outer.id.clone(),
                tool: tool.to_string(),
                arguments,
                ok,
            },
        );
    }
}

/// Runs `call` until it ends or the program's wall deadline passes: `wall_end` plus the time
/// the program has waited for approvals (`clock`), which keeps moving while a wait is under
/// way, so an inner call that waits for the user is never stopped for it. `None` when the
/// deadline passed first; the call is dropped. The call is always polled at least once.
async fn within_wall<F>(
    mut call: F,
    wall_end: Instant,
    clock: Option<Arc<Mutex<WaitClock>>>,
) -> Option<String>
where
    F: std::future::Future<Output = String> + Unpin,
{
    // The deadline as it stands, and whether a wait for approval is under way.
    let deadline = || match &clock {
        Some(clock) => {
            let clock = lock(clock);
            (wall_end + clock.waited(), clock.since.is_some())
        }
        None => (wall_end, false),
    };
    loop {
        let (until, waiting) = deadline();
        let wake = if waiting {
            Instant::now() + WAIT_RECHECK
        } else {
            until
        };
        tokio::select! {
            biased;
            output = &mut call => return Some(output),
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
        }
        let (until, waiting) = deadline();
        if !waiting && Instant::now() >= until {
            return None;
        }
    }
}

/// A program's budgets from the settings.
struct Budgets {
    calls: usize,
    wall: Duration,
    output: usize,
}

/// What a program may not call, said to the program.
fn refused_message(name: &str) -> String {
    format!("{name} cannot be called from a program; call it directly")
}

/// The JSON arguments of a call a program made: keyword arguments become the object; one
/// positional dict is the whole object; other positional values fill the schema's required
/// parameters in order. A call that does not fit is an error naming the tool's parameters.
fn tool_arguments(spec: &ToolSpec, call: &Call) -> Result<String, String> {
    let via_tool = call.function == TOOL_FUNCTION;
    let positional = if via_tool {
        &call.args[1..]
    } else {
        &call.args[..]
    };
    let wrong = |what: &str| format!("TypeError: {what}; {}", parameter_list(spec));
    let mut object = Map::new();
    if let [only] = positional
        && call.kwargs.is_empty()
        && only.type_name() == "dict"
    {
        return match to_json(only.as_ref(), 0)? {
            Value::Object(map) => Ok(Value::Object(map).to_string()),
            _ => Err(wrong("the dict could not be read as arguments")),
        };
    }
    if !positional.is_empty() {
        let required: Vec<&str> = spec.parameters["required"]
            .as_array()
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if positional.len() > required.len() {
            return Err(wrong(&format!(
                "{} takes {} positional argument(s) at most",
                spec.name,
                required.len()
            )));
        }
        for (name, value) in required.iter().zip(positional) {
            object.insert((*name).to_string(), to_json(value.as_ref(), 0)?);
        }
    }
    for (key, value) in &call.kwargs {
        let Some(key) = key.as_ref().as_str() else {
            return Err(wrong("keyword names must be text"));
        };
        if object
            .insert(key.to_string(), to_json(value.as_ref(), 0)?)
            .is_some()
        {
            return Err(wrong(&format!("{key} was given twice")));
        }
    }
    Ok(Value::Object(object).to_string())
}

/// `name(a, b, c=...)`-style list of a tool's parameters, required ones first.
fn parameter_list(spec: &ToolSpec) -> String {
    let required: Vec<&str> = spec.parameters["required"]
        .as_array()
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut names: Vec<String> = required.iter().map(|name| (*name).to_string()).collect();
    if let Some(properties) = spec.parameters["properties"].as_object() {
        names.extend(
            properties
                .keys()
                .filter(|key| !required.contains(&key.as_str()))
                .map(|key| format!("{key}=")),
        );
    }
    format!("{} takes: {}", spec.name, names.join(", "))
}

/// A Python value as JSON. Only the plain data a tool's arguments are made of is accepted.
fn to_json(value: ObjectRef<'_>, depth: usize) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err("TypeError: the value is nested too deeply".to_string());
    }
    let unsupported = |kind: &str| format!("TypeError: a {kind} cannot be passed to a tool");
    match value.type_name() {
        "NoneType" => Ok(Value::Null),
        "bool" => value
            .as_bool()
            .map(Value::from)
            .ok_or_else(|| unsupported("bool")),
        "int" => value
            .as_int()
            .map(Value::from)
            .ok_or_else(|| "TypeError: an int that large cannot be passed to a tool".to_string()),
        "float" => value
            .as_float()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .ok_or_else(|| {
                "TypeError: a float that is not finite cannot be passed to a tool".to_string()
            }),
        "str" => value
            .as_str()
            .map(Value::from)
            .ok_or_else(|| unsupported("str")),
        "list" | "tuple" => {
            let items = value.items().ok_or_else(|| unsupported("list"))?;
            items
                .into_iter()
                .map(|item| to_json(item, depth + 1))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        }
        "dict" => {
            let pairs = value.pairs().ok_or_else(|| unsupported("dict"))?;
            let mut map = Map::new();
            for (key, item) in pairs {
                let Some(key) = key.as_str() else {
                    return Err("TypeError: a dict passed to a tool needs text keys".to_string());
                };
                map.insert(key.to_string(), to_json(item, depth + 1)?);
            }
            Ok(Value::Object(map))
        }
        other => Err(unsupported(other)),
    }
}

/// A program's printed text, bounded: the first two thirds and the last third of the output
/// cap are kept, the middle of anything longer is left out.
struct Printed {
    head: String,
    tail: String,
    head_cap: usize,
    tail_cap: usize,
    cut: bool,
}

impl Printed {
    fn new(cap: usize) -> Self {
        let head_cap = cap * 2 / 3;
        Self {
            head: String::new(),
            tail: String::new(),
            head_cap,
            tail_cap: cap - head_cap,
            cut: false,
        }
    }

    fn push(&mut self, text: &str) {
        let have = self.head.chars().count();
        let rest = if have < self.head_cap && self.tail.is_empty() {
            let room = self.head_cap - have;
            let split = text
                .char_indices()
                .nth(room)
                .map_or(text.len(), |(index, _)| index);
            self.head.push_str(&text[..split]);
            &text[split..]
        } else {
            text
        };
        self.tail.push_str(rest);
        // Keep the tail from growing without bound: only its last third-of-the-cap matters.
        let chars = self.tail.chars().count();
        if chars > self.tail_cap * 2 {
            let drop = chars - self.tail_cap;
            let at = self
                .tail
                .char_indices()
                .nth(drop)
                .map_or(self.tail.len(), |(index, _)| index);
            self.tail.drain(..at);
            self.cut = true;
        }
    }

    /// The text for the model.
    fn render(&self) -> String {
        let cap = self.head_cap + self.tail_cap;
        let tail_chars = self.tail.chars().count();
        if !self.cut && self.head.chars().count() + tail_chars <= cap {
            return format!("{}{}", self.head, self.tail);
        }
        let drop = tail_chars.saturating_sub(self.tail_cap);
        let at = self
            .tail
            .char_indices()
            .nth(drop)
            .map_or(self.tail.len(), |(index, _)| index);
        format!(
            "{}\n[...]\n{}\n(output cut to {cap} characters; print a summary instead)",
            self.head,
            &self.tail[at..]
        )
    }
}

/// The text the model reads: the printed output, how the program ended when it did not finish,
/// and a summary line of its tool calls.
fn assemble(ended: &Ended, printed: Printed, made: &[Made]) -> (bool, String) {
    let mut parts: Vec<String> = Vec::new();
    let output = printed.render();
    if !output.is_empty() {
        parts.push(output.trim_end_matches('\n').to_string());
    }
    let ok = matches!(ended, Ended::Done(Ok(())));
    match ended {
        Ended::Done(Ok(())) => {}
        Ended::Done(Err(ScriptError::Program { rendered, .. })) => {
            parts.push(truncate(rendered, TRACEBACK_CHARS));
        }
        Ended::Done(Err(other)) => parts.push(format!("The program did not finish: {other}")),
        Ended::Stopped => {
            parts.push("The session was stopped; the program did not finish.".to_string());
        }
        Ended::TooManyCalls(limit) => parts.push(format!(
            "The program made more than {limit} tool calls (harness.script_calls) and was stopped."
        )),
        Ended::OutOfTime(tool) => parts.push(format!(
            "The program did not finish: it ran out of time (harness.script_wall_secs) while \
             {tool} ran, and that call was stopped."
        )),
    }
    parts.push(truncate(&summary_line(made), SUMMARY_CHARS));
    (ok, parts.join("\n"))
}

/// `(12 tool calls: read_file ×10, grep ×2; 1 failed: grep, #7)`.
fn summary_line(made: &[Made]) -> String {
    if made.is_empty() {
        return "(no tool calls)".to_string();
    }
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for call in made {
        match counts.iter_mut().find(|(tool, _)| *tool == call.tool) {
            Some((_, count)) => *count += 1,
            None => counts.push((call.tool.as_str(), 1)),
        }
    }
    let by_name: Vec<String> = counts
        .iter()
        .map(|(tool, count)| format!("{tool} ×{count}"))
        .collect();
    let failed: Vec<String> = made
        .iter()
        .enumerate()
        .filter(|(_, call)| !call.ok)
        .map(|(index, call)| format!("{}, #{}", call.tool, index + 1))
        .collect();
    let noun = if made.len() == 1 {
        "tool call"
    } else {
        "tool calls"
    };
    if failed.is_empty() {
        format!("({} {noun}: {})", made.len(), by_name.join(", "))
    } else {
        format!(
            "({} {noun}: {}; {} failed: {})",
            made.len(),
            by_name.join(", "),
            failed.len(),
            failed.join("; ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printed_output_within_the_cap_is_kept_whole() {
        let mut printed = Printed::new(30);
        printed.push("hello\n");
        printed.push("world\n");
        assert_eq!(printed.render(), "hello\nworld\n");
    }

    #[test]
    fn printed_output_past_the_cap_keeps_the_head_and_the_tail() {
        let mut printed = Printed::new(30);
        printed.push(&"a".repeat(200));
        printed.push(&"z".repeat(200));
        let text = printed.render();
        assert!(text.starts_with(&"a".repeat(20)), "{text}");
        assert!(text.contains(&"z".repeat(10)), "{text}");
        assert!(!text.contains(&"a".repeat(21)), "{text}");
        assert!(text.contains("output cut to 30 characters"), "{text}");
    }

    #[test]
    fn a_long_print_does_not_grow_the_buffer_without_bound() {
        let mut printed = Printed::new(30);
        for _ in 0..1_000 {
            printed.push(&"é".repeat(50));
        }
        assert!(printed.head.chars().count() <= 20);
        assert!(printed.tail.chars().count() <= 20 + 50);
        assert!(printed.cut);
    }

    #[test]
    fn the_summary_counts_calls_by_name_and_names_the_failed_ones() {
        let made = |tool: &str, ok| Made {
            tool: tool.into(),
            ok,
        };
        assert_eq!(summary_line(&[]), "(no tool calls)");
        assert_eq!(
            summary_line(&[
                made("read_file", true),
                made("read_file", true),
                made("grep", false)
            ]),
            "(3 tool calls: read_file ×2, grep ×1; 1 failed: grep, #3)"
        );
        assert_eq!(
            summary_line(&[made("grep", true)]),
            "(1 tool call: grep ×1)"
        );
    }

    #[test]
    fn python_values_become_json_arguments() {
        let value = MontyObject::dict([
            (MontyObject::string("path"), MontyObject::string("a.txt")),
            (MontyObject::string("limit"), MontyObject::int(3)),
            (
                MontyObject::string("tags"),
                MontyObject::list([MontyObject::bool(true), MontyObject::none()]),
            ),
        ]);
        let json = to_json(value.as_ref(), 0).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"path": "a.txt", "limit": 3, "tags": [true, null]})
        );
        let set = MontyObject::set([MontyObject::int(1)]);
        assert!(
            to_json(set.as_ref(), 0)
                .unwrap_err()
                .starts_with("TypeError")
        );
    }

    fn parsed(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn spec(required: &[&str]) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description: String::new(),
            parameters: serde_json::json!({"type": "object", "properties": {
                "path": {"type": "string"}, "limit": {"type": "integer"}},
                "required": required}),
        }
    }

    fn call(args: Vec<MontyObject>, kwargs: Vec<(&str, MontyObject)>) -> Call {
        Call {
            function: "read_file".into(),
            args,
            kwargs: kwargs
                .into_iter()
                .map(|(key, value)| (MontyObject::string(key), value))
                .collect(),
        }
    }

    #[test]
    fn arguments_come_from_keywords_one_dict_or_the_required_parameters_in_order() {
        let spec = spec(&["path"]);
        let by_keyword = call(vec![], vec![("path", MontyObject::string("a"))]);
        assert_eq!(
            parsed(&tool_arguments(&spec, &by_keyword).unwrap()),
            json!({"path": "a"})
        );
        let by_dict = call(
            vec![MontyObject::dict([(
                MontyObject::string("path"),
                MontyObject::string("b"),
            )])],
            vec![],
        );
        assert_eq!(
            parsed(&tool_arguments(&spec, &by_dict).unwrap()),
            json!({"path": "b"})
        );
        let by_position = call(
            vec![MontyObject::string("c")],
            vec![("limit", MontyObject::int(2))],
        );
        assert_eq!(
            parsed(&tool_arguments(&spec, &by_position).unwrap()),
            json!({"limit": 2, "path": "c"})
        );
    }

    #[test]
    fn arguments_that_do_not_fit_name_the_parameters() {
        let spec = spec(&["path"]);
        let too_many = call(
            vec![MontyObject::string("a"), MontyObject::string("b")],
            vec![],
        );
        let error = tool_arguments(&spec, &too_many).unwrap_err();
        assert!(error.starts_with("TypeError"), "{error}");
        assert!(error.contains("path, limit="), "{error}");
        let twice = call(
            vec![MontyObject::string("a")],
            vec![("path", MontyObject::string("b"))],
        );
        assert!(tool_arguments(&spec, &twice).unwrap_err().contains("twice"));
    }

    #[test]
    fn the_tool_function_names_the_tool_first() {
        let spec = spec(&["path"]);
        let via = Call {
            function: TOOL_FUNCTION.into(),
            args: vec![MontyObject::string("read_file"), MontyObject::string("a")],
            kwargs: vec![],
        };
        assert_eq!(
            parsed(&tool_arguments(&spec, &via).unwrap()),
            json!({"path": "a"})
        );
    }

    #[test]
    fn every_refused_tool_is_named_once_and_the_loader_tools_are_among_them() {
        let mut names = REFUSED.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), REFUSED.len());
        for name in [
            RUN_SCRIPT,
            TOOL_SEARCH,
            CALL_TOOL,
            "memory_remember",
            "ask_user",
        ] {
            assert!(script_refused(name), "{name}");
        }
        for name in ["read_file", "run_command", "memory_search", "web_fetch"] {
            assert!(!script_refused(name), "{name}");
        }
    }
}
