//! With `harness.task_scope` off, absent or on, the requests a session sends are the same bytes:
//! this stage only tags, and a conversation with the setting off is exactly what it was. Every
//! later stage of the feature keeps the off case identical to this one.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

const PLAN: &str = r#"{"goal":"ship it","steps":[{"title":"read the file","status":"in_progress"},{"title":"report","status":"pending"}]}"#;

#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// The model sets a plan, reads the file, marks the first step done, and finishes.
fn reply(body: &Value) -> String {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let last_user = messages
        .iter()
        .rposition(|message| message["role"] == "user")
        .unwrap_or(0);
    let results = messages[last_user..]
        .iter()
        .filter(|m| m["role"] == "tool")
        .count();
    let call = |id: &str, name: &str, arguments: &str| {
        stream(json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
            "id": id, "function": {"name": name, "arguments": arguments}}]}}]}))
    };
    match results {
        0 => call("plan-1", "update_plan", PLAN),
        1 => call("read-1", "read_file", "{\"path\":\"a.txt\"}"),
        2 => call(
            "plan-2",
            "update_plan",
            r#"{"goal":"ship it","steps":[{"title":"read the file","status":"done"},{"title":"report","status":"in_progress"}]}"#,
        ),
        _ => stream(json!({"choices": [{"delta": {"content": "finished"}}]})),
    }
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                fake.requests.lock().unwrap().push(body.clone());
                ([("content-type", "text/event-stream")], reply(&body))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

fn start(
    url: &str,
    dir: &std::path::Path,
    window: u64,
    auto_compact_at: Option<f64>,
    harness: HarnessSettings,
) -> Session {
    Session::spawn(SessionConfig {
        id: "s".into(),
        workspace: Workspace::new(dir).unwrap(),
        model: Some(ResolvedModel {
            spec: "a:model".into(),
            endpoint: Endpoint {
                base_url: url.into(),
                api_key: None,
            },
            model: "model".into(),
            pricing: None,
            local: false,
            context_window: Some(window),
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
        auto_compact_at,
        attended: true,
        attachments: Default::default(),
        auto_permissions: Default::default(),
        harness,
        background: None,
        checkpoints: None,
        budget_gate: None,
        keep_agent_state: true,
        effort: Default::default(),
        knowledge: Default::default(),
        journal_path: dir.join(".sessions/s.jsonl"),
    })
    .unwrap()
}

async fn turn(session: &Session, text: &str) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let AgentEvent { event, .. } = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        assert!(
            !matches!(event, SessionEvent::TurnFailed { .. }),
            "turn failed: {event:?}"
        );
        seen.push(event);
        if done {
            return seen;
        }
    }
}

/// The requests one session sends for one turn, with the working folder's path made the same.
async fn requests_with(harness: HarnessSettings) -> Vec<String> {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(200)).unwrap();
    let session = start(&url, dir.path(), 100_000, None, harness);
    turn(&session, "make a plan, then read the file").await;
    // The folder can reach the prompt under another spelling than `tempdir` gave: on
    // Windows runners the temp folder is an 8.3 short name (`RUNNER~1`) that the session
    // canonicalises to the long one. Replace every spelling.
    let mut spellings = vec![dir.path().to_string_lossy().to_string()];
    if let Ok(canonical) = std::fs::canonicalize(dir.path()) {
        let canonical = canonical.to_string_lossy().to_string();
        // The verbatim `\\?\` form first, so the bare form never leaves its prefix behind.
        let bare = canonical.trim_start_matches(r"\\?\").to_string();
        spellings.push(canonical);
        spellings.push(bare);
    }
    let requests = fake.requests.lock().unwrap().clone();
    requests
        .iter()
        .map(|body| {
            let mut text = body.to_string();
            for plain in &spellings {
                let escaped = serde_json::to_string(plain).unwrap();
                text = text
                    .replace(escaped.trim_matches('"'), "<dir>")
                    .replace(plain.as_str(), "<dir>");
            }
            text
        })
        .collect()
}

#[tokio::test]
async fn the_setting_defaults_off() {
    assert_eq!(HarnessSettings::default().task_scope, HarnessMode::Off);
}

#[tokio::test]
async fn requests_are_the_same_with_task_scope_off_default_or_on() {
    let default = requests_with(HarnessSettings::default()).await;
    let off = requests_with(HarnessSettings {
        task_scope: HarnessMode::Off,
        ..HarnessSettings::default()
    })
    .await;
    let on = requests_with(HarnessSettings {
        task_scope: HarnessMode::On,
        ..HarnessSettings::default()
    })
    .await;
    assert!(default.len() >= 4, "{default:?}");
    assert_eq!(default, off);
    assert_eq!(default, on);
    // The plan call ran, so the scope bookkeeping had something to read.
    assert!(default.iter().any(|body| body.contains("plan updated")));
}
