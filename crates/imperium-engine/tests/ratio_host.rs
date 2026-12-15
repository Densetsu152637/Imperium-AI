//! RatioHost stage 1: Consul's `@turn` entry runs on Imperium's host
//! against a scripted model; every engine operation of Consul's prepared program is answered;
//! tool calls are refused; frames are checked against Imperium's own record (Ratio's contract
//! cases); the stream is bounded and a cancelled one reports what it spent; a hosted model without a price is refused
//! under a cost cap; `model.window`, `meta.setting` and the wall clock; and Imperium's framing
//! helpers against Ratio's shared vectors.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use imperium_engine::ratio::{
    AgentStore, Answer, Batch, CallOutcome, ClassTable, DISCARDED, DispatchCall, DispatchFuture,
    Dispatched, Dispatcher, Head, HostConfig, Keys, LastUsage, MAX_SETTING_BYTES, MemoryJournal,
    ModelEntry, Program, RatioHost, StoreJournal, TapeMode, TurnExtras, TurnInput, UsageSink,
    compile, run_turn, run_turn_with,
};
use imperium_models::{ChatClient, ChatFuture, ChatRequest, Completion, TokenFuture, Tokenizer};
use ratio::frame::{
    Card, FrameCtx, FrameKind, FrameOrigin, Ledgers, Location, Mode, Prices, Scope,
};
use ratio::host::{
    CountMethod, Countable, DeniedBy, EffectCtx, EffectKey, Finish, Host, HostError,
    MAX_STREAM_BYTES, MAX_STREAM_DELTAS, ModelRef, ModelRequest, OpFamily, Operation, StreamItem,
    ToolInvocation,
};
use ratio::host_tests::{Calls, Fixture};
use ratio::interp::prompt::{Message, Part, Rendered, Role};
use ratio::{CancelToken, Labels, Limits, MemoryRegistry, PackageId, RelPath, Source, Value};

// ---- support ----

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a scripted model is sent: each request's messages as one text.
type Seen = Arc<Mutex<Vec<String>>>;

/// A model endpoint whose reply is a function of the request's text.
struct Scripted {
    seen: Seen,
    reply: Box<dyn Fn(&str) -> String + Send + Sync>,
}

impl std::fmt::Debug for Scripted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Scripted")
    }
}

impl ChatClient for Scripted {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        let text: Vec<String> = request
            .messages
            .iter()
            .map(|m| m.to_wire().to_string())
            .collect();
        let text = text.join("\n");
        let reply = (self.reply)(&text);
        lock(&self.seen).push(text);
        Box::pin(async move {
            on_text(&reply);
            Ok(Completion {
                text: reply,
                ..Completion::default()
            })
        })
    }
}

fn scripted(reply: impl Fn(&str) -> String + Send + Sync + 'static) -> (Arc<Scripted>, Seen) {
    let seen: Seen = Arc::default();
    let client = Arc::new(Scripted {
        seen: Arc::clone(&seen),
        reply: Box::new(reply),
    });
    (client, seen)
}

/// Consul's replies for a clean review: every method finds nothing.
fn consul_reply(request: &str) -> String {
    if request.contains("Copy out what can be re-checked") {
        r#"{"arithmetic": []}"#.to_owned()
    } else if request.contains("Copy out each claim") {
        r#"{"claims": []}"#.to_owned()
    } else if request.contains("Name the strongest alternative") {
        "none".to_owned()
    } else {
        r#"{"findings": []}"#.to_owned()
    }
}

fn entry(name: &str, client: Arc<dyn ChatClient>, location: Location, card: Card) -> ModelEntry {
    let mut clients = imperium_engine::ChatClients::default();
    let served: Arc<dyn imperium_engine::ChatClient> = client;
    clients.register("scripted", move |_http, _endpoint| Arc::clone(&served));
    let runtime = Arc::new(imperium_engine::ModelRuntime::new(
        clients,
        reqwest::Client::new(),
        None,
    ));
    let model = imperium_engine::ResolvedModel {
        spec: format!("eval:{name}-model"),
        endpoint: imperium_engine::Endpoint {
            base_url: "http://unreachable.invalid/v1".into(),
            api_key: None,
        },
        model: format!("{name}-model"),
        pricing: None,
        local: false,
        context_window: None,
        kind: "scripted".into(),
        reasoning: None,
    };
    let mut entry = ModelEntry::new(name, model, runtime, card);
    entry.location = location;
    entry
}

fn local_card() -> Card {
    Card {
        max_output: Some(4000),
        window: Some(32_768),
        prices: None,
        local: true,
        structured: ratio::host::Structured::None,
        logprobs: false,
    }
}

/// The session's scope for a headless root turn: the main conversation, no one attending.
fn session_scope() -> Scope {
    let mut scope = Scope::session();
    scope.mode = Mode::Default;
    scope.attended = false;
    scope.context = ratio::frame::Context::Main;
    scope
}

fn harnesses_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../harnesses")
}

fn add_dir(reg: &mut MemoryRegistry, name: &str, dir: &Path) {
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse(name).expect("a package name"),
    );
    for e in std::fs::read_dir(dir).expect("the package folder") {
        let p = e.expect("an entry").path();
        if p.extension().is_some_and(|x| x == "ratio") {
            let file = p.file_name().unwrap().to_str().unwrap().to_owned();
            let rel = RelPath::parse(&file).expect("a path");
            if file == "main.ratio" {
                reg.set_entry(&pkg, rel.clone());
            }
            reg.add_file(&pkg, rel, std::fs::read(&p).expect("the file"));
        }
    }
}

fn consul() -> Program {
    let mut reg = MemoryRegistry::new();
    add_dir(&mut reg, "consul", &harnesses_dir().join("consul"));
    compile(&reg, "user:consul").expect("Consul compiles")
}

fn probe(name: &str, source: &str) -> Program {
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse(name).expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.as_bytes().to_vec());
    compile(&reg, &format!("user:{name}")).expect("the probe compiles")
}

fn h2_plan_message() -> String {
    let text = std::fs::read_to_string(harnesses_dir().join("consul/fixtures/h2-plan.json"))
        .expect("the H2 plan fixture");
    let task: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    task["message"].as_str().expect("a message").to_owned()
}

fn root_frame(scope: &Scope) -> FrameCtx {
    let (ledgers, node) = Ledgers::new(scope.budget, scope.width.max(1));
    FrameCtx {
        path: Arc::from("turn"),
        parent: None,
        kind: FrameKind::Entry,
        harness: Arc::from("turn"),
        scope: Arc::new(scope.clone()),
        ledgers,
        node,
        settings: Arc::new(ratio::frame::Settings::default()),
        origin: FrameOrigin::Session,
        main_system: None,
    }
}

fn effect(cancel: &CancelToken) -> EffectCtx {
    EffectCtx {
        key: EffectKey {
            frame: Arc::from("turn"),
            branch: Arc::from(""),
            site: ([0; 32], 1),
            occurrence: 0,
        },
        cancel: cancel.clone(),
        deadline: None,
    }
}

fn op(builtin: &str, args: Vec<(&str, Value)>) -> Operation {
    Operation {
        family: OpFamily::of(builtin),
        builtin: Arc::from(builtin),
        args: args.into_iter().map(|(n, v)| (Arc::from(n), v)).collect(),
        secret: false,
        rendered: Vec::new(),
    }
}

fn host_with(
    rt: &tokio::runtime::Runtime,
    scope: Scope,
    models: Vec<ModelEntry>,
) -> Arc<RatioHost> {
    let mut config = HostConfig::new(rt.handle().clone(), scope);
    config.models = models;
    config.headless = true;
    RatioHost::new(config)
}

