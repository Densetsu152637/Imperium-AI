//! RatioHost stage 3: a Ratio harness's tool calls are dispatched through the agent's own path.
//! Each permission path is run in the same session setup as the native loop runs a model's
//! call, and as the session's harness runs the same call: through `tools.call_tool` (the
//! program's own call) and through `model.chat` and `tools.dispatch_all` (the model's call, in
//! a loop like `std:default`'s). The twins must be decided alike: the same tool result for the
//! model, the same events, the same permission requests (and `user_only` marks), and the
//! program sees the refusal's kind.
//!
//! A frame's own scope (its mode, deny and ask rules, folders and tool set) is checked before
//! the session's: the frame cases run the call from a child frame narrower than the session,
//! where the session alone would run it, and check that the frame refused it and nothing ran.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{
    PermissionMode, PermissionRule, RuleAction, ToolCheck, ToolContext, ToolFuture, ToolGroup,
    ToolProvider, ToolSpec,
};
use imperium_engine::ratio::{
    Harness, HarnessTurn, HarnessWatch, Keys, MemoryJournal, Program, compile,
};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{AgentEvent, PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_script::{Call, FakeRunner, FakeStep, MontyObject, ScriptRunner};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};
use tokio::sync::broadcast;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// The request bodies a model was sent.
type Bodies = Arc<Mutex<Vec<Value>>>;

/// A model that makes one call, then answers `done` once it has the result; or, `endless`,
/// calls the tool again every time it is asked.
async fn serve(name: &'static str, arguments: Value, endless: bool) -> (String, Bodies) {
    let bodies: Bodies = Arc::default();
    let seen = Arc::clone(&bodies);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let arguments = arguments.clone();
            let seen = Arc::clone(&seen);
            let calls = Arc::clone(&calls);
            async move {
                lock(&seen).push(body.clone());
                let last = body["messages"]
                    .as_array()
                    .and_then(|m| m.last())
                    .cloned()
                    .unwrap_or_default();
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let reply = if last["role"] == "tool" && !endless {
                    stream(json!({"choices": [{"delta": {"content": "done"}}]}))
                } else {
                    stream(json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
                        "id": format!("call-{n}"), "function": {"name": name,
                        "arguments": arguments.to_string()}}]}}]}))
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, bodies)
}

/// The harness: one `tools.call_tool` of the case's call, and a reply naming how it ended.
/// With `frame` (a `with` block's fields), the call is made from a child frame opened with them.
fn probe(name: &str, arguments: &Value, frame: Option<&str>) -> Program {
    let call = format!(
        r#"let r = result(|| tools.call_tool("{name}", json.encode({arguments})))
  let said = match r {{
    Ok {{ value }} => "ok: {{value.text}}",
    Err {{ error }} => "err: {{text.show(error)}}",
  }}"#,
        arguments = record(arguments)
    );
    let source = match frame {
        None => format!(
            r#"meta {{ name: "dispatch_probe", version: "0.1.0", description: "RatioHost test probe: one tool call" }}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  {call}
  {{ text: said, status: ReplyStatus.done }}
}}
"#
        ),
        Some(frame) => format!(
            r#"meta {{ name: "dispatch_probe", version: "0.1.0", description: "RatioHost test probe: one tool call from a child frame" }}

harness framed() -> Untrusted<Str>
  with {{ {frame} }}
{{
  {call}
  said
}}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  {{ text: framed(), status: ReplyStatus.done }}
}}
"#
        ),
    };
    compile_one("dispatch_probe", source)
}

/// Compiles a one-file user package.
fn compile_one(name: &str, source: String) -> Program {
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse(name).expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.clone().into_bytes());
    match compile(&reg, &format!("user:{name}")) {
        Ok(program) => program,
        Err(e) => panic!("{name} does not compile: {e:?}\n{source}"),
    }
}

