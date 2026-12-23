//! A choice of a hosted model counts only for the task it was made for: after a session is
//! switched to a local model, nothing new goes to a subagent that runs hosted without one.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels};
use imperium_engine::{CatalogModel, ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::sync::watch;

/// A fake endpoint. The root's message `call <tool> <arguments>` is answered with that call,
/// then `done`. A subagent's request waits while `held` and reports that it is unsure.
#[derive(Debug)]
struct Fake {
    subagent_models: Mutex<Vec<String>>,
    held: watch::Receiver<bool>,
}

fn stream(delta: Value) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": delta}]})
    )
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let system = messages[0]["content"].as_str().unwrap_or_default();
                let reply = if system.contains("Imperium subagent") {
                    let model = body["model"].as_str().unwrap_or_default().to_string();
                    fake.subagent_models.lock().unwrap().push(model);
                    let _ = fake.held.clone().wait_for(|held| !*held).await;
                    stream(json!({"content": "CONFIDENCE: LOW\nnot sure"}))
                } else {
                    let asked = messages.iter().rposition(|m| m["role"] == "user");
                    let said = asked
                        .and_then(|at| messages[at]["content"].as_str())
                        .unwrap_or_default();
                    let answered =
                        asked.is_some_and(|at| messages[at..].iter().any(|m| m["role"] == "tool"));
                    match said
                        .split_once("call ")
                        .and_then(|(_, call)| call.split_once(' '))
                    {
                        Some((tool, arguments)) if !answered => stream(json!({"tool_calls": [{
                            "index": 0, "id": "c1",
                            "function": {"name": tool, "arguments": arguments}}]})),
                        _ => stream(json!({"content": "done"})),
                    }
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

#[derive(Debug)]
struct Runtime(String);

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async move { Ok(LocalLease::new(self.0.clone(), Some(0), None, ())) })
    }
}

fn model(spec: &str, url: &str, local: bool) -> ResolvedModel {
    ResolvedModel {
        spec: spec.into(),
        endpoint: Endpoint {
            base_url: url.into(),
            api_key: None,
        },
        model: spec.split_once(':').unwrap().1.into(),
        pricing: None,
        local,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    }
}

struct Lab {
    _dir: tempfile::TempDir,
    session: Session,
    fake: Arc<Fake>,
    hold: watch::Sender<bool>,
    url: String,
}

/// A session on the hosted `cloud:big`, with a stronger hosted row, one retry, and a rule of
/// the user's that sends tasks of another tag to the cloud.
async fn lab() -> Lab {
    let (hold, held) = watch::channel(false);
    let fake = Arc::new(Fake {
        subagent_models: Mutex::new(Vec::new()),
        held,
    });
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let row = CatalogModel {
        id: "strong".into(),
        model: model("cloud:strong", &url, false),
        tier: imperium_config::Tier::Strong,
        location: imperium_config::Location::Cloud,
        tags: Vec::new(),
        named_only: false,
        cpu_lane: false,
    };
    let session = Session::spawn(SessionConfig {
        id: "s".into(),
        workspace: Workspace::new(dir.path()).unwrap(),
        model: Some(model("cloud:big", &url, false)),
        catalog: vec![row],
        routing: imperium_config::RoutingSettings {
            escalation_attempts: 1,
            rules: vec![imperium_config::RoutingRule {
                when_tag: Some("other".into()),
                location: Some(imperium_config::Location::Cloud),
                ..Default::default()
            }],
            ..Default::default()
        },
        clients: Default::default(),
        local: Some(Arc::new(Runtime(url.clone())) as Arc<dyn LocalModels>),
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
        max_steps: 5,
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
        journal_path: dir.path().join(".sessions/s.jsonl"),
    })
    .unwrap();
    Lab {
        _dir: dir,
        session,
        fake,
        hold,
        url,
    }
}

impl Lab {
    /// Runs the root's one `tool` call; its result and the turn's notices.
    async fn call(&self, tool: &str, arguments: Value) -> (bool, String, Vec<String>) {
        let mut events = self.session.subscribe();
        self.session
            .send(format!("call {tool} {arguments}"))
            .unwrap();
        let (mut ok, mut output, mut notices) = (false, String::new(), Vec::new());
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("an event within 20 s")
                .unwrap();
            let root = event.agent_id == imperium_protocol::session::ROOT_AGENT;
            match event.event {
                SessionEvent::ToolFinished {
                    ok: finished,
                    output: said,
                    ..
                } if root => (ok, output) = (finished, said),
                SessionEvent::Notice { message } => notices.push(message),
                SessionEvent::TurnCompleted { .. } if root => return (ok, output, notices),
                SessionEvent::TurnFailed { message } if root => panic!("{message}"),
                _ => {}
            }
        }
    }

    async fn switch_to_local(&self) {
        self.session
            .set_model(model("llamacpp:qwen", &self.url, true))
            .await
            .unwrap();
    }

    async fn spawn(&self) {
        let (ok, told, _) = self
            .call(
                "spawn_agent",
                json!({"brief": "look", "access": "read", "model": "cloud:big"}),
            )
            .await;
        assert!(ok, "{told}");
    }

    fn subagent_requests(&self) -> Vec<String> {
        self.fake.subagent_models.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn nothing_new_reaches_a_running_hosted_subagent_after_the_switch() {
    let lab = lab().await;
    lab.hold.send(true).unwrap();
    lab.spawn().await;
    while lab.subagent_requests().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    lab.switch_to_local().await;

    let (ok, told, notices) = lab
        .call("queue_agent", json!({"agent_id": "t1", "text": "one more"}))
        .await;
    assert!(!ok && told.contains("was not sent"), "{told}");
    assert!(
        notices.iter().any(|n| n.contains("still running")),
        "{notices:?}"
    );

    // Its unsure report is not retried on the stronger hosted model.
    lab.hold.send(false).unwrap();
    lab.call("await_tasks", json!({})).await;
    assert_eq!(lab.subagent_requests(), ["big"]);
}

#[tokio::test]
async fn a_hosted_subagent_nobody_chose_is_not_resumed_or_asked_after_the_switch() {
    let lab = lab().await;
    lab.spawn().await;
    lab.call("await_tasks", json!({})).await;
    let (ok, told, _) = lab
        .call(
            "keep_as_knowledge",
            json!({"agent_id": "t1", "topic": "it"}),
        )
        .await;
    assert!(ok, "{told}");
    let before = lab.subagent_requests().len();
    lab.switch_to_local().await;

    let (ok, told, _) = lab
        .call("resume_agent", json!({"agent_id": "t1", "text": "go on"}))
        .await;
    assert!(!ok && told.contains("session is local"), "{told}");
    let (ok, told, _) = lab
        .call("ask_agent", json!({"agent": "t1", "question": "what?"}))
        .await;
    assert!(!ok && told.contains("session is local"), "{told}");
    assert_eq!(lab.subagent_requests().len(), before);
}