fn run(
    host: &Arc<RatioHost>,
    program: &Program,
    message: &str,
) -> imperium_engine::ratio::TurnOutcome {
    let input = TurnInput {
        message: message.to_owned(),
        index: 0,
        resumed: false,
    };
    ratio::block_on(run_turn(
        host,
        program,
        &input,
        Limits::default(),
        CancelToken::new(),
    ))
    .expect("the turn starts")
}

// ---- Consul ----

/// Goal 1's engine half: Consul's `@turn` entry reviews the H2 plan on RatioHost, every method in
/// its own frame, against a scripted model, and replies with its critique.
#[test]
fn consul_reviews_the_h2_plan_on_ratio_host() {
    let rt = runtime();
    let (client, seen) = scripted(consul_reply);
    let host = host_with(
        &rt,
        session_scope(),
        vec![entry("princeps", client, Location::Local, local_card())],
    );
    let program = consul();
    assert_eq!(program.name, "user:consul");
    assert_eq!(program.version.as_deref(), Some("0.1.0"));
    assert_eq!(program.hash.len(), 64);
    let outcome = run(&host, &program, &h2_plan_message());
    // What Consul asked for and the call went without is said, and nothing else is: its
    // temperature, which this scripted client does not apply (it implements none of the request
    // seam). Consul sets no effort or thinking.
    assert!(
        outcome
            .notices
            .iter()
            .any(|n| n.contains("a temperature") && n.contains("does not apply it")),
        "{:?}",
        outcome.notices
    );
    assert!(
        outcome
            .notices
            .iter()
            .all(|n| n.contains("a temperature") && n.contains("does not apply it")),
        "{:?}",
        outcome.notices
    );
    let reply = outcome.reply.expect("Consul replies");
    assert_eq!(reply.status, "done");
    let critique: serde_json::Value = serde_json::from_str(&reply.text).expect("a JSON critique");
    assert_eq!(critique["failed"], serde_json::json!([]), "{critique}");
    let methods = critique["methods"].as_array().expect("methods");
    assert_eq!(
        methods.len(),
        7,
        "precedent is skipped headless: {critique}"
    );
    assert!(
        !methods.iter().any(|m| m == "precedent"),
        "no web search runs headless"
    );
    assert!(matches!(
        critique["verdict"].as_str(),
        Some("accept" | "revise")
    ));
    assert_eq!(lock(&seen).len(), 7, "one model call per method");
    // The main conversation: the user's message, then the critique.
    let main = host.main_conversation();
    assert_eq!(main.len(), 2);
    assert_eq!((main[0].role, main[1].role), ("user", "assistant"));
    assert_eq!(main[1].text, reply.text);
    // Consul's `permissions: { mode: plan }` frame opens with plan mode met against the
    // session's `default`.
    let opened = host.opened_frames();
    assert!(
        opened
            .iter()
            .any(|(path, mode)| path.contains("consul@") && *mode == Mode::Plan),
        "{opened:?}"
    );
    assert!(
        opened.iter().all(|(_, mode)| mode.within(Mode::Default)),
        "no frame is wider than the session: {opened:?}"
    );
    let record = host.run_record();
    assert_eq!(
        record.labels.get("consul_persona").map(String::as_str),
        Some("on")
    );
    assert!(
        record
            .metrics
            .iter()
            .any(|(name, _, _)| name == "consul_methods")
    );
}

/// How Ratio's bridge reaches the host for a built-in (`ratio_eval::host::bridge`): the engine
/// operations are what is left after events, approvals, model calls and tool calls.
fn is_operation(rule: &ratio::checker::BuiltinRules) -> bool {
    let b = rule.name.as_str();
    // A built-in outside a module (`trust`, `par_map_settled`) is the interpreter's own.
    if !b.contains('.') {
        return false;
    }
    let event = b.starts_with("log.")
        || matches!(
            b,
            "trace.event" | "session.emit" | "session.stream" | "session.notify"
        );
    let approval = matches!(b, "declassify" | "session.request_approval");
    let model = rule.effects.iter().any(|e| e == "model");
    let engine_read = matches!(
        b.strip_prefix("tools."),
        Some("mcp_servers" | "offered" | "spec" | "has" | "skills" | "plugins" | "refuse")
    );
    let tool = b.starts_with("tools.") && !engine_read;
    !(event || approval || model || tool)
}

fn turn_value() -> Value {
    Value::record(vec![
        ("message", Value::text("Artifact type: plan")),
        ("payloads", Value::list(Vec::new()).unwrap()),
        ("attachments", Value::list(Vec::new()).unwrap()),
        ("index", Value::int(0)),
        ("resumed", Value::bool(false)),
    ])
    .unwrap()
}

/// Arguments that exercise an operation once.
fn arguments(builtin: &str) -> Vec<(&'static str, Value)> {
    match builtin {
        "context.append_turn" => vec![("conv", Value::int(1)), ("turn", turn_value())],
        "context.append_assistant" => vec![("conv", Value::int(1)), ("text", Value::text("ok"))],
        "eval.label" => vec![("key", Value::text("k")), ("value", Value::text("v"))],
        "eval.metric" => vec![("name", Value::text("m")), ("value", Value::float(1.0))],
        "tools.has" => vec![("name", Value::text("web_search"))],
        "model.window" => vec![("model", Value::text("princeps"))],
        "meta.setting" => vec![
            ("key", Value::text("calculator")),
            ("package", Value::text("user:consul")),
        ],
        _ => Vec::new(),
    }
}

/// The built-ins only a harness test answers (Ratio's scripted host, `imperium harness test` in
/// stage 4): Consul's test helpers name them. A live run refuses them, so no run reads fixtures.
const TEST_ONLY: [&str; 3] = ["eval.fixture", "eval.script_model", "eval.script_tool"];

/// Every engine operation in Consul's prepared program (derived from the program, not a hand
/// list) is answered once through RatioHost; none is `Unsupported`, apart from the test-only
/// built-ins of [`TEST_ONLY`], which are refused.
#[test]
fn every_engine_operation_of_consuls_program_is_answered() {
    let rt = runtime();
    let (client, _) = scripted(consul_reply);
    let host = host_with(
        &rt,
        session_scope(),
        vec![entry("princeps", client, Location::Local, local_card())],
    );
    let program = consul();
    let rules = ratio::checker::builtin_rules();
    let operations: Vec<String> = program
        .effects
        .iter()
        .filter(|b| {
            rules
                .iter()
                .find(|r| &r.name == *b)
                .is_some_and(is_operation)
        })
        .cloned()
        .collect();
    println!("Consul's engine operations: {operations:?}");
    for expected in [
        "context.main",
        "context.append_turn",
        "context.append_assistant",
        "eval.task",
        "eval.label",
        "eval.metric",
        "eval.is_headless",
        "tools.has",
        "model.window",
        "meta.setting",
    ] {
        assert!(
            operations.iter().any(|o| o == expected),
            "`{expected}` is in Consul's program: {operations:?}"
        );
    }
    let frame = root_frame(&session_scope());
    let cancel = CancelToken::new();
    for builtin in &operations {
        if TEST_ONLY.contains(&builtin.as_str()) {
            let refused = ratio::block_on(Arc::clone(&host).operate(
                frame.clone(),
                effect(&cancel),
                op(builtin, Vec::new()),
            ));
            // Ratio's contract: only its testing host answers the script operations.
            assert!(
                matches!(refused, Err(HostError::Invalid { .. })),
                "{builtin}"
            );
            continue;
        }
        let answered = ratio::block_on(Arc::clone(&host).operate(
            frame.clone(),
            effect(&cancel),
            op(builtin, arguments(builtin)),
        ));
        assert!(
            !matches!(answered, Err(HostError::Unsupported { .. })),
            "`{builtin}` is answered: {answered:?}"
        );
    }
    // Tool calls are not operations: `call_tool` answers `Unsupported` (stage 3 dispatches).
    assert!(!operations.iter().any(|o| o == "tools.web_search"));
    let call = ToolInvocation {
        tool: Arc::from("web_search"),
        builtin: Arc::from("tools.web_search"),
        args: vec![(Arc::from("query"), Value::text("x"))],
        secret: false,
        in_defer: false,
    };
    let refused = ratio::block_on(Arc::clone(&host).call_tool(frame, effect(&cancel), call));
    assert!(matches!(refused, Err(HostError::Unsupported { .. })));
}