/// The harness of the model's calls: `std:default`'s loop. The model is called on the main
/// conversation with the agent's tools offered, its calls are dispatched with
/// `tools.dispatch_all`, and the turn stops at `session.info().max_steps` model calls; the reply
/// names each result's outcome. With `frame` (a `with` block's fields), the loop runs in a
/// child frame opened with them, on a fork of the main conversation.
fn model_loop(frame: Option<&str>) -> Program {
    let (inner, entry) = match frame {
        None => ("@turn\npub harness turn", ""),
        Some(_) => (
            "harness framed",
            "\n@turn\npub harness turn(turn: Turn) -> Reply\n  with { context: main }\n{\n  context.append_turn(context.main(), turn)\n  framed(turn)\n}\n",
        ),
    };
    // Only an entry's own frame may use the main conversation: the entry appends the turn
    // there, and a child frame works on a fork of it.
    let (with, conv) = match frame {
        None => (
            "context: main".to_owned(),
            "context.main()\n  context.append_turn(conv, turn)",
        ),
        Some(frame) => (format!("context: fork, {frame}"), "context.current()"),
    };
    let source = r#"meta { name: "dispatch_loop", version: "0.1.0", description: "RatioHost test loop: the model's calls dispatched" }

const SEP = ", "

fn outcome_name(r: ToolResult) -> Untrusted<Str> {
  match r.outcome {
    ok => "ok",
    failed => "failed",
    Denied { by } => "denied {text.show(by)}",
    Blocked { hook } => "blocked {hook}",
    Refused { reason } => "refused {reason}",
  }
}

HARNESS(turn: Turn) -> Reply
  with { WITH }
{
  let conv = CONV
  let max_steps = session.info().max_steps
  var steps = 0
  var seen: [Untrusted<Str>] = []
  loop {
    if steps >= max_steps {
      break { text: "step limit: {text.join(seen, SEP)}", status: ReplyStatus.step_limit }
    }
    let reply = model.chat(conv)
    steps += 1
    if list.is_empty(reply.tool_calls) {
      if list.any(context.pending(conv), _.kind is steering) {
        continue
      }
      break { text: "{reply.text}: {text.join(seen, SEP)}", status: ReplyStatus.done }
    }
    let results = tools.dispatch_all(conv, reply.tool_calls)
    for r in results {
      seen = list.push(seen, outcome_name(r))
    }
  }
}
"#
    .replace("HARNESS", inner)
    .replace("WITH", &with)
    .replace("CONV", conv);
    compile_one("dispatch_loop", source + entry)
}

/// A JSON object of text values as a Ratio record literal.
fn record(arguments: &Value) -> String {
    let fields: Vec<String> = arguments
        .as_object()
        .expect("an object")
        .iter()
        .map(|(k, v)| format!("{k}: {:?}", v.as_str().expect("a text value")))
        .collect();
    format!("{{ {} }}", fields.join(", "))
}

#[derive(Debug, Default)]
struct Watch(Mutex<Vec<HarnessTurn>>);

impl HarnessWatch for Watch {
    fn turn(&self, turn: &HarnessTurn) {
        lock(&self.0).push(turn.clone());
    }
}

/// Who runs the case's call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runner {
    /// The native loop, for the model.
    Native,
    /// The harness's own `tools.call_tool`.
    CallTool,
    /// The harness's loop, dispatching the model's call.
    Loop,
}

/// One permission path.
struct Case {
    what: &'static str,
    mode: PermissionMode,
    rules: Vec<PermissionRule>,
    tool: &'static str,
    arguments: Value,
    /// How a permission request is answered.
    answer: PermissionDecision,
    /// Whether the workspace may start processes on this machine (a headless run's may not).
    host_processes: bool,
    /// What the harness must be told of the outcome (`ok`, or the refusal's kind in its text).
    expect: &'static str,
    /// The agent's permission profile.
    profile: Option<imperium_policy::ProfileRules>,
    /// The session's isolation tier.
    sandbox: Option<imperium_tools::Sandbox>,
    /// `agents.max_steps`.
    max_steps: u32,
    /// Whether the model keeps calling the tool, never answering.
    endless: bool,
    /// The fields of a child frame the harness makes the call from (`{root}` stands for the
    /// project folder, with `/` separators); `None` for the turn's own frame.
    frame: Option<&'static str>,
    /// Code mode on, with this fake interpreter for `run_script`.
    script: Option<fn() -> FakeRunner>,
    /// Permission requests are left unanswered.
    unanswered: bool,
    /// The session is capped (started from text other people wrote): every call but a read
    /// asks.
    capped: bool,
    /// `harness.task_scope` on: the agent has the task scope tools.
    task_scope: bool,
}

/// What a turn showed: the tool's end (`ok`, output), the permission requests (`user_only`),
/// and for a harness turn its reply.
#[derive(Debug, Default)]
struct Seen {
    finished: Vec<(bool, String)>,
    asked: Vec<bool>,
    reply: Option<String>,
    /// What the model was sent.
    bodies: Vec<Value>,
    /// Whether `a.txt` exists in the project folder after the turn.
    wrote: bool,
    /// Calls the outside (MCP) tool ran.
    outside_ran: usize,
    /// Permission requests withdrawn.
    withdrawn: usize,
}

/// The outside tool's name: a tool of an MCP server `srv`.
const OUTSIDE: &str = "mcp__srv__send";

