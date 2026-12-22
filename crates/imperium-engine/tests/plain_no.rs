//! After the user's plain No, no other call of the same turn starts, even where the session's mode
//! would run it unasked: not the parallel calls a Ratio harness has queued, and not the next call
//! of a running `run_script` program. A No with a comment lets the turn go on.
//!
//! Every session here runs in `full` mode with one ask rule, for [`ASKED`]: that write asks, and
//! every other write runs without a question.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{PermissionMode, PermissionRule, RuleAction};
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, compile};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_script::{Call, FakeAnswer, FakeRunner, FakeStep, MontyObject, ScriptRunner};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

/// The one file whose write asks.
const ASKED: &str = "asked.txt";

/// The files whose writes run unasked.
const UNASKED: [&str; 7] = [
    "b1.txt", "b2.txt", "b3.txt", "b4.txt", "b5.txt", "b6.txt", "b7.txt",
];

/// A profile that writes [`ASKED`] and every file of [`UNASKED`] at the same time. The settled
/// form goes on past a call that was denied.
const PARALLEL_WRITES: &str = r#"meta { name: "writes", version: "0.1.0", description: "plain No test: parallel writes" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let settled = par_map_settled(
    ["asked.txt", "b1.txt", "b2.txt", "b3.txt", "b4.txt", "b5.txt", "b6.txt", "b7.txt"],
    |name: Str| tools.call_tool("write_file", json.encode({ path: name, content: "x" })),
    limit: 8
  )
  { text: "{list.len(settled)} writes ended", status: ReplyStatus.done }
}
"#;