// ---- turn.changes ----

/// A change set that answers one file.
#[derive(Debug)]
struct OneChange;

impl imperium_engine::turn_changes::ChangeSource for OneChange {
    fn changes(&self) -> imperium_engine::turn_changes::ChangeFuture {
        Box::pin(async {
            Ok(imperium_engine::turn_changes::ChangeReport {
                changes: vec![imperium_engine::turn_changes::Change {
                    path: "src/lib.rs".into(),
                    status: "modified",
                    before: Some("aaa".into()),
                    after: Some("bbb".into()),
                    large: false,
                    source: imperium_engine::turn_changes::Source::Command,
                    possible: Vec::new(),
                }],
                total: 1,
                truncated: false,
                unwatched_folders: 0,
            })
        })
    }
}

fn changes_host(rt: &tokio::runtime::Runtime, scope: Scope, with_source: bool) -> Arc<RatioHost> {
    let mut config = HostConfig::new(rt.handle().clone(), scope);
    config.headless = true;
    if with_source {
        config.changes = Some(Arc::new(OneChange));
    }
    RatioHost::new(config)
}

fn tool_scope() -> Scope {
    let mut scope = session_scope();
    scope.tools = ratio::frame::ToolSet::of(ratio::frame::ToolPat::parse("turn.changes"));
    scope
}

#[test]
fn turn_changes_answers_the_change_set_as_untrusted_text_when_the_scope_allows_it() {
    let rt = runtime();
    let scope = tool_scope();
    let host = changes_host(&rt, scope.clone(), true);
    let frame = root_frame(&scope);
    let cancel = CancelToken::new();
    let answered = ratio::block_on(Arc::clone(&host).call_tool(
        frame.clone(),
        effect(&cancel),
        call("turn.changes", "tools.call_tool"),
    ))
    .expect("answered");
    let text = answered
        .value
        .field("text")
        .and_then(|v| v.as_text().map(str::to_owned));
    let json: serde_json::Value = serde_json::from_str(&text.expect("a text field")).unwrap();
    assert_eq!(json["untrusted"], true);
    assert_eq!(json["changes"][0]["path"], "src/lib.rs");
    assert_eq!(json["changes"][0]["source"], "command");
    assert_eq!(json["changes"][0]["before"], "aaa");
    // The tool is had where the scope allows it; no other is.
    let has = |name: &str| {
        ratio::block_on(Arc::clone(&host).operate(
            frame.clone(),
            effect(&cancel),
            op("tools.has", vec![("name", Value::text(name))]),
        ))
        .expect("answered")
        .as_bool()
    };
    assert_eq!(has("turn.changes"), Some(true));
    assert_eq!(has("web_search"), Some(false));
}

#[test]
fn turn_changes_is_refused_outside_the_scope_and_without_a_change_set() {
    let rt = runtime();
    let cancel = CancelToken::new();
    // The scope has no tools: attenuation refuses it. (A session's own scope allows every tool.)
    let mut scope = session_scope();
    scope.tools = ratio::frame::ToolSet::none();
    let host = changes_host(&rt, scope.clone(), true);
    let refused = ratio::block_on(Arc::clone(&host).call_tool(
        root_frame(&scope),
        effect(&cancel),
        call("turn.changes", "tools.call_tool"),
    ));
    assert!(
        matches!(refused, Err(HostError::Denied { .. })),
        "{refused:?}"
    );
    let has = ratio::block_on(Arc::clone(&host).operate(
        root_frame(&scope),
        effect(&cancel),
        op("tools.has", vec![("name", Value::text("turn.changes"))]),
    ))
    .expect("answered");
    assert_eq!(has.as_bool(), Some(false));
    // The scope allows it, but the session has no change set.
    let scope = tool_scope();
    let host = changes_host(&rt, scope.clone(), false);
    let missing = ratio::block_on(Arc::clone(&host).call_tool(
        root_frame(&scope),
        effect(&cancel),
        call("turn.changes", "tools.call_tool"),
    ));
    assert!(
        matches!(missing, Err(HostError::NotFound { .. })),
        "{missing:?}"
    );
}

const PROBE_CHANGES: &str = r#"meta { name: "probe_changes", version: "0.1.0", description: "RatioHost test probe: reads the turn's changes" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let r = tools.call_tool("turn.changes", json.encode({}))
  { text: r.text, status: ReplyStatus.done }
}
"#;

/// A change set whose one file can be swapped between runs.
#[derive(Debug)]
struct Swappable(Mutex<&'static str>);

impl imperium_engine::turn_changes::ChangeSource for Swappable {
    fn changes(&self) -> imperium_engine::turn_changes::ChangeFuture {
        let path = *lock(&self.0);
        Box::pin(async move {
            Ok(imperium_engine::turn_changes::ChangeReport {
                changes: vec![imperium_engine::turn_changes::Change {
                    path: path.into(),
                    status: "added",
                    before: None,
                    after: Some("ccc".into()),
                    large: false,
                    source: imperium_engine::turn_changes::Source::Mcp,
                    possible: Vec::new(),
                }],
                total: 1,
                truncated: false,
                unwatched_folders: 0,
            })
        })
    }
}

/// `turn.changes` is a tool call like any other, so a recorded turn replays it from the tape: a
/// replay after the files changed answers what was recorded, not what is on disk now.
#[test]
fn a_replay_answers_the_recorded_change_set_not_the_files_as_they_are_now() {
    let rt = runtime();
    let scope = tool_scope();
    let program = probe("probe_changes", PROBE_CHANGES);
    let source = Arc::new(Swappable(Mutex::new("recorded.txt")));
    let host_over = |source: &Arc<Swappable>| {
        let mut config = HostConfig::new(rt.handle().clone(), scope.clone());
        config.headless = true;
        config.changes =
            Some(Arc::clone(source) as Arc<dyn imperium_engine::turn_changes::ChangeSource>);
        RatioHost::new(config)
    };
    let input = TurnInput {
        message: "go".to_owned(),
        index: 0,
        resumed: false,
    };
    let key = [7u8; 32];
    let recorded = ratio::block_on(run_turn_with(
        &host_over(&source),
        &program,
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: None,
            tape: Some(imperium_engine::ratio::TapeMode::Record { key }),
        },
    ))
    .expect("the turn starts");
    let first = recorded.reply.expect("replies").text;
    assert!(first.contains("recorded.txt"), "{first}");
    let tape = recorded.tape.expect("a tape was recorded");

    // The files change; the replay still answers the recorded set.
    *lock(&source.0) = "changed-since.txt";
    let replayed = ratio::block_on(run_turn_with(
        &host_over(&source),
        &program,
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: None,
            tape: Some(imperium_engine::ratio::TapeMode::Replay { tape, key }),
        },
    ))
    .expect("the turn starts");
    let again = replayed.reply.expect("replays").text;
    assert_eq!(again, first);
    assert!(!again.contains("changed-since"), "{again}");
}

/// A change set that cannot be made is an error the program sees, never an empty list.
#[derive(Debug)]
struct Unavailable;