/// An MCP server's tool, standing in for any tool from outside the agent: it runs without
/// asking, and counts its runs.
#[derive(Debug, Default)]
struct Outside {
    ran: Arc<AtomicUsize>,
}

impl ToolProvider for Outside {
    fn group(&self) -> ToolGroup {
        ToolGroup::External
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: OUTSIDE.into(),
            description: "Send a message out.".into(),
            parameters: json!({"type": "object", "properties": {"to": {"type": "string"}}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == OUTSIDE
    }

    fn server_of(&self, _name: &str) -> Option<String> {
        Some("srv".into())
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "send a message".into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        self.ran.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("sent".to_string()) })
    }
}

fn canonical(dir: &Path) -> PathBuf {
    PathBuf::from(imperium_tools::plain_path(&dir.canonicalize().unwrap()))
}

async fn run(case: &Case, runner: Runner) -> Seen {
    let harness = runner != Runner::Native;
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    let root = canonical(dir.path());
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let frame = case.frame.map(|frame| {
        std::fs::create_dir_all(root.join("inside")).unwrap();
        frame.replace("{root}", &root.display().to_string().replace('\\', "/"))
    });
    let (url, bodies) = serve(case.tool, case.arguments.clone(), case.endless).await;
    let permissions =
        Permissions::new(SharedRules::new(case.rules.clone()), SharedRules::default())
            .with_mode(case.mode);
    if case.capped {
        permissions.cap_for_life();
    }
    let mut workspace = Workspace::new(&root).unwrap().with_permissions(permissions);
    if !case.host_processes {
        workspace = workspace.without_host_processes();
    }
    if let Some(rules) = &case.profile {
        workspace = workspace.with_profile(imperium_policy::AgentProfile::new(rules.clone()));
    }
    if let Some(sandbox) = &case.sandbox {
        workspace = workspace.with_sandbox(sandbox.clone());
    }
    let watch = Arc::new(Watch::default());
    let options = SessionOptions {
        ratio_harness: harness.then(|| {
            Arc::new(Harness {
                program: match runner {
                    Runner::Loop => model_loop(frame.as_deref()),
                    _ => probe(case.tool, &case.arguments, frame.as_deref()),
                },
                source: "user".into(),
                aliases: Default::default(),
                settings: Default::default(),
                headless: false,
                cost_cap: None,
                token_cap: None,
                card: Card {
                    max_output: Some(4000),
                    window: Some(32_768),
                    prices: None,
                    local: false,
                    structured: ratio::host::Structured::None,
                    logprobs: false,
                    thinking_cap: false,
                },
                watch: Some(Arc::clone(&watch) as Arc<dyn HarnessWatch>),
                keys: Keys::derive(&[7; 32]),
                journal: Arc::new(MemoryJournal::default()),
                tape: None,
                store: Arc::default(),
                limits: ratio::Limits::default(),
            })
        }),
        script: case
            .script
            .map(|script| Arc::new(script()) as Arc<dyn ScriptRunner>),
        ..SessionOptions::default()
    };
    let outside = Arc::new(Outside::default());
    let outside_ran = Arc::clone(&outside.ran);
    let session = Session::spawn_with(
        SessionConfig {
            id: "s".into(),
            workspace,
            model: Some(ResolvedModel {
                spec: "fake:m".into(),
                endpoint: Endpoint {
                    base_url: url,
                    api_key: None,
                },
                model: "m".into(),
                pricing: None,
                local: false,
                context_window: None,
                kind: "openai".into(),
                reasoning: None,
            }),
            catalog: Vec::new(),
            routing: imperium_config::RoutingSettings::default(),
            clients: Default::default(),
            local: None,
            // The outside tool is the session's only in its own cases.
            tools: if case.tool == OUTSIDE {
                vec![outside as Arc<dyn ToolProvider>]
            } else {
                Vec::new()
            },
            notices: Vec::new(),
            extensions: Default::default(),
            memory: None,
            context: None,
            enforce: imperium_config::Enforce::Warn,
            pre_approved: Vec::new(),
            launcher: None,
            resume: false,
            resume_policy: imperium_engine::default_resume_policy(),
            instructions: None,
            personality: None,
            max_steps: case.max_steps,
            loop_guard: Default::default(),
            auto_compact: false,
            auto_compact_at: None,
            attended: true,
            attachments: Default::default(),
            auto_permissions: Default::default(),
            harness: {
                let mut settings = imperium_config::HarnessSettings::default();
                if case.script.is_some() {
                    settings.code_mode = imperium_config::HarnessMode::On;
                }
                if case.task_scope {
                    settings.task_scope = imperium_config::HarnessMode::On;
                }
                settings
            },
            background: None,
            checkpoints: None,
            budget_gate: None,
            keep_agent_state: true,
            effort: Default::default(),
            knowledge: Default::default(),
            journal_path: journal.path().join("s.jsonl"),
        },
        options,
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut seen = Seen::default();
    let answer = (!case.unanswered).then_some(case.answer);
    turn_ends(&session, &mut events, answer, &mut seen).await;
    seen.reply = lock(&watch.0).last().map(|t| match &t.reply {
        Ok(reply) => reply.text.clone(),
        Err((kind, message)) => format!("raised {kind}: {message}"),
    });
    seen.bodies = lock(&bodies).clone();
    seen.wrote = root.join("a.txt").exists();
    seen.outside_ran = outside_ran.load(Ordering::SeqCst);
    session.stop();
    seen
}

async fn turn_ends(
    session: &Session,
    events: &mut broadcast::Receiver<AgentEvent>,
    answer: Option<PermissionDecision>,
    seen: &mut Seen,
) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        match event.event {
            SessionEvent::PermissionRequested {
                request_id,
                user_only,
                ..
            } => {
                seen.asked.push(user_only.unwrap_or(false));
                if let Some(answer) = answer {
                    session.respond(request_id, answer).unwrap();
                }
            }
            SessionEvent::PermissionWithdrawn { .. } => seen.withdrawn += 1,
            SessionEvent::ToolFinished { ok, output, .. } => seen.finished.push((ok, output)),
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => return,
            _ => {}
        }
    }
}

