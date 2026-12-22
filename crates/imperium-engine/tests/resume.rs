//! A session continues after a restart: clients see its earlier transcript, the model sees the
//! earlier conversation, and a turn the restart cut off is reported as failed.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, SessionEvent, SessionStatus};
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// Answers every call and records how many messages it was sent.
async fn model(seen: Arc<Mutex<Vec<usize>>>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                seen.lock()
                    .unwrap()
                    .push(body["messages"].as_array().map_or(0, Vec::len));
                let chunk = json!({"choices":[{"delta":{"content":"noted"}}]});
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
    url
}

fn start(url: &str, dir: &std::path::Path, resume: bool) -> Session {
    Session::spawn(SessionConfig {
        id: "s".into(),
        workspace: Workspace::new(dir).unwrap(),
        model: Some(ResolvedModel {
            spec: "fake:model".into(),
            endpoint: Endpoint {
                base_url: url.into(),
                api_key: None,
            },
            model: "model".into(),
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
        max_steps: 3,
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
    })
    .unwrap()
}

async fn finish_turn(session: &Session, text: &str) {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        if matches!(event, SessionEvent::TurnCompleted { .. }) {
            return;
        }
    }
}

#[tokio::test]
async fn sessions_continue_after_a_restart() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = model(Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();

    let first = start(&url, dir.path(), false);
    finish_turn(&first, "remember the number 7").await;
    drop(first);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let resumed = start(&url, dir.path(), true);
    let (history, _) = resumed.subscribe_with_history();
    assert!(history.iter().any(|event| matches!(&event.event,
        SessionEvent::TurnStarted { text, .. } if text == "remember the number 7")));
    finish_turn(&resumed, "what was the number?").await;
    // First call: system + user. After resuming: system + user + reply + new user.
    assert_eq!(*seen.lock().unwrap(), [2, 4]);

    // A journal ending mid-turn is closed off when the session resumes.
    drop(resumed);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let journal = dir.path().join(".sessions/s.jsonl");
    let cut =
        r#"{"at_ms":0,"agent_id":"root","event":{"type":"turn_started","text":"interrupted"}}"#;
    let mut text = std::fs::read_to_string(&journal).unwrap();
    text.push_str(cut);
    text.push('\n');
    std::fs::write(&journal, text).unwrap();
    let after_crash = start(&url, dir.path(), true);
    // The session reports the cut-off turn as soon as its task starts.
    let mut closed_off = false;
    for _ in 0..50 {
        let (history, _) = after_crash.subscribe_with_history();
        closed_off = history.iter().rev().take(3).any(|event| {
            matches!(&event.event,
            SessionEvent::TurnFailed { message } if message.contains("stopped during this turn"))
        });
        if closed_off {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(closed_off);
}

/// The first call gets `first`; every later one is answered. Records each request's messages.
async fn scripted(first: First, seen: Arc<Mutex<Vec<Value>>>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                let call = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(body["messages"].clone());
                    seen.len()
                };
                if call == 1 {
                    match first {
                        First::Hangs => tokio::time::sleep(Duration::from_secs(60)).await,
                        First::Refused => {
                            return (StatusCode::BAD_REQUEST, [("content-type", "text/plain")], {
                                "refused".to_string()
                            });
                        }
                    }
                }
                let chunk = json!({"choices":[{"delta":{"content":"noted"}}]});
                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

#[derive(Clone, Copy)]
enum First {
    Hangs,
    Refused,
}

/// The events up to and including the first one `wanted` picks.
async fn until(
    events: &mut broadcast::Receiver<AgentEvent>,
    wanted: impl Fn(&SessionEvent) -> bool,
) -> Vec<SessionEvent> {
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        let done = wanted(&event);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

async fn called(seen: &Arc<Mutex<Vec<Value>>>) {
    for _ in 0..500 {
        if !seen.lock().unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the model was not called");
}

#[tokio::test]
async fn a_stopped_turn_goes_on_after_a_restart() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = scripted(First::Hangs, Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();

    let first = start(&url, dir.path(), false);
    let mut events = first.subscribe();
    first.send("count the sheep".into()).unwrap();
    called(&seen).await;
    first.stop();
    until(&mut events, |event| {
        matches!(event, SessionEvent::Notice { message } if message.contains("sent again on resume"))
    })
    .await;
    drop(first);
    drop(events);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let resumed = start(&url, dir.path(), true);
    let mut events = resumed.subscribe();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "nothing is sent while stopped"
    );
    resumed.resume_work();
    until(&mut events, |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await;

    let (history, _) = resumed.subscribe_with_history();
    let count = |wanted: fn(&SessionEvent) -> bool| {
        history.iter().filter(|event| wanted(&event.event)).count()
    };
    assert_eq!(
        count(|event| matches!(event, SessionEvent::TurnStarted { .. })),
        1
    );
    assert_eq!(
        count(|event| matches!(event, SessionEvent::TurnCompleted { .. })),
        1
    );
    assert_eq!(
        count(|event| matches!(event, SessionEvent::TurnFailed { .. })),
        0
    );
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let last = |call: &Value| {
        call.as_array()
            .and_then(|messages| messages.last())
            .cloned()
    };
    assert_eq!(
        last(&requests[0]),
        last(&requests[1]),
        "the same message is sent again"
    );
}

#[tokio::test]
async fn a_resumed_session_with_a_queued_message_does_not_ask_for_attention() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = scripted(First::Refused, Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();

    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();
    session.send("fail".into()).unwrap();
    until(&mut events, |event| {
        matches!(event, SessionEvent::TurnFailed { .. })
    })
    .await;
    session.stop();
    session.send("again".into()).unwrap();
    until(&mut events, |event| {
        matches!(event, SessionEvent::MessageQueued { .. })
    })
    .await;
    session.resume_work();
    let before = until(&mut events, |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    assert!(
        !before.iter().any(|event| matches!(
            event,
            SessionEvent::StatusChanged {
                status: SessionStatus::NeedsAttention,
                ..
            }
        )),
        "{before:?}"
    );
}