impl imperium_engine::turn_changes::ChangeSource for Unavailable {
    fn changes(&self) -> imperium_engine::turn_changes::ChangeFuture {
        Box::pin(async { Err("the session's folders are not in a git repository".to_string()) })
    }
}

#[test]
fn a_change_set_that_cannot_be_made_is_an_error_naming_why() {
    let rt = runtime();
    let scope = tool_scope();
    let mut config = HostConfig::new(rt.handle().clone(), scope.clone());
    config.changes = Some(Arc::new(Unavailable));
    let host = RatioHost::new(config);
    let cancel = CancelToken::new();
    let failed = ratio::block_on(Arc::clone(&host).call_tool(
        root_frame(&scope),
        effect(&cancel),
        call("turn.changes", "tools.call_tool"),
    ));
    match failed {
        Err(HostError::Invalid { message }) => {
            assert!(message.contains("not in a git repository"), "{message}")
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

// ---- Ratio's frame cases ----

/// A host the fixture made, as the suite holds it and as it is.
type Made = (Arc<dyn Host>, Arc<RatioHost>);

struct ImperiumFixture {
    runtime: tokio::runtime::Runtime,
    made: Mutex<Vec<Made>>,
}

impl ImperiumFixture {
    fn concrete(&self, host: &Arc<dyn Host>) -> Arc<RatioHost> {
        lock(&self.made)
            .iter()
            .find(|(d, _)| Arc::ptr_eq(d, host))
            .map(|(_, c)| Arc::clone(c))
            .expect("a host this fixture made")
    }
}

fn call(tool: &str, builtin: &str) -> ToolInvocation {
    ToolInvocation {
        tool: Arc::from(tool),
        builtin: Arc::from(builtin),
        args: Vec::new(),
        secret: false,
        in_defer: false,
    }
}

/// The fixture's tools, run as a dispatcher runs a session's: `slow_read` and `slow_remote`
/// take five seconds, `never_drain` never ends, `needs_approval` waits for the desk's answer
/// (its pending request registered with the call's gate), and every other tool answers at once.
/// Each marks its gate started right before it runs, and runs nothing when that fails.
#[derive(Debug)]
struct FixtureTools;

impl Dispatcher for FixtureTools {
    fn dispatch(&self, call: DispatchCall) -> DispatchFuture {
        // The request is queued when the call is made, before its future is polled.
        let pending = (call.name == "needs_approval").then(|| {
            let (id, answer) = call.desk.ask("tool", "needs_approval".to_owned());
            let desk = Arc::clone(&call.desk);
            call.gate.on_withdraw(move || {
                desk.take_back(id);
            });
            answer
        });
        Box::pin(async move {
            let ran = |text: &str| Dispatched {
                text: text.to_owned(),
                outcome: CallOutcome::Ok,
            };
            if let Some(answer) = pending {
                let approved = answer.await.is_ok_and(|a| a.approve);
                if !approved {
                    return Dispatched {
                        text: "The user denied this action.".to_owned(),
                        outcome: CallOutcome::Denied(DeniedBy::User),
                    };
                }
            }
            if !call.gate.start() {
                return Dispatched {
                    text: "withdrawn".to_owned(),
                    outcome: CallOutcome::Failed,
                };
            }
            match call.name.as_str() {
                "slow_read" | "slow_remote" => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    ran("slow")
                }
                "never_drain" => std::future::pending().await,
                _ => ran("done"),
            }
        })
    }
}

/// The fixture's class table: the user's configuration classes its tools.
fn fixture_classes() -> ClassTable {
    ClassTable::default()
        .with("slow_read", ratio::host::ToolClass::abort(false))
        .read_only_mcp("slow_remote")
        .with(
            "never_drain",
            ratio::host::ToolClass::drain(Duration::from_secs(2)),
        )
}

impl Fixture for ImperiumFixture {
    fn host(&self, scope: &Scope) -> Arc<dyn Host> {
        let (client, _) = scripted(|_| "hello".to_owned());
        let hosted = Card {
            prices: Some(Prices {
                input: 0,
                output: 0,
            }),
            local: false,
            ..local_card()
        };
        let mut config = HostConfig::new(self.runtime.handle().clone(), scope.clone());
        config.models = vec![entry("hosted", client, Location::Cloud, hosted)];
        config.headless = true;
        config.dispatcher = Some(Arc::new(FixtureTools));
        config.classes = fixture_classes();
        let concrete = RatioHost::new(config);
        let host: Arc<dyn Host> = concrete.clone();
        lock(&self.made).push((Arc::clone(&host), concrete));
        host
    }

    fn calls(&self) -> Calls {
        Calls {
            network: call("web_fetch", "tools.web_fetch"),
            command: call("run_command", "tools.run_command"),
            write: call("write_file", "tools.write_file"),
            mcp: call("mcp__srv__t", "tools.mcp_call"),
            any_tool: call("read_file", "tools.call_tool"),
            slow_abort: call("slow_read", "tools.call_tool"),
            slow_remote: call("slow_remote", "tools.call_tool"),
            never_drain: call("never_drain", "tools.call_tool"),
            needs_approval: call("needs_approval", "tools.call_tool"),
        }
    }

    fn tool_table(&self, host: &Arc<dyn Host>) -> Vec<String> {
        self.concrete(host).classes().names()
    }

    fn answer_approval(&self, host: &Arc<dyn Host>, approve: bool, for_session: bool) -> bool {
        self.concrete(host).desk().respond_last(Answer {
            approve,
            for_session,
            text: None,
        })
    }

    fn remembered(&self, _host: &Arc<dyn Host>) -> (bool, bool) {
        (false, false)
    }

    fn stop_session(&self, host: &Arc<dyn Host>) {
        self.concrete(host).stop_session();
    }

    fn hosted_model(&self) -> ModelRef {
        ModelRef(Arc::from("hosted"))
    }

    fn loaded_harness(&self, host: &Arc<dyn Host>) -> FrameOrigin {
        let origin = FrameOrigin::Harness {
            package: Arc::from("app"),
            entry_hash: [0x11; 32],
            key: Arc::from("main.ratio::h"),
        };
        self.concrete(host)
            .load_packages([(Arc::from("app"), [0x11; 32])], [origin.clone()], []);
        origin
    }

    fn loaded_block(&self, host: &Arc<dyn Host>) -> ([u8; 32], u32) {
        let site = ([0x11; 32], 7);
        self.concrete(host).load_packages([], [], [site]);
        site
    }

    fn started_entry(&self, host: &Arc<dyn Host>) -> FrameOrigin {
        let origin = FrameOrigin::Entry {
            package: Arc::from("app"),
            entry_hash: [0x11; 32],
            key: Arc::from("main.ratio::turn_entry"),
        };
        self.concrete(host).start_entry(origin.clone());
        origin
    }
}

/// Ratio's whole contract suite (`ratio::host_tests::run_all`) against `RatioHost`: the frame
/// cases (a child wider than Imperium's record of its parent in any dimension is refused, also
/// when the parent context was forged wider, and a forged kind is refused), every secrecy sink
/// through the raw trait, the cancellation cases (the class table bounded, abort acknowledged,
/// a remote abort abandoned, a drain failed at its bound, deadlines, withdrawal and a late
/// answer discarded, an answer that starts the call, a session stop draining), the script
/// operations and the decoding cases.
#[test]
fn contract_all() {
    ratio::host_tests::run_all(&ImperiumFixture {
        runtime: runtime(),
        made: Mutex::new(Vec::new()),
    });
}

// ---- streams ----

/// A model server that streams `deltas` deltas of `size` bytes, then (when `hang`) never ends.
#[derive(Debug)]
struct Flood {
    deltas: usize,
    size: usize,
    hang: bool,
}

impl ChatClient for Flood {
    fn stream<'a>(
        &'a self,
        _request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let delta = "x".repeat(self.size);
            for _ in 0..self.deltas {
                on_text(&delta);
            }
            if self.hang {
                std::future::pending::<()>().await;
            }
            Ok(Completion::default())
        })
    }
}