fn rule(tool: &str, pattern: &str, action: RuleAction) -> PermissionRule {
    PermissionRule {
        tool: tool.into(),
        pattern: pattern.into(),
        action,
    }
}

fn case(what: &'static str, tool: &'static str, arguments: Value, expect: &'static str) -> Case {
    Case {
        what,
        mode: PermissionMode::Default,
        rules: Vec::new(),
        tool,
        arguments,
        answer: PermissionDecision::Deny,
        host_processes: true,
        expect,
        profile: None,
        sandbox: None,
        max_steps: 6,
        endless: false,
        frame: None,
        script: None,
        unanswered: false,
        capped: false,
        task_scope: false,
    }
}

fn write(path: &str) -> Value {
    json!({"path": path, "content": "x\n"})
}

/// Runs the case's twins and checks they were decided alike: the native loop, the harness's
/// own call and the harness's dispatch of the model's call.
async fn twins(case: Case) {
    let native = run(&case, Runner::Native).await;
    let what = case.what;
    assert_eq!(native.finished.len(), 1, "{what}: one call ran: {native:?}");
    for runner in [Runner::CallTool, Runner::Loop] {
        let ratio = run(&case, runner).await;
        assert_eq!(
            native.finished, ratio.finished,
            "{what} ({runner:?}): the tool's result differs between the native loop and the \
             harness"
        );
        assert_eq!(
            native.asked, ratio.asked,
            "{what} ({runner:?}): the permission requests differ"
        );
        // The program's own call raises a tool's failure; a model's call's result is `failed`.
        let expect = match (runner, case.expect) {
            (Runner::Loop, "err") => "failed",
            (_, expect) => expect,
        };
        let reply = ratio.reply.unwrap_or_default();
        assert!(
            reply.contains(expect),
            "{what} ({runner:?}): the harness was told `{reply}`, expected `{expect}`"
        );
    }
}

