//! RatioHost stage 3: a Ratio harness's tool calls are dispatched through the agent's own path.
//! Each permission path is run in the same session setup as the native loop runs a model's
//! call, and as the session's harness runs the same call: through `tools.call_tool` (the
//! program's own call) and through `model.chat` and `tools.dispatch_all` (the model's call, in
//! a loop like `std:default`'s). The twins must be decided alike: the same tool result for the
//! model, the same events, the same permission requests (and `user_only` marks), and the
//! program sees the refusal's kind.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{PermissionMode, PermissionRule, RuleAction};
use imperium_engine::ratio::{
    Harness, HarnessTurn, HarnessWatch, Keys, MemoryJournal, Program, compile,
};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{AgentEvent, PermissionDecision, ROOT_AGENT, SessionEvent};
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
fn probe(name: &str, arguments: &Value) -> Program {
    let source = format!(
        r#"meta {{ name: "dispatch_probe", version: "0.1.0", description: "RatioHost test probe: one tool call" }}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  let r = result(|| tools.call_tool("{name}", json.encode({arguments})))
  let said = match r {{
    Ok {{ value }} => "ok: {{value.text}}",
    Err {{ error }} => "err: {{text.show(error)}}",
  }}
  {{ text: said, status: ReplyStatus.done }}
}}
"#,
        arguments = record(arguments)
    );
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse("dispatch_probe").expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.into_bytes());
    compile(&reg, "user:dispatch_probe").expect("the probe compiles")
}

/// The harness of the model's calls: `std:default`'s loop. The model is called on the main
/// conversation with the agent's tools offered, its calls are dispatched with
/// `tools.dispatch_all`, and the turn stops at `session.info().max_steps` model calls; the reply
/// names each result's outcome.
fn model_loop() -> Program {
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

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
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
"#;
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse("dispatch_loop").expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.as_bytes().to_vec());
    compile(&reg, "user:dispatch_loop").expect("the loop compiles")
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
    let (url, bodies) = serve(case.tool, case.arguments.clone(), case.endless).await;
    let permissions =
        Permissions::new(SharedRules::new(case.rules.clone()), SharedRules::default())
            .with_mode(case.mode);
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
                    Runner::Loop => model_loop(),
                    _ => probe(case.tool, &case.arguments),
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
                },
                watch: Some(Arc::clone(&watch) as Arc<dyn HarnessWatch>),
                keys: Keys::derive(&[7; 32]),
                journal: Arc::new(MemoryJournal::default()),
                tape: None,
                store: Arc::default(),
                limits: ratio::Limits::default(),
            })
        }),
        ..SessionOptions::default()
    };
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
            tools: Vec::new(),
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
            auto_compact: false,
            auto_compact_at: None,
            attended: true,
            attachments: Default::default(),
            auto_permissions: Default::default(),
            harness: Default::default(),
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
    turn_ends(&session, &mut events, case.answer, &mut seen).await;
    seen.reply = lock(&watch.0).last().map(|t| match &t.reply {
        Ok(reply) => reply.text.clone(),
        Err((kind, message)) => format!("raised {kind}: {message}"),
    });
    seen.bodies = lock(&bodies).clone();
    session.stop();
    seen
}

async fn turn_ends(
    session: &Session,
    events: &mut broadcast::Receiver<AgentEvent>,
    answer: PermissionDecision,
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
                session.respond(request_id, answer).unwrap();
            }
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
    let mut c = case("deny rule", "write_file", write("a.txt"), "rule");
    c.rules = vec![rule("write_file", "", RuleAction::Deny)];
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

/// The session's isolation tier applies to the harness's command as to the model's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_isolation_tier_applies_to_a_command_from_either() {
    let mut c = case(
        "isolation tier",
        "run_command",
        json!({"command": "echo twin"}),
        "",
    );
    c.mode = PermissionMode::Full;
    c.sandbox = Some(imperium_tools::Sandbox::Os { network: false });
    let (native, _) = model_twins(&c).await;
    assert_eq!(native.finished.len(), 1, "{native:?}");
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