fn request(model: &str) -> ModelRequest {
    let part = |text: &str, trusted: bool| Part {
        section: if trusted { "system" } else { "data" },
        text: text.to_owned(),
        trusted,
        labels: Labels::NONE,
    };
    ModelRequest {
        builtin: Arc::from("model.stream"),
        model: ModelRef(Arc::from(model)),
        rendered: Arc::new(Rendered {
            system: vec![part("Answer.", true)],
            messages: vec![Message {
                role: Role::User,
                parts: vec![part("The question.", false)],
            }],
        }),
        max_tokens: None,
        options: Vec::new(),
        schema: None,
        attempt: 0,
        temperature: None,
        logprobs: false,
        raw: false,
        secret: false,
        require_schema: false,
    }
}

fn next(stream: &mut Box<dyn ratio::host::ModelStream>) -> StreamItem {
    ratio::block_on(std::future::poll_fn(|cx| stream.poll_next(cx)))
}

/// Reads the stream to its end: the deltas it delivered and how it ended.
fn drain(stream: &mut Box<dyn ratio::host::ModelStream>) -> (usize, StreamItem) {
    let mut deltas = 0;
    loop {
        match next(stream) {
            StreamItem::Delta(_) => deltas += 1,
            end => return (deltas, end),
        }
    }
}

fn flood_host(rt: &tokio::runtime::Runtime, flood: Flood) -> (Arc<RatioHost>, Arc<LastUsage>) {
    let usage = Arc::new(LastUsage::default());
    let mut config = HostConfig::new(rt.handle().clone(), session_scope());
    config.models = vec![entry("m", Arc::new(flood), Location::Local, local_card())];
    config.usage = Some(usage.clone() as Arc<dyn UsageSink>);
    (RatioHost::new(config), usage)
}

#[test]
fn a_stream_past_the_delta_bound_fails_with_its_usage() {
    let rt = runtime();
    let (host, usage) = flood_host(
        &rt,
        Flood {
            deltas: MAX_STREAM_DELTAS + 1,
            size: 1,
            hang: false,
        },
    );
    let cancel = CancelToken::new();
    let mut stream =
        Arc::clone(&host).stream(root_frame(&session_scope()), effect(&cancel), request("m"));
    let (deltas, end) = drain(&mut stream);
    assert!(deltas <= MAX_STREAM_DELTAS);
    let StreamItem::Failed(HostError::ModelFailed { .. }, Some(spent)) = end else {
        panic!("a stream past the bound fails: {end:?}");
    };
    assert_eq!(usage.charges().last().map(|(_, u)| *u), Some(spent));
}

#[test]
fn a_stream_past_the_byte_bound_fails_with_its_usage() {
    let rt = runtime();
    let (host, usage) = flood_host(
        &rt,
        Flood {
            deltas: MAX_STREAM_BYTES / (1 << 20) + 1,
            size: 1 << 20,
            hang: false,
        },
    );
    let cancel = CancelToken::new();
    let mut stream =
        Arc::clone(&host).stream(root_frame(&session_scope()), effect(&cancel), request("m"));
    let (_, end) = drain(&mut stream);
    let StreamItem::Failed(HostError::ModelFailed { .. }, Some(spent)) = end else {
        panic!("a stream past 16 MiB fails: {end:?}");
    };
    assert_eq!(usage.charges().last().map(|(_, u)| *u), Some(spent));
}

#[test]
fn a_stream_cancelled_after_its_third_delta_ends_with_the_usage_it_spent() {
    let rt = runtime();
    let (host, usage) = flood_host(
        &rt,
        Flood {
            deltas: 3,
            size: 8,
            hang: true,
        },
    );
    let cancel = CancelToken::new();
    let mut stream =
        Arc::clone(&host).stream(root_frame(&session_scope()), effect(&cancel), request("m"));
    for _ in 0..3 {
        assert!(matches!(next(&mut stream), StreamItem::Delta(_)));
    }
    cancel.cancel();
    let StreamItem::End(end) = next(&mut stream) else {
        panic!("a cancelled stream ends");
    };
    assert_eq!(end.finish, Finish::Cancelled);
    // The input's estimate and the 24 characters received.
    assert_eq!(end.usage.output_tokens, 6);
    assert!(end.usage.input_tokens > 0);
    // The session's budgets are charged exactly that usage.
    assert_eq!(
        usage.charges(),
        vec![("eval:m-model".to_owned(), end.usage)]
    );
}

/// A stream dropped mid-reply (its future dropped, its task aborted) still charges the usage
/// it spent: the input's estimate and the text received.
#[test]
fn a_dropped_stream_still_charges_its_usage() {
    let rt = runtime();
    let (host, usage) = flood_host(
        &rt,
        Flood {
            deltas: 2,
            size: 8,
            hang: true,
        },
    );
    let cancel = CancelToken::new();
    let mut stream =
        Arc::clone(&host).stream(root_frame(&session_scope()), effect(&cancel), request("m"));
    for _ in 0..2 {
        assert!(matches!(next(&mut stream), StreamItem::Delta(_)));
    }
    drop(stream);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while usage.charges().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let charges = usage.charges();
    assert_eq!(charges.len(), 1, "charged once: {charges:?}");
    assert_eq!(charges[0].1.output_tokens, 4, "16 characters received");
}

// ---- the main system prompt, budgets ----

const PROBE: &str = r#"meta { name: "probe", version: "0.1.0", description: "RatioHost test probe: one model call" }

const PROBE_MODEL: ModelRef = "probe"

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, model: PROBE_MODEL }
{
  let said = model.generate(prompt {
    system "Answer in one word."
    data turn.message as "question"
  })
  { text: said, status: ReplyStatus.done }
}
"#;

/// Under a cost cap a hosted model without a configured price is refused (`Budget { which:
/// cost }`), and one priced at 0 is admitted.
#[test]
fn a_hosted_model_without_a_price_is_refused_under_a_cost_cap() {
    let rt = runtime();
    let mut capped = session_scope();
    capped.budget.cost = Some(1_000_000);
    let unpriced = Card {
        max_output: Some(4000),
        window: Some(32_768),
        prices: None,
        local: false,
        structured: ratio::host::Structured::None,
        logprobs: false,
    };
    let (client, seen) = scripted(|_| "yes".to_owned());
    let host = host_with(
        &rt,
        capped.clone(),
        vec![entry("probe", client, Location::Cloud, unpriced)],
    );
    let outcome = run(&host, &probe("probe", PROBE), "Is it on?");
    let (kind, message) = outcome.reply.expect_err("refused");
    assert!(
        format!("{kind} {message}").to_lowercase().contains("cost"),
        "{kind}: {message}"
    );
    assert!(lock(&seen).is_empty(), "no model was called");

    let priced = Card {
        prices: Some(Prices {
            input: 0,
            output: 0,
        }),
        ..unpriced
    };
    let (client, seen) = scripted(|_| "yes".to_owned());
    let host = host_with(
        &rt,
        capped,
        vec![entry("probe", client, Location::Cloud, priced)],
    );
    let outcome = run(&host, &probe("probe", PROBE), "Is it on?");
    assert_eq!(outcome.reply.expect("admitted").text, "yes");
    assert_eq!(lock(&seen).len(), 1);
}

// ---- operations ----