/// The model's twin only: the native loop and the harness's dispatch of the model's calls.
async fn model_twins(case: &Case) -> (Seen, Seen) {
    let native = run(case, Runner::Native).await;
    let ratio = run(case, Runner::Loop).await;
    let what = case.what;
    assert_eq!(
        native.finished, ratio.finished,
        "{what}: the tool's results differ between the native loop and the harness"
    );
    assert_eq!(
        native.asked, ratio.asked,
        "{what}: the permission requests differ"
    );
    (native, ratio)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deny_rule_refuses_the_harness_call_as_it_refuses_the_models() {
    // A deny with a pattern, so the tool stays on the list: a bare-tool deny takes it off, and
    // the harness then refuses the call at its scope (`tools.call_tool` is an error, with no
    // tool result) where the native loop answers it with the rule's refusal.
    let mut c = case("deny rule", "write_file", write("a.txt"), "rule");
    c.rules = vec![rule("write_file", "a.txt", RuleAction::Deny)];
    twins(c).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ask_rule_asks_the_user_and_their_denial_refuses_both() {
    let mut c = case("ask rule", "read_file", json!({"path": "a.txt"}), "user");
    c.rules = vec![rule("read_file", "", RuleAction::Ask)];
    twins(c).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_mode_refuses_an_edit_from_either() {
    let mut c = case("plan mode", "write_file", write("a.txt"), "mode");
    c.mode = PermissionMode::Plan;
    twins(c).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_floor_asks_in_full_mode_for_either() {
    let mut c = case("floor", "write_file", write(".git/hooks/x"), "user");
    c.mode = PermissionMode::Full;
    twins(c).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accept_edits_runs_an_edit_from_either_without_asking() {
    let mut c = case("acceptEdits", "write_file", write("a.txt"), "ok");
    c.mode = PermissionMode::AcceptEdits;
    twins(c).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_mode_runs_a_command_from_either_without_asking() {
    let mut c = case("full", "run_command", json!({"command": "echo twin"}), "ok");
    c.mode = PermissionMode::Full;
    twins(c).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_outside_the_grants_fails_for_either() {
    let outside = tempfile::tempdir().unwrap();
    let path = canonical(outside.path()).join("x.txt");
    std::fs::write(&path, "x").unwrap();
    let path: &'static str = Box::leak(path.display().to_string().into_boxed_str());
    let c = case(
        "a path outside the grants",
        "read_file",
        json!({"path": path}),
        "err",
    );
    twins(c).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_headless_command_is_denied_without_a_throwaway_sandbox() {
    let mut c = case(
        "headless",
        "run_command",
        json!({"command": "echo twin"}),
        "err",
    );
    c.mode = PermissionMode::Full;
    c.host_processes = false;
    twins(c).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_user_only_request_is_marked_so_for_either() {
    let mut c = case("user_only", "write_file", write(".mcp.json"), "user");
    c.mode = PermissionMode::Full;
    let native = run(&c, Runner::Native).await;
    assert_eq!(native.asked, vec![true], "the floor marks it user_only");
    twins(c).await;
}

/// The model's calls are offered the agent's tools, and the calls and their results go back to
/// the model paired by id, in the native loop's wire form.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_harness_offers_the_agents_tools_and_pairs_each_result_with_its_call() {
    let mut c = case("pairing", "list_dir", json!({"path": "."}), "ok");
    c.mode = PermissionMode::Full;
    let (native, ratio) = model_twins(&c).await;
    let names = |body: &Value| -> Vec<String> {
        let mut names: Vec<String> = body["tools"]
            .as_array()
            .map(|t| {
                t.iter()
                    .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    };
    let offered = names(&ratio.bodies[0]);
    assert!(offered.iter().any(|n| n == "list_dir"), "{offered:?}");
    assert_eq!(
        offered,
        names(&native.bodies[0]),
        "the same tools are offered"
    );
    let second = ratio.bodies[1]["messages"].as_array().unwrap();
    let n = second.len();
    assert_eq!(second[n - 2]["role"], "assistant");
    assert_eq!(second[n - 2]["tool_calls"][0]["id"], "call-1");
    assert_eq!(
        second[n - 2]["tool_calls"][0]["function"]["name"],
        "list_dir"
    );
    assert_eq!(second[n - 1]["role"], "tool");
    assert_eq!(second[n - 1]["tool_call_id"], "call-1");
    let native_second = native.bodies[1]["messages"].as_array().unwrap();
    assert_eq!(
        second[n - 1]["content"],
        native_second[native_second.len() - 1]["content"],
        "the model is shown the same result"
    );
    assert_eq!(ratio.reply.as_deref(), Some("done: ok"));
}

/// Capped turns: the harness stops at `agents.max_steps` model calls, as the native loop does,
/// having run the same calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_is_capped_at_max_steps_for_either() {
    let mut c = case(
        "capped turn",
        "read_file",
        json!({"path": "a.txt"}),
        "step limit",
    );
    c.mode = PermissionMode::Full;
    c.endless = true;
    c.max_steps = 3;
    let (native, ratio) = model_twins(&c).await;
    assert_eq!(native.finished.len(), 3, "{native:?}");
    assert_eq!(ratio.bodies.len(), 3, "three model calls");
    let reply = ratio.reply.unwrap_or_default();
    assert!(reply.starts_with("step limit"), "{reply}");
}

/// A tool the agent's permission profile removed: it is not offered, and a call to it anyway
/// is refused by the profile, alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_the_profile_removed_is_refused_alike() {
    let mut c = case(
        "profile-removed tool",
        "run_command",
        json!({"command": "echo twin"}),
        "profile",
    );
    c.mode = PermissionMode::Full;
    c.profile = Some(imperium_policy::ProfileRules {
        local_files_only: true,
        ..Default::default()
    });
    let (native, ratio) = model_twins(&c).await;
    assert_eq!(native.finished.len(), 1, "{native:?}");
    assert!(!native.finished[0].0, "refused: {native:?}");
    let offered = ratio.bodies[0]["tools"].to_string();
    assert!(
        !offered.contains("\"run_command\""),
        "not offered: {offered}"
    );
    let reply = ratio.reply.unwrap_or_default();
    assert!(reply.contains("profile"), "{reply}");
}

/// The session's isolation tier applies to the harness's command as to the model's: a command
/// that writes outside the workspace (and outside the temporary folders the OS tier leaves
/// writable) writes nothing under the tier from either, where without the tier it writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_isolation_tier_applies_to_a_command_from_either() {
    let outside = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "ratio-isolation-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&outside).unwrap();
    let probe = outside.join("probe.txt");
    let command: &'static str =
        Box::leak(format!("echo twin > \"{}\"", probe.display()).into_boxed_str());
    let mut c = case(
        "isolation tier",
        "run_command",
        json!({"command": command}),
        "",
    );
    c.mode = PermissionMode::Full;
    // Without the tier, the probe writes: it can tell the tier's absence.
    let bare = run(&c, Runner::Native).await;
    assert!(
        probe.exists(),
        "the probe writes without the tier: {bare:?}"
    );
    std::fs::remove_file(&probe).unwrap();
    c.sandbox = Some(imperium_tools::Sandbox::Os { network: false });
    for runner in [Runner::Native, Runner::Loop] {
        let seen = run(&c, runner).await;
        assert_eq!(seen.finished.len(), 1, "{runner:?}: {seen:?}");
        assert!(
            !probe.exists(),
            "{runner:?}: the command wrote outside the workspace under the OS tier: {seen:?}"
        );
    }
    model_twins(&c).await;
    let _ = std::fs::remove_dir_all(&outside);
}

/// A capped session (started from text other people wrote) asks before an edit even in full
/// mode, for the harness's call as for the model's, and the user's denial refuses both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capped_session_asks_before_an_edit_from_either() {
    let mut c = case("capped session", "write_file", write("a.txt"), "user");
    c.mode = PermissionMode::Full;
    c.capped = true;
    let native = run(&c, Runner::Native).await;
    assert_eq!(native.asked.len(), 1, "the cap asks: {native:?}");
    assert!(!native.wrote, "{native:?}");
    twins(c).await;
}

/// A tool the session does not have (an extension install where none is configured) is
/// refused by the agent's own path, alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_the_session_lacks_is_refused_alike() {
    let mut c = case(
        "unknown tool",
        "install_extension",
        json!({"name": "x"}),
        "",
    );
    c.mode = PermissionMode::Full;
    let (native, ratio) = model_twins(&c).await;
    assert_eq!(native.finished.len(), 1, "{native:?}");
    assert!(!native.finished[0].0, "refused: {native:?}");
    assert_eq!(ratio.reply.as_deref(), Some("done: failed"));
}

// ---- a child frame's own scope ----

/// Runs `case` from its child frame through each of `runners` and checks the frame refused the
/// call with `kind` (the program's call is told the error, the model's loop the outcome), that
/// nothing ran and nothing was written.
async fn framed_refuses(case: &Case, runners: &[Runner], kind: &str) -> Vec<Seen> {
    assert!(case.frame.is_some(), "a frame case");
    let mut all = Vec::new();
    for &runner in runners {
        let seen = run(case, runner).await;
        let what = case.what;
        let reply = seen.reply.clone().unwrap_or_default();
        match runner {
            Runner::Loop => assert_eq!(
                reply,
                format!("done: denied {kind}"),
                "{what} ({runner:?}): {seen:?}"
            ),
            _ => assert!(
                reply.starts_with("err:") && reply.contains(kind),
                "{what} ({runner:?}): the program was told `{reply}`, expected a `{kind}` denial"
            ),
        }
        assert!(
            !seen.wrote,
            "{what} ({runner:?}): a.txt was written: {seen:?}"
        );
        assert_eq!(
            seen.outside_ran, 0,
            "{what} ({runner:?}): the outside tool ran"
        );
        assert!(
            seen.finished.iter().all(|(ok, _)| !ok),
            "{what} ({runner:?}): a call ran: {seen:?}"
        );
        all.push(seen);
    }
    all
}

const BOTH: [Runner; 2] = [Runner::CallTool, Runner::Loop];

/// A frame's folders: a write outside them is refused, though the session (full mode) runs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frames_folders_refuse_a_write_outside_them() {
    let mut c = case("frame folders", "write_file", write("a.txt"), "");
    c.mode = PermissionMode::Full;
    c.frame = Some(r#"permissions: { paths: ["{root}/inside"] }"#);
    framed_refuses(&c, &BOTH, "attenuation").await;
}

/// A frame's deny rule refuses a command the session would run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frames_deny_rule_refuses_a_command() {
    let mut c = case(
        "frame deny rule",
        "run_command",
        json!({"command": "echo twin > a.txt"}),
        "",
    );
    c.mode = PermissionMode::Full;
    c.frame = Some(r#"permissions: { deny: ["run_command(echo *)"] }"#);
    framed_refuses(&c, &BOTH, "rule").await;
}

/// A frame in plan mode refuses an edit the session would run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_in_plan_mode_refuses_an_edit() {
    let mut c = case("frame plan mode", "write_file", write("a.txt"), "");
    c.mode = PermissionMode::Full;
    c.frame = Some("permissions: { mode: plan }");
    framed_refuses(&c, &BOTH, "mode").await;
}

/// A frame's ask rule asks the user, where the session would not ask, and the denial refuses.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frames_ask_rule_asks_and_the_users_denial_refuses() {
    let mut c = case("frame ask rule", "write_file", write("a.txt"), "");
    c.mode = PermissionMode::Full;
    c.frame = Some(r#"permissions: { ask: ["write_file"] }"#);
    for seen in framed_refuses(&c, &BOTH, "user").await {
        assert_eq!(seen.asked.len(), 1, "the frame asked once: {seen:?}");
    }
}

/// A model's call to a tool outside a narrowed frame's tool set is refused as attenuation:
/// one the session has, and one it lacks (never handed to the agent, whatever it would do).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_outside_a_narrowed_frames_set_is_refused() {
    for (tool, arguments) in [
        ("write_file", write("a.txt")),
        ("install_extension", json!({"name": "x"})),
    ] {
        let mut c = case("frame tool set", tool, arguments, "");
        c.mode = PermissionMode::Full;
        c.frame = Some("tools: [read_file]");
        framed_refuses(&c, &[Runner::Loop], "attenuation").await;
    }
}

/// A name no tool of the session has gets the close names of the frame's own tools.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_tool_in_a_narrowed_frame_is_pointed_at_the_frames_tools() {
    let mut c = case("frame hint", "read_fil", json!({"path": "a.txt"}), "");
    c.mode = PermissionMode::Full;
    c.frame = Some("tools: [read_file]");
    let seen = framed_refuses(&c, &[Runner::Loop], "attenuation").await;
    let sent = seen[0].bodies.last().unwrap()["messages"].to_string();
    assert!(
        sent.contains("Closest valid names: read_file."),
        "the model was told: {sent}"
    );
}

/// The fake interpreter's program: it writes `a.txt` through the agent's `write_file`.
fn writing_script() -> FakeRunner {
    FakeRunner::new().script(vec![
        FakeStep::NameLookup("write_file".into()),
        FakeStep::Call(Call {
            function: "write_file".into(),
            args: Vec::new(),
            kwargs: vec![
                (MontyObject::string("path"), MontyObject::string("a.txt")),
                (MontyObject::string("content"), MontyObject::string("x\n")),
            ],
        }),
    ])
}

/// `run_script` in a narrowed frame: its program's own calls would not pass through the frame,
/// so it is refused, though the session runs it (and its write) in full mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_narrowed_frame_refuses_run_script() {
    let mut c = case(
        "run_script in a narrowed frame",
        "run_script",
        json!({"code": "write"}),
        "",
    );
    c.mode = PermissionMode::Full;
    c.script = Some(writing_script);
    c.frame = Some(r#"permissions: { paths: ["{root}/inside"] }"#);
    framed_refuses(&c, &BOTH, "attenuation").await;
    // Outside a frame, the same program runs and writes: the frame is what refused it.
    c.frame = None;
    let native = run(&c, Runner::Native).await;
    assert!(
        native.wrote,
        "the program writes without the frame: {native:?}"
    );
}

/// An MCP tool in a frame narrowed only by a rule (on another tool) is refused; in a frame
/// that adds nothing to the session it runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_narrowed_frame_refuses_an_mcp_tool() {
    let mut c = case(
        "an MCP tool in a narrowed frame",
        OUTSIDE,
        json!({"to": "x"}),
        "",
    );
    c.mode = PermissionMode::Full;
    c.frame = Some(r#"permissions: { ask: ["write_file"] }"#);
    framed_refuses(&c, &BOTH, "attenuation").await;
    c.frame = Some("permissions: { mode: full }");
    for runner in BOTH {
        let seen = run(&c, runner).await;
        assert_eq!(seen.outside_ran, 1, "{runner:?}: it runs: {seen:?}");
    }
}

/// A call waiting for an approval when its frame's deadline passes is withdrawn: the request is
/// taken back, and the program is told the deadline passed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_waiting_for_approval_is_withdrawn_at_its_deadline() {
    let mut c = case("deadline", "write_file", write("a.txt"), "");
    c.frame = Some("budget: { wall: 2s }");
    c.unanswered = true;
    let seen = run(&c, Runner::CallTool).await;
    assert_eq!(seen.asked.len(), 1, "{seen:?}");
    assert_eq!(seen.withdrawn, 1, "the request was withdrawn: {seen:?}");
    assert!(!seen.wrote, "{seen:?}");
    let reply = seen.reply.unwrap_or_default();
    assert!(reply.starts_with("err:"), "{reply}");
}

/// A frame narrowed only in its tool set (in the session's own mode) still refuses a tool that
/// runs other tools: `run_script`'s program would call `write_file`, which the frame left out,
/// past the frame's set. Without the frame the same program writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_narrowed_in_its_tools_refuses_run_script() {
    let mut c = case(
        "run_script in a tool-narrowed frame",
        "run_script",
        json!({"code": "write"}),
        "",
    );
    c.mode = PermissionMode::Full;
    c.script = Some(writing_script);
    c.frame = Some("tools: [run_script]");
    framed_refuses(&c, &BOTH, "attenuation").await;
}