/// A model that calls `run_script` first and answers `done` after that, with the number of
/// requests it got.
async fn serve() -> (String, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_: axum::Json<Value>| {
            let first = count.fetch_add(1, Ordering::SeqCst) == 0;
            async move {
                let delta = if first {
                    json!({"tool_calls": [{"index": 0, "id": "call-0", "function": {
                        "name": "run_script",
                        "arguments": json!({"code": "print(1)"}).to_string()}}]})
                } else {
                    json!({"content": "done"})
                };
                let chunk = json!({"choices": [{"delta": delta}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, requests)
}

fn parallel_writes() -> Harness {
    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(
        Source::User,
        ratio::PackageName::parse("writes").expect("a package name"),
    );
    let main = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, main.clone());
    registry.add_file(&package, main, PARALLEL_WRITES.as_bytes().to_vec());
    Harness {
        program: compile(&registry, "user:writes")
            .unwrap_or_else(|error| panic!("the profile does not compile: {error:?}")),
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
        watch: None,
        keys: Keys::derive(&[7; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    }
}

/// A session in `project`, in `full` mode with the ask rule for [`ASKED`].
fn start(project: &Path, journal: &Path, url: String, options: SessionOptions) -> Session {
    let ask = SharedRules::new(vec![PermissionRule {
        tool: "write_file".into(),
        pattern: ASKED.into(),
        action: RuleAction::Ask,
    }]);
    let permissions = Permissions::new(SharedRules::default(), ask).with_mode(PermissionMode::Full);
    let workspace = Workspace::new(project)
        .unwrap()
        .with_permissions(permissions);
    Session::spawn_with(
        SessionConfig {
            id: "plain-no".into(),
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
            max_steps: 20,
            loop_guard: Default::default(),
            auto_compact: false,
            auto_compact_at: None,
            attended: true,
            attachments: Default::default(),
            auto_permissions: Default::default(),
            harness: HarnessSettings {
                dereference: HarnessMode::Off,
                state: HarnessMode::Off,
                hints: HarnessMode::Off,
                clarify: HarnessMode::Off,
                code_mode: HarnessMode::On,
                ..HarnessSettings::default()
            },
            background: None,
            checkpoints: None,
            budget_gate: None,
            keep_agent_state: true,
            effort: Default::default(),
            knowledge: Default::default(),
            journal_path: journal.join("s.jsonl"),
        },
        options,
    )
    .unwrap()
}

/// The root's events of one turn, split at its one permission request.
struct Turn {
    before: Vec<SessionEvent>,
    /// From the request on, the turn's last event included.
    after: Vec<SessionEvent>,
}

/// Runs one turn and answers its permission request with `answer`.
async fn run_turn(session: &Session, answer: PermissionDecision) -> Turn {
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut answer = Some(answer);
    let mut turn = Turn {
        before: Vec::new(),
        after: Vec::new(),
    };
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("an event within 60 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        let event = event.event;
        if let SessionEvent::PermissionRequested { request_id, .. } = &event {
            let decision = answer.take().expect("one request in the turn");
            // Time for the calls made together with this one to join the queue behind it.
            tokio::time::sleep(Duration::from_millis(300)).await;
            session.respond(*request_id, decision).unwrap();
        }
        let ended = matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        );
        if answer.is_some() {
            turn.before.push(event);
        } else {
            turn.after.push(event);
        }
        if ended {
            assert!(answer.is_none(), "nothing asked: {:?}", turn.before);
            return turn;
        }
    }
}

fn written(project: &Path) -> Vec<&'static str> {
    UNASKED
        .into_iter()
        .filter(|name| project.join(name).exists())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_no_drops_the_queued_parallel_calls_of_a_ratio_turn() {
    let (project, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (url, requests) = serve().await;
    let options = SessionOptions {
        ratio_harness: Some(Arc::new(parallel_writes())),
        ..SessionOptions::default()
    };
    let session = start(project.path(), journal.path(), url, options);
    let turn = run_turn(&session, PermissionDecision::Deny).await;

    let ran_before = turn
        .before
        .iter()
        .filter(|event| matches!(event, SessionEvent::ToolStarted { .. }))
        .count();
    assert!(
        ran_before < UNASKED.len(),
        "no call was left to drop: {:?}",
        turn.before
    );
    assert!(
        !turn
            .after
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolStarted { .. })),
        "a call started after the No: {:?}",
        turn.after
    );
    assert_eq!(written(project.path()).len(), ran_before);
    assert!(!project.path().join(ASKED).exists());
    let Some(SessionEvent::TurnFailed { message }) = turn.after.last() else {
        panic!("the turn went on: {:?}", turn.after);
    };
    assert!(message.contains("the turn stopped"), "{message}");
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_no_with_a_comment_lets_the_parallel_calls_of_a_ratio_turn_run() {
    let (project, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (url, _) = serve().await;
    let options = SessionOptions {
        ratio_harness: Some(Arc::new(parallel_writes())),
        ..SessionOptions::default()
    };
    let session = start(project.path(), journal.path(), url, options);
    let turn = run_turn(
        &session,
        PermissionDecision::deny_with("leave that one out"),
    )
    .await;

    assert_eq!(written(project.path()), UNASKED);
    assert!(!project.path().join(ASKED).exists());
    assert!(
        matches!(turn.after.last(), Some(SessionEvent::TurnCompleted { .. })),
        "{:?}",
        turn.after
    );
}

/// The program's call of `write_file` on `path`.
fn write(path: &str) -> FakeStep {
    FakeStep::Call(Call {
        function: "write_file".into(),
        args: Vec::new(),
        kwargs: vec![
            (MontyObject::string("path"), MontyObject::string(path)),
            (MontyObject::string("content"), MontyObject::string("x")),
        ],
    })
}

/// What became of a turn whose program writes [`ASKED`], catches the failure, prints, and writes
/// another file.
struct Program {
    project: tempfile::TempDir,
    runner: FakeRunner,
    turn: Turn,
    /// How often the model was called.
    requests: usize,
}

async fn run_program(answer: PermissionDecision) -> Program {
    let (project, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (url, requests) = serve().await;
    let runner = FakeRunner::new().script(vec![
        write(ASKED),
        FakeStep::Print("going on\n".into()),
        write(UNASKED[0]),
        write(UNASKED[1]),
    ]);
    let options = SessionOptions {
        script: Some(Arc::new(runner.clone()) as Arc<dyn ScriptRunner>),
        ..SessionOptions::default()
    };
    let session = start(project.path(), journal.path(), url, options);
    let turn = run_turn(&session, answer).await;
    Program {
        project,
        runner,
        turn,
        requests: requests.load(Ordering::SeqCst),
    }
}

/// What the program's own call ended with.
fn program_result(turn: &Turn) -> (bool, &str) {
    turn.after
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolFinished {
                call_id,
                ok,
                output,
                ..
            } if call_id == "call-0" => Some((*ok, output.as_str())),
            _ => None,
        })
        .expect("the program's result")
}

#[tokio::test]
async fn a_plain_no_ends_a_running_program_at_its_next_call() {
    let ran = run_program(PermissionDecision::Deny).await;

    assert!(written(ran.project.path()).is_empty());
    assert!(!ran.project.path().join(ASKED).exists());
    // The declined call was answered; the one after it was not, and the worker is gone.
    let answers = ran.runner.answers();
    assert!(
        matches!(answers.as_slice(), [FakeAnswer::Error(_)]),
        "{answers:?}"
    );
    assert_eq!(ran.runner.live(), 0);
    let (ok, output) = program_result(&ran.turn);
    assert!(!ok, "{output}");
    assert!(output.contains("going on"), "{output}");
    assert!(output.contains("ended at its next call"), "{output}");
    // The turn is over: the model is not told.
    assert_eq!(ran.requests, 1);
    assert!(matches!(
        ran.turn.after.last(),
        Some(SessionEvent::TurnCompleted { .. })
    ));
}

#[tokio::test]
async fn a_no_with_a_comment_lets_a_program_and_its_turn_go_on() {
    let ran = run_program(PermissionDecision::deny_with("not that one")).await;

    assert_eq!(written(ran.project.path()), &UNASKED[..2]);
    assert!(!ran.project.path().join(ASKED).exists());
    let answers = ran.runner.answers();
    assert!(
        matches!(
            answers.as_slice(),
            [
                FakeAnswer::Error(_),
                FakeAnswer::Value(_),
                FakeAnswer::Value(_)
            ]
        ),
        "{answers:?}"
    );
    let (ok, output) = program_result(&ran.turn);
    assert!(ok, "{output}");
    assert_eq!(ran.requests, 2);
}