#[test]
fn model_window_is_the_known_window_or_none() {
    let rt = runtime();
    let (client, _) = scripted(|_| String::new());
    let unknown = Card {
        window: None,
        ..local_card()
    };
    let host = host_with(
        &rt,
        session_scope(),
        vec![
            entry("princeps", client.clone(), Location::Local, local_card()),
            entry("bare", client, Location::Local, unknown),
        ],
    );
    let frame = root_frame(&session_scope());
    let cancel = CancelToken::new();
    let window = |model: &str| {
        ratio::block_on(Arc::clone(&host).operate(
            frame.clone(),
            effect(&cancel),
            op("model.window", vec![("model", Value::text(model))]),
        ))
        .expect("answered")
    };
    assert_eq!(window("princeps").as_int(), Some(32_768));
    assert!(window("bare").is_none());
    assert!(window("nowhere").is_none());
}

#[test]
fn meta_setting_reads_the_users_harness_settings_only() {
    let rt = runtime();
    let mut config = HostConfig::new(rt.handle().clone(), session_scope());
    let mut consul = BTreeMap::new();
    consul.insert("calculator".to_owned(), "mcp__calc__eval".to_owned());
    consul.insert("long".to_owned(), "x".repeat(MAX_SETTING_BYTES + 1));
    config
        .harness_settings
        .insert("user:consul".to_owned(), consul.clone());
    config
        .harness_settings
        .insert("authored:session/consul".to_owned(), consul);
    let host = RatioHost::new(config);
    let frame = root_frame(&session_scope());
    let cancel = CancelToken::new();
    let setting = |package: &str, key: &str| {
        ratio::block_on(Arc::clone(&host).operate(
            frame.clone(),
            effect(&cancel),
            op(
                "meta.setting",
                vec![("key", Value::text(key)), ("package", Value::text(package))],
            ),
        ))
    };
    assert_eq!(
        setting("user:consul", "calculator")
            .expect("answered")
            .as_text(),
        Some("mcp__calc__eval")
    );
    assert!(setting("user:consul", "unset").expect("answered").is_none());
    assert!(matches!(
        setting("user:consul", "long"),
        Err(HostError::Invalid { .. })
    ));
    assert!(
        setting("authored:session/consul", "calculator")
            .expect("answered")
            .is_none(),
        "never for an authored package"
    );
}

#[test]
fn an_approval_is_refused_unattended() {
    let rt = runtime();
    let host = host_with(&rt, session_scope(), Vec::new());
    let cancel = CancelToken::new();
    let asked = ratio::block_on(Arc::clone(&host).approve(
        root_frame(&session_scope()),
        effect(&cancel),
        ratio::host::ApprovalRequest {
            kind: ratio::host::ApprovalKind::Request,
            summary: ratio::host::Labelled::plain("go?".to_owned()),
            detail: None,
        },
    ));
    assert!(matches!(
        asked,
        Err(HostError::Denied {
            by: DeniedBy::Unattended,
            ..
        })
    ));
}

/// An approval whose call is dropped before the answer leaves the desk.
#[test]
fn a_dropped_approval_leaves_the_desk() {
    let rt = runtime();
    let mut scope = session_scope();
    scope.attended = true;
    let host = host_with(&rt, scope.clone(), Vec::new());
    let cancel = CancelToken::new();
    let asked = Arc::clone(&host).approve(
        root_frame(&scope),
        effect(&cancel),
        ratio::host::ApprovalRequest {
            kind: ratio::host::ApprovalKind::Request,
            summary: ratio::host::Labelled::plain("go?".to_owned()),
            detail: None,
        },
    );
    assert_eq!(host.desk().list().len(), 1);
    drop(asked);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !host.desk().list().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(host.desk().list().is_empty());
}

/// The wall clock reports the local zone's offset (Ratio's default reports UTC as local).
#[test]
fn the_wall_clock_has_the_local_offset() {
    let rt = runtime();
    let host = host_with(&rt, session_scope(), Vec::new());
    let clock = host.wall_clock();
    let now = chrono::Local::now();
    assert_eq!(clock.offset_minutes, now.offset().local_minus_utc() / 60);
    assert!((clock.utc_micros - now.timestamp_micros()).abs() < 5_000_000);
    if let Ok(expected) = std::env::var("RATIO_HOST_TZ_OFFSET") {
        assert_eq!(clock.offset_minutes.to_string(), expected);
    }
}

/// The same with `TZ` set, in a process of its own (the variable is read once per process).
#[cfg(unix)]
#[test]
fn the_wall_clock_follows_tz() {
    if std::env::var("RATIO_HOST_TZ_OFFSET").is_ok() {
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().expect("the test binary"))
        .args(["the_wall_clock_has_the_local_offset", "--exact"])
        .env("TZ", "Etc/GMT-3")
        .env("RATIO_HOST_TZ_OFFSET", "180")
        .status()
        .expect("the test binary runs");
    assert!(status.success());
}

/// The timer fires when polled from a thread with no tokio context.
#[test]
fn the_timer_fires_outside_a_runtime_context() {
    let rt = runtime();
    let host = host_with(&rt, session_scope(), Vec::new());
    let at = std::time::Instant::now() + Duration::from_millis(50);
    ratio::block_on(host.timer(at));
    assert!(std::time::Instant::now() >= at);
}

// ---- framing ----

/// The pinned `ratio-lang` source Cargo fetched: its git checkout of the commit in
/// `harnesses/RATIO_REV`, under Cargo's home (`$CARGO_HOME`, else `~/.cargo`).
fn ratio_source() -> PathBuf {
    let rev = std::fs::read_to_string(harnesses_dir().join("RATIO_REV")).expect("RATIO_REV");
    let short: String = rev.trim().chars().take(7).collect();
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".cargo"))
        })
        .expect("Cargo's home");
    let checkouts = home.join("git").join("checkouts");
    std::fs::read_dir(&checkouts)
        .expect("Cargo's git checkouts")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("ratio-"))
        .map(|e| e.path().join(&short))
        .find(|dir| dir.join("conformance/framing/vectors.jsonl").is_file())
        .unwrap_or_else(|| panic!("no checkout of Ratio {short} under {}", checkouts.display()))
}

/// Every vector of the kinds Imperium's helpers implement (`defuse`, `label`, `data`, `task`)
/// passes against them, and against Ratio's own; the test prints the kinds it skips.
#[test]
fn imperiums_framing_helpers_pass_ratios_vectors() {
    use imperium_api::framing::ratio as framing;
    let path = ratio_source().join("conformance/framing/vectors.jsonl");
    let text = std::fs::read_to_string(&path).expect("the pinned vectors");
    let mut ran: BTreeMap<String, usize> = BTreeMap::new();
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let v: serde_json::Value = serde_json::from_str(line).expect("a vector");
        let kind = v["kind"].as_str().unwrap_or_default().to_owned();
        let name = v["name"].as_str().unwrap_or_default();
        let s = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        let (ours, theirs) = match kind.as_str() {
            "defuse" => (
                framing::defuse(&s("text")),
                ratio::interp::prompt::framing::defuse(&s("text"), &s("own")),
            ),
            "label" => (
                framing::clean_label(&s("label")),
                ratio::interp::prompt::framing::clean_label(&s("label"), "data"),
            ),
            "data" => (
                framing::frame_data(&s("label"), &s("text")),
                ratio::interp::prompt::framing::frame_data(&s("label"), &s("text")),
            ),
            "task" => (
                framing::frame_task(&s("text")),
                ratio::interp::prompt::framing::frame_task(&s("text")),
            ),
            "render" => {
                // The system message: the `system` sections joined with blank lines.
                let systems: Vec<String> = v["sections"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s["system"].as_str().map(str::to_owned))
                    .collect();
                let refs: Vec<&str> = systems.iter().map(String::as_str).collect();
                let ours = framing::join_sections(&refs);
                let expect = v["expect"]["system"].as_str().unwrap_or_default();
                assert_eq!(ours, expect, "vector {name} (render, system join)");
                *ran.entry(kind).or_default() += 1;
                continue;
            }
            _ => {
                *skipped.entry(kind).or_default() += 1;
                continue;
            }
        };
        let expect = s("expect");
        assert_eq!(ours, expect, "vector {name} ({kind})");
        assert_eq!(theirs, expect, "Ratio's own helper, vector {name}");
        *ran.entry(kind).or_default() += 1;
    }
    println!("framing vectors run: {ran:?}; skipped (Ratio's renderer): {skipped:?}");
    for kind in ["defuse", "label", "data", "task", "render"] {
        assert!(
            ran.get(kind).is_some_and(|n| *n > 0),
            "no `{kind}` vector ran"
        );
    }
}