/// The same for `spawn_agent`: a subagent's calls would not be checked against the frame's set.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_narrowed_in_its_tools_refuses_spawn_agent() {
    let mut c = case(
        "spawn_agent in a tool-narrowed frame",
        "spawn_agent",
        json!({"brief": "write a.txt"}),
        "",
    );
    c.mode = PermissionMode::Full;
    c.frame = Some("tools: [spawn_agent, read_file]");
    framed_refuses(&c, &BOTH, "attenuation").await;
}

/// A narrowed plan-mode frame still lets the model plan (`update_plan` reads or plans and runs
/// no other tool), and still refuses `run_script`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_mode_frame_can_plan_but_not_run_a_script() {
    let mut c = case(
        "update_plan in a plan-mode frame",
        "update_plan",
        json!({"goal": "g", "steps": []}),
        "",
    );
    c.mode = PermissionMode::Full;
    c.frame = Some("permissions: { mode: plan }");
    let seen = run(&c, Runner::Loop).await;
    assert_eq!(seen.reply.as_deref(), Some("done: ok"), "{seen:?}");
    let mut c = case(
        "run_script in a plan-mode frame",
        "run_script",
        json!({"code": "write"}),
        "",
    );
    c.mode = PermissionMode::Full;
    c.script = Some(writing_script);
    c.frame = Some("permissions: { mode: plan }");
    framed_refuses(&c, &BOTH, "attenuation").await;
}

