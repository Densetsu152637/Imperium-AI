//! The loop guard on a Ratio harness's turn (`agents.loop_detection`): the calls the harness
//! dispatches are watched as the native loop's are, a first detection tells the model, and a
//! second ends the turn with `stopped: loop detected`. Calls whose arguments are not JSON are
//! repaired before anything reads them, or answered with an error and watched all the same,
//! in this loop as in the native one.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{PermissionMode, PermissionRule, RuleAction};
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, Program, compile};
use imperium_engine::{LoopGuardConfig, ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// What the scripted model does at request `n` (from 0): a call of `(tool, arguments)`, or `None`
/// to answer `done`. Arguments given as a string are sent as they are, JSON or not.
type Script = dyn Fn(usize) -> Option<(&'static str, Value)> + Send + Sync;

async fn serve(script: Arc<Script>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&bodies);
    let count = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            let n = count.fetch_add(1, Ordering::SeqCst);
            let step = script(n);
            async move {
                lock(&seen).push(body);
                let reply = match step {
                    Some((name, arguments)) => {
                        let arguments = match arguments {
                            Value::String(raw) => raw,
                            other => other.to_string(),
                        };
                        stream(json!({"choices": [{"delta": {"tool_calls": [{
                        "index": 0, "id": format!("call-{n}"),
                        "function": {"name": name, "arguments": arguments}}]}}]}))
                    }
                    None => stream(json!({"choices": [{"delta": {"content": "done"}}]})),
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

/// `std:default`'s loop: the model is called on the main conversation with the agent's tools
/// offered and its calls dispatched, until it answers with no call.
fn model_loop() -> Program {
    let source = r#"meta { name: "loop_probe", version: "0.1.0", description: "loop guard test loop" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  loop {
    let reply = model.chat(conv)
    if list.is_empty(reply.tool_calls) {
      break { text: reply.text, status: ReplyStatus.done }
    }
    let results = tools.dispatch_all(conv, reply.tool_calls)
  }
}
"#;
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse("loop_probe").expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.as_bytes().to_vec());
    match compile(&reg, "user:loop_probe") {
        Ok(program) => program,
        Err(e) => panic!("the loop does not compile: {e:?}"),
    }
}

struct Seen {
    /// The turn's failure message, when it failed.
    failed: Option<String>,
    /// What the model was sent, request by request.
    bodies: Vec<Value>,
    /// The arguments of each call that started, as the session's events show them.
    started: Vec<String>,
    /// The user was asked to approve a call (which ends the turn here).
    asked: bool,
    /// The files under the project when the turn ended.
    files: Vec<PathBuf>,
}

impl Seen {
    /// The arguments of the first call and its result, as the model's next request holds them.
    fn first_call(&self) -> (String, String) {
        let messages = self.bodies[1]["messages"].as_array().unwrap();
        let call = messages
            .iter()
            .find(|m| m["tool_calls"].is_array())
            .unwrap();
        let result = messages.iter().find(|m| m["role"] == "tool").unwrap();
        let arguments = &call["tool_calls"][0]["function"]["arguments"];
        (
            arguments.as_str().unwrap().to_owned(),
            result["content"].as_str().unwrap().to_owned(),
        )
    }

    /// The first request that carried the loop notice.
    fn nudged_at(&self) -> Option<usize> {
        self.bodies
            .iter()
            .position(|body| body.to_string().contains("Loop guard:"))
    }
}

async fn run(script: Arc<Script>, loop_guard: LoopGuardConfig) -> Seen {
    run_in(script, loop_guard, true, Vec::new()).await
}

/// A file whose path holds a backslash that starts no JSON escape.
const SPACED: &str = r"docs\Git Notes.txt";

/// One turn, under the harness loop (`ratio`) or the native one, with the user's `deny` rules, in
/// a project that holds [`SPACED`].
async fn run_in(
    script: Arc<Script>,
    loop_guard: LoopGuardConfig,
    ratio: bool,
    deny: Vec<PermissionRule>,
) -> Seen {
    run_as(script, loop_guard, ratio, deny, PermissionMode::Full).await
}

/// [`run_in`] in permission mode `mode`.
async fn run_as(
    script: Arc<Script>,
    loop_guard: LoopGuardConfig,
    ratio: bool,
    deny: Vec<PermissionRule>,
    mode: PermissionMode,
) -> Seen {
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    let root = PathBuf::from(imperium_tools::plain_path(
        &dir.path().canonicalize().unwrap(),
    ));
    std::fs::create_dir_all(root.join(".git")).unwrap();
    // One file name on Unix, a file in a folder on Windows.
    let file = root.join(SPACED);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "spaced out\n").unwrap();
    let (url, bodies) = serve(script).await;
    let permissions =
        Permissions::new(SharedRules::new(deny), SharedRules::default()).with_mode(mode);
    let workspace = Workspace::new(&root).unwrap().with_permissions(permissions);
    let options = SessionOptions {
        ratio_harness: ratio.then(|| {
            Arc::new(Harness {
                program: model_loop(),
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
                    structured: ::ratio::host::Structured::None,
                    logprobs: false,
                    thinking_cap: false,
                },
                watch: None,
                keys: Keys::derive(&[7; 32]),
                journal: Arc::new(MemoryJournal::default()),
                tape: None,
                store: Arc::default(),
                limits: ::ratio::Limits::default(),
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
            max_steps: 0,
            loop_guard,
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
    let (mut failed, mut started, mut asked) = (None, Vec::new(), false);
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("an event within 60 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        match event.event {
            SessionEvent::TurnFailed { message } => {
                failed = Some(message);
                break;
            }
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::ToolStarted { arguments, .. } => started.extend(arguments),
            SessionEvent::PermissionRequested { .. } => {
                asked = true;
                break;
            }
            _ => {}
        }
    }
    let bodies = lock(&bodies).clone();
    session.stop();
    Seen {
        failed,
        bodies,
        started,
        asked,
        files: files_under(&root),
    }
}

/// A model that goes round `period` distinct read-only calls, `rounds` calls in all, then
/// answers.
fn cycle(period: usize, calls: usize) -> Arc<Script> {
    Arc::new(move |n| {
        (n < calls).then(|| ("read_file", json!({"path": format!("f{}.txt", n % period)})))
    })
}

const STOPPED: &str = "stopped: loop detected";

async fn nudged_then_stopped(period: usize) {
    let seen = run(cycle(period, 1000), LoopGuardConfig::default()).await;
    let failed = seen.failed.clone().unwrap_or_default();
    assert!(
        failed.starts_with(STOPPED),
        "period {period}: {failed:?} after {} model calls, nudged at {:?}",
        seen.bodies.len(),
        seen.nudged_at()
    );
    // Three rounds of the cycle tell the model before its next call; three more end the turn.
    assert_eq!(seen.nudged_at(), Some(3 * period), "period {period}");
    assert!(
        seen.bodies.len() <= 6 * period + 1,
        "{} model calls",
        seen.bodies.len()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn identical_read_only_calls_nudge_then_end_the_turn() {
    nudged_then_stopped(1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_two_call_cycle_nudges_then_ends_the_turn() {
    nudged_then_stopped(2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn five_and_seven_call_cycles_are_detected() {
    nudged_then_stopped(5).await;
    nudged_then_stopped(7).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_detection_never_nudges_or_stops() {
    for period in [1, 2, 5] {
        let seen = run(cycle(period, 60), LoopGuardConfig::off()).await;
        assert_eq!(seen.failed, None);
        assert_eq!(seen.nudged_at(), None);
        assert_eq!(seen.bodies.len(), 61);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn polling_never_trips_the_guard() {
    let script: Arc<Script> =
        Arc::new(|n| (n < 40).then(|| ("command_output", json!({"command_id": "none"}))));
    let seen = run(script, LoopGuardConfig::default()).await;
    assert_eq!(seen.failed, None);
    assert_eq!(seen.nudged_at(), None);
    assert_eq!(seen.bodies.len(), 41);
}

/// A model that makes one call of `read_file` with `arguments` as they are, then answers.
fn once(arguments: &str) -> Arc<Script> {
    let arguments = arguments.to_owned();
    Arc::new(move |n| (n == 0).then(|| ("read_file", Value::String(arguments.clone()))))
}

/// `read_file` of [`SPACED`] in each way that needs a repair to be JSON.
fn repairable() -> [(&'static str, String); 3] {
    let escaped = SPACED.replace('\\', r"\\");
    [
        ("backslashes", format!(r#"{{"path": "{SPACED}"}}"#)),
        (
            "fence",
            format!("```json\n{{\"path\": \"{escaped}\"}}\n```"),
        ),
        ("trailing comma", format!(r#"{{"path": "{escaped}",}}"#)),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repairable_arguments_run_the_tool_under_both_loops() {
    for ratio in [true, false] {
        for (what, raw) in repairable() {
            let seen = run_in(once(&raw), LoopGuardConfig::default(), ratio, Vec::new()).await;
            assert_eq!(seen.failed, None, "{what}, ratio {ratio}");
            let (arguments, result) = seen.first_call();
            assert!(
                result.contains("spaced out"),
                "{what}, ratio {ratio}: {result}"
            );
            // The conversation holds the repaired text, and the call that ran had the same.
            let value: Value = serde_json::from_str(&arguments).unwrap();
            assert_eq!(value["path"], SPACED, "{what}, ratio {ratio}");
            assert_eq!(seen.started, [arguments], "{what}, ratio {ratio}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deny_rule_reads_the_repaired_arguments_under_both_loops() {
    for ratio in [true, false] {
        for (what, raw) in repairable() {
            let deny = PermissionRule {
                tool: "read_file".into(),
                pattern: "**/*Git Notes.txt".into(),
                action: RuleAction::Deny,
            };
            let seen = run_in(once(&raw), LoopGuardConfig::default(), ratio, vec![deny]).await;
            assert_eq!(seen.failed, None, "{what}, ratio {ratio}");
            let (_, result) = seen.first_call();
            assert!(
                !result.contains("spaced out") && result.contains("rule"),
                "{what}, ratio {ratio}: {result}"
            );
            assert!(seen.started.is_empty(), "{what}, ratio {ratio}");
        }
    }
}

/// Every file under `dir`.
fn files_under(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_under(&path));
        } else {
            files.push(path);
        }
    }
    files
}

const BROKEN: &str = "{path: a.txt";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreadable_call_is_answered_with_an_error_and_the_turn_goes_on() {
    for ratio in [true, false] {
        let seen = run_in(once(BROKEN), LoopGuardConfig::default(), ratio, Vec::new()).await;
        assert_eq!(seen.failed, None, "ratio {ratio}");
        assert_eq!(seen.bodies.len(), 2, "ratio {ratio}");
        let (arguments, result) = seen.first_call();
        assert!(result.starts_with("error"), "ratio {ratio}: {result}");
        assert!(arguments.contains(BROKEN), "ratio {ratio}: {arguments}");
        assert!(seen.started.is_empty(), "ratio {ratio}");
        if ratio {
            assert!(result.contains("not valid JSON"), "{result}");
        }
    }
}

/// Whatever the tool: a waiting one is not watched when it runs, and calls that change things
/// count as progress when they do, but none of these runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_unreadable_calls_are_ended_by_the_guard_under_both_loops() {
    for ratio in [true, false] {
        for tools in [
            &["read_file"][..],
            &["command_output"][..],
            &["write_file", "run_command"][..],
        ] {
            // Never the same text twice.
            let script: Arc<Script> = Arc::new(move |n| {
                (n < 1000).then(|| {
                    let arguments = Value::String(format!("{BROKEN}{n}"));
                    (tools[n % tools.len()], arguments)
                })
            });
            let seen = run_in(script, LoopGuardConfig::default(), ratio, Vec::new()).await;
            let failed = seen.failed.clone().unwrap_or_default();
            assert!(
                failed.starts_with(STOPPED),
                "{tools:?}, ratio {ratio}: {failed:?}"
            );
            assert_eq!(seen.nudged_at(), Some(3 * tools.len()), "{tools:?}");
            assert!(seen.bodies.len() <= 6 * tools.len() + 1, "{tools:?}");
            assert!(seen.started.is_empty(), "{tools:?}, ratio {ratio}");
        }
    }
}

/// Commands and paths in which a single backslash made a control character: in valid JSON, after
/// a bare drive, and in arguments that are JSON only once the backslashes are read as themselves.
fn split_text() -> Vec<(&'static str, String)> {
    let mut calls = Vec::new();
    for escape in ["n", "t", "r", "b", "f"] {
        for path in [
            format!(r"D:\\Git\{escape}ew"),
            format!(r"D:\{escape}ew"),
            format!(r"D:\Git\{escape}ew"),
        ] {
            for command in [
                format!("echo ran> ran.txt && echo {path}"),
                format!("echo {path} > ran.txt"),
            ] {
                let foreground = format!(r#"{{"command": "{command}"}}"#);
                let background = format!(r#"{{"command": "{command}", "background": true}}"#);
                calls.push(("run_command", foreground));
                calls.push(("run_command", background));
            }
            let edit = r#""old_string": "spaced", "new_string": "ran""#;
            calls.push((
                "write_file",
                format!(r#"{{"path": "{path}", "content": "ran"}}"#),
            ));
            calls.push(("edit_file", format!(r#"{{"path": "{path}", {edit}}}"#)));
            calls.push(("read_file", format!(r#"{{"path": "{path}"}}"#)));
        }
        // A relative path too.
        calls.push((
            "write_file",
            format!(r#"{{"path": "docs\{escape}ew.txt", "content": "ran"}}"#),
        ));
    }
    calls
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_or_path_split_by_a_control_character_runs_nothing_and_asks_nobody() {
    for ratio in [true, false] {
        for mode in [PermissionMode::Full, PermissionMode::Default] {
            // One turn makes every call, and answers after the last.
            let calls = split_text();
            let count = calls.len();
            let script: Arc<Script> = Arc::new(move |n| {
                let (tool, arguments) = calls.get(n)?;
                Some((*tool, Value::String(arguments.clone())))
            });
            let seen = run_as(script, LoopGuardConfig::off(), ratio, Vec::new(), mode).await;
            assert!(!seen.asked, "ratio {ratio}, {mode:?}");
            assert_eq!(seen.failed, None, "ratio {ratio}, {mode:?}");
            assert_eq!(seen.started, Vec::<String>::new(), "ratio {ratio}");
            assert_eq!(seen.files.len(), 1, "ratio {ratio}: {:?}", seen.files);
            let last = seen.bodies.last().unwrap()["messages"].clone();
            let results: Vec<&str> = last
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "tool")
                .map(|m| m["content"].as_str().unwrap())
                .collect();
            assert_eq!(results.len(), count, "ratio {ratio}");
            for result in results {
                assert!(result.starts_with("error"), "ratio {ratio}: {result}");
                assert!(
                    result.contains("written twice") || result.contains("not valid JSON"),
                    "ratio {ratio}: {result}"
                );
            }
        }
    }
}

/// `cmd` would stop at the first line, so it gets one; `sh` runs the script.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_of_several_lines_runs_only_where_the_shell_runs_all_of_it() {
    for ratio in [true, false] {
        let script: Arc<Script> = Arc::new(|n| {
            let command = "echo one> one.txt\necho two> two.txt\n";
            (n == 0).then(|| ("run_command", json!({ "command": command })))
        });
        let seen = run_in(script, LoopGuardConfig::default(), ratio, Vec::new()).await;
        assert_eq!(seen.failed, None, "ratio {ratio}");
        let made = seen.files.len() - 1;
        assert_eq!(made, if cfg!(windows) { 0 } else { 2 }, "ratio {ratio}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_commands_that_differ_each_time_are_ended_by_the_guard() {
    for ratio in [true, false] {
        let script: Arc<Script> = Arc::new(|n| {
            let arguments = json!({ "command": format!("echo D:\\Git\new{n}") });
            (n < 1000).then_some(("run_command", arguments))
        });
        let seen = run_in(script, LoopGuardConfig::default(), ratio, Vec::new()).await;
        let failed = seen.failed.clone().unwrap_or_default();
        assert!(failed.starts_with(STOPPED), "ratio {ratio}: {failed:?}");
        assert_eq!(seen.nudged_at(), Some(3), "ratio {ratio}");
        assert!(seen.bodies.len() <= 7, "ratio {ratio}");
        assert!(seen.started.is_empty(), "ratio {ratio}");
    }
}