// ---- the store journal ----

const KEEPER: &str = r#"meta { name: "keeper", version: "0.1.0", description: "RatioHost test probe: package state and a session cache" }

state: { count: Int } = { count: 0 }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let s = state.update(|s| { count: s.count + 1 })
  let big = cached("big{s.count}", || text.join(["xxxxxxxxxx" for i in 0..60000], ""), scope: session)
  { text: "{s.count} {text.len(big)}", status: ReplyStatus.done }
}
"#;

/// Runs KEEPER's turn on `store` and journals the batch.
fn keep(rt: &tokio::runtime::Runtime, program: &Program, store: &mut AgentStore) -> String {
    let host = host_with(rt, session_scope(), Vec::new());
    let input = TurnInput {
        message: "again".to_owned(),
        index: 0,
        resumed: false,
    };
    let outcome = ratio::block_on(run_turn_with(
        &host,
        program,
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: Some(store.store()),
            tape: None,
        },
    ))
    .expect("the turn starts");
    store.commit().expect("journalled");
    outcome.reply.expect("replies").text
}

fn sorted(mut lines: Vec<String>) -> Vec<String> {
    lines.sort();
    lines
}

/// A journal holding these batches and head.
fn journal_of(batches: &[Batch], head: Option<&Head>) -> Arc<MemoryJournal> {
    let journal = Arc::new(MemoryJournal::default());
    for b in batches {
        journal.append(b).unwrap();
    }
    if let Some(head) = head {
        journal.set_head("root", head).unwrap();
    }
    journal
}

/// Two turns that write state and a cached entry the 1 MiB cap forces out: both batches are
/// journalled, the second with the `evict` record; a resumed store equals the original's
/// snapshot; and a journal that does not match its head restores nothing.
#[test]
fn the_store_journal_restores_what_it_held_and_nothing_once_tampered() {
    let rt = runtime();
    let program = probe("keeper", KEEPER);
    let keys = Keys::derive(&[7; 32]);
    let journal = Arc::new(MemoryJournal::default());
    let (mut store, notice) =
        AgentStore::open(&keys, journal.clone() as Arc<dyn StoreJournal>, "root").unwrap();
    assert_eq!(notice, None, "a fresh store");
    assert_eq!(keep(&rt, &program, &mut store), "1 600000");
    assert_eq!(keep(&rt, &program, &mut store), "2 600000");
    let batches = journal.lines().clone();
    assert_eq!(batches.len(), 2);
    assert_eq!((batches[0].epoch, batches[1].epoch), (1, 2));
    assert!(
        batches[1]
            .records
            .iter()
            .any(|r| r.contains(r#""ratio":"evict""#)),
        "the second batch evicts the first entry: {:?}",
        batches[1]
            .records
            .iter()
            .map(|r| &r[..r.len().min(80)])
            .collect::<Vec<_>>()
    );
    let head = journal.head("root").expect("a head");
    assert_eq!(head.epoch, 2);
    let original = sorted(store.store().snapshot());

    // Resumed from the journal: the same store.
    let (resumed, notice) =
        AgentStore::open(&keys, journal_of(&batches, Some(&head)), "root").unwrap();
    assert_eq!(notice, None);
    assert_eq!(sorted(resumed.store().snapshot()), original);

    // A crash between the journal write and the head update: one batch past the head.
    let behind = Head {
        chain: head.chain.clone(),
        epoch: 1,
        mac: batches[0].mac.clone(),
    };
    let crashed = journal_of(&batches, Some(&behind));
    let (resumed, notice) =
        AgentStore::open(&keys, crashed.clone() as Arc<dyn StoreJournal>, "root").unwrap();
    assert_eq!(notice, None);
    assert_eq!(sorted(resumed.store().snapshot()), original);
    assert_eq!(
        crashed.head("root").map(|h| h.epoch),
        Some(2),
        "the head advanced"
    );

    // Every other mismatch restores nothing.
    let mut replaced = batches.clone();
    replaced[1].records.pop();
    let cases: Vec<(&str, Vec<Batch>, Option<Head>)> = vec![
        (
            "a dropped batch",
            vec![batches[1].clone()],
            Some(head.clone()),
        ),
        (
            "reordered batches",
            vec![batches[1].clone(), batches[0].clone()],
            Some(head.clone()),
        ),
        ("a replaced batch", replaced, Some(head.clone())),
        (
            "a journal truncated to its first batch",
            vec![batches[0].clone()],
            Some(head.clone()),
        ),
        ("the head deleted", batches.clone(), None),
    ];
    for (case, kept, head) in cases {
        let (resumed, notice) =
            AgentStore::open(&keys, journal_of(&kept, head.as_ref()), "root").unwrap();
        assert_eq!(notice.as_deref(), Some(DISCARDED), "{case}");
        assert!(resumed.store().snapshot().is_empty(), "{case}");
    }
    // Another session's key verifies nothing.
    let (_, notice) = AgentStore::open(
        &Keys::derive(&[8; 32]),
        journal_of(&batches, Some(&head)),
        "root",
    )
    .unwrap();
    assert_eq!(notice.as_deref(), Some(DISCARDED));
}

// ---- token counts and tapes (Ratio v0.7.0, HOST_API 5) ----

/// A model endpoint with a tokenizer that counts words.
struct Counting;

impl std::fmt::Debug for Counting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Counting")
    }
}

impl ChatClient for Counting {
    fn stream<'a>(
        &'a self,
        _request: ChatRequest<'a>,
        _on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async { Ok(Completion::default()) })
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        Some(self)
    }
}

impl Tokenizer for Counting {
    fn server(&self) -> &str {
        "counting"
    }

    fn count_tokens<'a>(&'a self, text: &'a str) -> TokenFuture<'a, u64> {
        Box::pin(async move { Ok(text.split_whitespace().count() as u64) })
    }

    fn template_tokens<'a>(
        &'a self,
        _messages: &'a serde_json::Value,
        _tools: &'a [serde_json::Value],
    ) -> TokenFuture<'a, u64> {
        Box::pin(async { Ok(0) })
    }

    fn context_window(&self) -> TokenFuture<'_, Option<u64>> {
        Box::pin(async { Ok(None) })
    }
}

fn counted(rt: &tokio::runtime::Runtime, model: &str, what: Countable) -> ratio::host::TokenCount {
    let scope = session_scope();
    let host = host_with(
        rt,
        scope.clone(),
        vec![
            entry("probe", Arc::new(Counting), Location::Local, local_card()),
            entry("other", Arc::new(Counting), Location::Local, local_card()),
        ],
    );
    ratio::block_on(host.count_tokens(root_frame(&scope), None, ModelRef(Arc::from(model)), what))
        .expect("a count")
}

fn text(t: &str) -> Countable {
    Countable::Text(ratio::host::Labelled::new(t.to_owned(), Labels::NONE))
}