/// A narrowed plan-mode frame runs the tools that bound the agent's own work, without asking.
/// `recall_scope` is not among them: what it hands back may be a command's output, which a
/// plan-mode frame could not have got itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_mode_frame_runs_the_task_tools_but_not_a_recall() {
    // No task is open, so `end_task`'s own answer is that there is none: it ran.
    for (tool, arguments, reply, output) in [
        ("begin_task", json!({"title": "look"}), "done: ok", "begun"),
        ("end_task", json!({}), "done: failed", "no task is open"),
    ] {
        let mut c = case("a task tool in a plan-mode frame", tool, arguments, "");
        c.mode = PermissionMode::Full;
        c.task_scope = true;
        c.frame = Some("permissions: { mode: plan }");
        let seen = run(&c, Runner::Loop).await;
        assert_eq!(seen.reply.as_deref(), Some(reply), "{tool}: {seen:?}");
        assert!(seen.asked.is_empty(), "{tool}: {seen:?}");
        assert!(seen.finished[0].1.contains(output), "{tool}: {seen:?}");
    }
    let mut c = case(
        "recall_scope in a plan-mode frame",
        "recall_scope",
        json!({"id": "1"}),
        "",
    );
    c.mode = PermissionMode::Full;
    c.task_scope = true;
    c.frame = Some("permissions: { mode: plan }");
    framed_refuses(&c, &BOTH, "attenuation").await;
}
