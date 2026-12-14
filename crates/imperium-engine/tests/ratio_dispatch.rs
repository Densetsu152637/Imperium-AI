//! RatioHost stage 3: a Ratio harness's tool calls are dispatched through the agent's own path.
//! Each permission path is run twice in the same session setup: once as the native loop runs a
//! model's call, once as the session's harness runs the same call through `tools.call_tool`.
//! The twins must be decided alike: the same tool result for the model, the same events, the
//! same permission requests (and `user_only` marks), and the harness sees the refusal's kind.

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

/// A model that makes one call, then answers `done` once it has the result.
async fn serve(name: &'static str, arguments: Value) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let arguments = arguments.clone();
            async move {
                let last = body["messages"]
                    .as_array()
                    .and_then(|m| m.last())
                    .cloned()
                    .unwrap_or_default();
                let reply = if last["role"] == "tool" {
                    stream(json!({"choices": [{"delta": {"content": "done"}}]}))
                } else {
                    stream(json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
                        "id": "native-1", "function": {"name": name,
                        "arguments": arguments.to_string()}}]}}]}))
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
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
}

/// What a turn showed: the tool's end (`ok`, output), the permission requests (`user_only`),
/// and for a harness turn its reply.
#[derive(Debug, Default)]
struct Seen {
    finished: Vec<(bool, String)>,
    asked: Vec<bool>,
    reply: Option<String>,
}

fn canonical(dir: &Path) -> PathBuf {
    PathBuf::from(imperium_tools::plain_path(&dir.canonicalize().unwrap()))
}

async fn run(case: &Case, harness: bool) -> Seen {
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    let root = canonical(dir.path());
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let url = serve(case.tool, case.arguments.clone()).await;
    let permissions =
        Permissions::new(SharedRules::new(case.rules.clone()), SharedRules::default())
            .with_mode(case.mode);
    let mut workspace = Workspace::new(&root).unwrap().with_permissions(permissions);
    if !case.host_processes {
        workspace = workspace.without_host_processes();
    }
    let watch = Arc::new(Watch::default());
    let options = SessionOptions {
        ratio_harness: harness.then(|| {
            Arc::new(Harness {
                program: probe(case.tool, &case.arguments),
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
            max_steps: 6,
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
    }
}

fn write(path: &str) -> Value {
    json!({"path": path, "content": "x\n"})
}

/// Runs the case's twins and checks they were decided alike.
async fn twins(case: Case) {
    let native = run(&case, false).await;
    let ratio = run(&case, true).await;
    let what = case.what;
    assert_eq!(
        native.finished, ratio.finished,
        "{what}: the tool's result differs between the native loop and the harness"
    );
    assert_eq!(
        native.asked, ratio.asked,
        "{what}: the permission requests differ"
    );
    assert_eq!(native.finished.len(), 1, "{what}: one call ran: {native:?}");
    let reply = ratio.reply.unwrap_or_default();
    assert!(
        reply.contains(case.expect),
        "{what}: the harness was told `{reply}`, expected `{}`",
        case.expect
    );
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
    let native = run(&c, false).await;
    assert_eq!(native.asked, vec![true], "the floor marks it user_only");
    twins(c).await;
}