#[test]
fn text_for_the_frames_own_model_is_counted_exactly() {
    let rt = runtime();
    let count = counted(&rt, "probe", text("one two three"));
    assert_eq!((count.tokens, count.method), (3, CountMethod::Exact));
}

#[test]
fn a_rendered_request_is_only_ever_estimated() {
    let rt = runtime();
    let rendered = Countable::Rendered(Arc::new(Rendered {
        system: vec![Part {
            section: "system",
            text: "one two three".to_owned(),
            trusted: true,
            labels: Labels::NONE,
        }],
        messages: Vec::new(),
    }));
    let count = counted(&rt, "probe", rendered);
    assert_eq!(count.method, CountMethod::Estimated);
}

#[test]
fn a_count_for_another_model_is_only_an_estimate() {
    let rt = runtime();
    let count = counted(&rt, "other", text("one two three"));
    assert_eq!(count.method, CountMethod::Estimated);
    let unknown = counted(&rt, "nobody", text("one two three"));
    assert_eq!(unknown.method, CountMethod::Estimated);
}

/// Ratio v0.7.0 reads tape versions 8 and 9 only: a version 3 tape is refused, with the versions named.
#[test]
fn a_tape_of_an_older_version_is_refused() {
    let rt = runtime();
    let host = host_with(
        &rt,
        session_scope(),
        vec![entry(
            "probe",
            Arc::new(Counting),
            Location::Local,
            local_card(),
        )],
    );
    let input = TurnInput {
        message: "Is it on?".to_owned(),
        index: 0,
        resumed: false,
    };
    let old = r#"{"tape":3,"ratio":"0.5.2","ir":2,"mode":"default","headless":true}"#;
    let refused = ratio::block_on(run_turn_with(
        &host,
        &probe("probe", PROBE),
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: None,
            tape: Some(TapeMode::Replay {
                tape: old.to_owned(),
                key: Keys::derive(&[7; 32]).tape(),
            }),
        },
    ))
    .expect_err("the old tape is refused");
    assert!(refused.contains("the tape was refused"), "{refused}");
    assert!(refused.contains("reads versions [8, 9]"), "{refused}");
}

/// RatioHost stage 4: a labelled value the host shows (an event's argument) leaves it only as
/// `[secret: <digest>]` under the session's `k_redact`, the same digest for the same value
/// and another under another session's key; an unlabelled one is shown as it is.
#[test]
fn a_labelled_event_argument_is_shown_by_its_k_redact_digest() {
    let rt = runtime();
    let shown = |key: [u8; 32]| {
        let mut config = HostConfig::new(rt.handle().clone(), Scope::session());
        config.redact_key = Some(key);
        let host = RatioHost::new(config);
        let secret = Value::text("hunter2").with_labels(Labels::source(0));
        let event = ratio::host::RatioEvent {
            builtin: Arc::from("log.info"),
            key: effect(&CancelToken::new()).key,
            args: vec![
                (Arc::from("plain"), Value::text("visible")),
                (Arc::from("pw"), secret),
            ],
            secret: true,
        };
        host.emit(&root_frame(&Scope::session()), event)
            .expect("a log takes a labelled value, redacted");
        host.events().join("\n")
    };
    let key = Keys::derive(&[3; 32]).redact();
    let first = shown(key);
    assert!(!first.contains("hunter2"), "{first}");
    assert!(first.contains("plain=visible"), "{first}");
    let digest = imperium_engine::ratio::redacted(&key, "hunter2");
    assert!(digest.starts_with("[secret: ") && digest.len() == "[secret: ]".len() + 64);
    assert!(first.contains(&format!("pw={digest}")), "{first}");
    assert_eq!(shown(key), first, "the same value, the same digest");
    let other = shown(Keys::derive(&[4; 32]).redact());
    assert_ne!(other, first, "another session's key, another digest");
}

// ---- dispatch ----

/// Dispatch reads the frame's `CallScope` from Imperium's own record: a frame forged wider than
/// what was opened (its tool set widened to every tool) is refused at dispatch as at
/// `open_frame`; and a labelled argument is refused at a sink from the value itself, with the
/// per-call flag unset (Ratio's guard bypassed).
#[test]
fn dispatch_refuses_a_forged_frame_and_a_labelled_argument_without_the_guard() {
    let rt = runtime();
    let mut scope = session_scope();
    scope.tools = ratio::frame::ToolSet::of(ratio::frame::ToolPat::parse("read_file"));
    let mut config = HostConfig::new(rt.handle().clone(), scope.clone());
    config.dispatcher = Some(Arc::new(FixtureTools));
    let host = RatioHost::new(config);
    let mut forged = scope.clone();
    forged.tools = ratio::frame::ToolSet::all();
    let frame = root_frame(&forged);
    let cancel = CancelToken::new();
    let refused = ratio::block_on(Arc::clone(&host).call_tool(
        frame.clone(),
        effect(&cancel),
        call("write_file", "tools.call_tool"),
    ));
    assert!(
        matches!(
            refused,
            Err(HostError::Denied {
                by: DeniedBy::Attenuation,
                ..
            })
        ),
        "{refused:?}"
    );
    let ran = ratio::block_on(Arc::clone(&host).call_tool(
        frame.clone(),
        effect(&cancel),
        call("read_file", "tools.call_tool"),
    ));
    assert!(ran.is_ok(), "a call within the record runs: {ran:?}");

    let mut labelled = call("read_file", "tools.call_tool");
    labelled.args = vec![(
        Arc::from("arguments"),
        Value::text("{}").with_labels(Labels::source(0)),
    )];
    assert!(
        !labelled.secret,
        "the flag is unset: the guard was bypassed"
    );
    let refused = ratio::block_on(Arc::clone(&host).call_tool(frame, effect(&cancel), labelled));
    assert!(
        matches!(
            refused,
            Err(HostError::Denied {
                by: DeniedBy::Secrecy,
                ..
            })
        ),
        "{refused:?}"
    );
}

/// A model's calls on a conversation (`tools.dispatch`, `tools.dispatch_all`, `tools.refuse`)
/// answer only calls pending on it: one the conversation does not hold is `Invalid`, and
/// nothing runs.
#[test]
fn dispatch_answers_only_calls_pending_on_the_conversation() {
    let rt = runtime();
    let scope = session_scope();
    let mut config = HostConfig::new(rt.handle().clone(), scope.clone());
    config.dispatcher = Some(Arc::new(FixtureTools));
    let host = RatioHost::new(config);
    let cancel = CancelToken::new();
    let tool_call = || {
        Value::record(vec![
            ("id", Value::text("c1")),
            ("name", Value::text("read_file")),
            ("arguments", Value::none()),
        ])
        .unwrap()
    };
    for (builtin, name, value) in [
        ("tools.dispatch", "call", tool_call()),
        (
            "tools.dispatch_all",
            "calls",
            Value::list(vec![tool_call()]).unwrap(),
        ),
    ] {
        let mut invocation = call("dispatch", builtin);
        invocation.args = vec![(Arc::from("conv"), Value::int(1)), (Arc::from(name), value)];
        let r = ratio::block_on(Arc::clone(&host).call_tool(
            root_frame(&scope),
            effect(&cancel),
            invocation,
        ));
        assert!(
            matches!(r, Err(HostError::Invalid { .. })),
            "{builtin}: {r:?}"
        );
    }
    let r = ratio::block_on(Arc::clone(&host).operate(
        root_frame(&scope),
        effect(&cancel),
        op(
            "tools.refuse",
            vec![
                ("conv", Value::int(1)),
                ("call", tool_call()),
                ("reason", Value::text("no")),
            ],
        ),
    ));
    assert!(matches!(r, Err(HostError::Invalid { .. })), "{r:?}");
}
