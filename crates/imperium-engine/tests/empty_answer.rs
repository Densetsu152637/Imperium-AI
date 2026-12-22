//! A model answer with neither text nor a tool call (reasoning only, or nothing), in the native
//! loop and under a Ratio harness: it is asked for once more, a second one is reported to the
//! user, and the session goes on, after a restart too. The fake server refuses an empty
//! assistant message, as llama.cpp does.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, Program, compile};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

const SECRET: &str = "the zanzibar chain of thought";

/// What the model answers, one per request.
#[derive(Clone, Copy)]
enum Answer {
    /// Reasoning only.
    Empty,
    Text(&'static str),
    /// A call that reads `a.txt`.
    Read,
}

type Requests = Arc<Mutex<Vec<Vec<Value>>>>;

fn holds_an_empty_answer(messages: &[Value]) -> bool {
    messages.iter().any(|m| {
        m["role"] == "assistant"
            && m["content"]
                .as_str()
                .is_none_or(|text| text.trim().is_empty())
            && !m["tool_calls"].is_array()
    })
}

async fn model(script: Vec<Answer>) -> (String, Requests) {
    let script = Arc::new(Mutex::new(VecDeque::from(script)));
    let requests = Requests::default();
    let seen = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let script = Arc::clone(&script);
            let seen = Arc::clone(&seen);
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let refused = holds_an_empty_answer(&messages);
                seen.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(messages);
                if refused {
                    return (
                        StatusCode::BAD_REQUEST,
                        "Assistant message must contain either 'content' or 'tool_calls'!",
                    )
                        .into_response();
                }
                let answer = script
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pop_front()
                    .unwrap_or(Answer::Text("unscripted"));
                let delta = match answer {
                    Answer::Empty => json!({"reasoning_content": SECRET}),
                    Answer::Text(text) => json!({"content": text}),
                    Answer::Read => json!({"tool_calls": [{"index": 0, "id": "c1",
                        "type": "function", "function": {"name": "read_file",
                        "arguments": "{\"path\":\"a.txt\"}"}}]}),
                };
                let chunk = json!({"choices": [{"delta": delta}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, requests)
}

/// The model is called on the main conversation and its calls dispatched, until it answers with
/// no call.
fn model_loop() -> Program {
    let source = r#"meta { name: "empty_probe", version: "0.1.0", description: "empty answers" }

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
        ratio::PackageName::parse("empty_probe").expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.as_bytes().to_vec());
    match compile(&reg, "user:empty_probe") {
        Ok(program) => program,
        Err(e) => panic!("the loop does not compile: {e:?}"),
    }
}

fn start(url: &str, dir: &Path, ratio: bool, resume: bool) -> Session {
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
    let config = SessionConfig {
        id: "s".into(),
        workspace: Workspace::new(dir).unwrap(),
        model: Some(ResolvedModel {
            spec: "fake:m".into(),
            endpoint: Endpoint {
                base_url: url.into(),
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
        resume,
        resume_policy: imperium_engine::default_resume_policy(),
        instructions: None,
        personality: None,
        max_steps: 0,
        loop_guard: Default::default(),
        background: None,
        checkpoints: None,
        budget_gate: None,
        auto_compact: false,
        auto_compact_at: None,
        attended: true,
        attachments: Default::default(),
        auto_permissions: Default::default(),
        harness: Default::default(),
        keep_agent_state: true,
        effort: Default::default(),
        knowledge: Default::default(),
        journal_path: dir.join(".sessions/s.jsonl"),
    };
    Session::spawn_with(config, options).unwrap()
}

/// The events of one turn, which must complete.
async fn turn(session: &Session, text: &str) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap()
            .event;
        if let SessionEvent::TurnFailed { message } = &event {
            panic!("turn failed: {message}");
        }
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        seen.push(event);
        if done {
            return seen;
        }
    }
}

fn told_of_no_answer(events: &[SessionEvent]) -> bool {
    events.iter().any(
        |event| matches!(event, SessionEvent::Notice { message } if message.contains("no answer")),
    )
}

fn sent(requests: &Requests) -> Vec<Vec<Value>> {
    requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

async fn two_empty_answers_are_reported_and_the_session_goes_on(ratio: bool) {
    let (url, requests) = model(vec![Answer::Empty, Answer::Empty, Answer::Text("hello")]).await;
    let dir = tempfile::tempdir().unwrap();

    let first = start(&url, dir.path(), ratio, false);
    let events = turn(&first, "first").await;
    assert!(told_of_no_answer(&events), "{events:?}");
    assert_eq!(sent(&requests).len(), 2, "asked once more, and no more");
    drop(first);
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The stored conversation holds the empty answer.
    let resumed = start(&url, dir.path(), ratio, true);
    let events = turn(&resumed, "second").await;
    assert!(!told_of_no_answer(&events), "{events:?}");
    let requests = sent(&requests);
    assert_eq!(requests.len(), 3);
    assert!(!holds_an_empty_answer(&requests[2]));
    let roles: Vec<&str> = requests[2]
        .iter()
        .filter_map(|m| m["role"].as_str())
        .collect();
    assert_eq!(roles, ["system", "user", "assistant", "user"]);
    assert!(!requests[2].iter().any(|m| m.to_string().contains(SECRET)));
}

#[tokio::test]
async fn native_two_empty_answers() {
    two_empty_answers_are_reported_and_the_session_goes_on(false).await;
}

#[tokio::test]
async fn ratio_two_empty_answers() {
    two_empty_answers_are_reported_and_the_session_goes_on(true).await;
}

async fn an_empty_answer_after_a_tool_result_is_asked_for_again(ratio: bool) {
    let (url, requests) = model(vec![Answer::Read, Answer::Empty, Answer::Text("done")]).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "seven\n").unwrap();

    let session = start(&url, dir.path(), ratio, false);
    let events = turn(&session, "read it").await;
    assert!(!told_of_no_answer(&events), "{events:?}");
    assert!(events.iter().any(|event| matches!(event,
        SessionEvent::TextDelta { text, .. } if text == "done")));
    let requests = sent(&requests);
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1], requests[2], "the same request, sent again");
    let results = requests[2].iter().filter(|m| m["role"] == "tool").count();
    assert_eq!(results, 1, "the tool ran once");
}

#[tokio::test]
async fn native_empty_answer_after_a_tool_result() {
    an_empty_answer_after_a_tool_result_is_asked_for_again(false).await;
}

#[tokio::test]
async fn ratio_empty_answer_after_a_tool_result() {
    an_empty_answer_after_a_tool_result_is_asked_for_again(true).await;
}
