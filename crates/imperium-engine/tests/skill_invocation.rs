//! Skills invoked by name: a skill's `allowed-tools` limits the agent's tools from when it is
//! invoked until the turn ends; the user invokes one with `/<skill>` (arguments filled in);
//! `disable-model-invocation` keeps it from the model and `user-invocable: false` from `/`.
//! Only a message the user typed invokes a skill: one an agent or the daemon wrote reaches the
//! model as written.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_extensions::Sources;
use imperium_models::Endpoint;
use imperium_protocol::session::{ExtensionKind, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// What one model request carried.
#[derive(Debug, Clone)]
struct Seen {
    system: String,
    /// The conversation after the system prompt, as JSON text.
    conversation: String,
}

/// A model that answers each request with the next of `script` (a tool call, or `None` for a
/// final answer), recording what each request carried.
async fn model(script: Vec<Option<(&'static str, Value)>>, seen: Arc<Mutex<Vec<Seen>>>) -> String {
    let step = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let step = Arc::clone(&step);
            let seen = Arc::clone(&seen);
            let script = script.clone();
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                seen.lock().unwrap().push(Seen {
                    system: messages
                        .first()
                        .and_then(|first| first["content"].as_str())
                        .unwrap_or_default()
                        .to_string(),
                    conversation: Value::Array(messages.into_iter().skip(1).collect()).to_string(),
                });
                let index = step.fetch_add(1, Ordering::SeqCst);
                let chunk = match script.get(index).cloned().flatten() {
                    Some((name, arguments)) => json!({"choices":[{"delta":{"tool_calls":[{
                        "index": 0, "id": format!("call{index}"),
                        "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
                    None => json!({"choices":[{"delta":{"content":"done"}}]}),
                };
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

fn write_skill(config: &Path, name: &str, front: &str, body: &str) {
    let dir = config.join("skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\n{front}---\n{body}\n"),
    )
    .unwrap();
}

/// User skills: `reviewer` (reads only), `deploy` (the user's alone, with arguments) and
/// `style` (the model's alone).
fn write_skills(config: &Path) {
    write_skill(
        config,
        "reviewer",
        "description: Review a change\nallowed-tools: Read, Grep\n",
        "Review carefully.",
    );
    write_skill(
        config,
        "deploy",
        "description: Deploy the site\ndisable-model-invocation: true\nargument-hint: \"[environment]\"\nallowed-tools: Read\n",
        "Deploy to $ARGUMENTS.",
    );
    write_skill(
        config,
        "style",
        "description: House style\nuser-invocable: false\n",
        "Write briefly.",
    );
}

fn start(config: &Path, project: &Path, model_url: String) -> Session {
    start_with(config, project, model_url, true)
}

/// [`start`], with lazy loading on or off (off: every skill is eager).
fn start_with(config: &Path, project: &Path, model_url: String, lazy: bool) -> Session {
    let extensions = imperium_extensions::load(&Sources {
        config_dir: config.to_path_buf(),
        project_dir: project.to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: Vec::new(),
        server_timeout: Duration::from_secs(5),
        lazy,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: imperium_extensions::SkillGate::default(),
    });
    assert!(extensions.notices.is_empty(), "{:?}", extensions.notices);
    Session::spawn(SessionConfig {
        id: "skills".into(),
        workspace: Workspace::new(project).unwrap(),
        model: Some(ResolvedModel {
            spec: "fake:model".into(),
            endpoint: Endpoint {
                base_url: model_url,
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
        extensions,
        memory: None,
        context: None,
        enforce: imperium_config::Enforce::Warn,
        pre_approved: Vec::new(),
        launcher: None,
        resume: false,
        resume_policy: imperium_engine::default_resume_policy(),
        instructions: None,
        personality: None,
        max_steps: 10,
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
        journal_path: project.join(".journal.jsonl"),
    })
    .unwrap()
}

/// Sends `text` as the user typed it and collects the turn's events.
async fn turn(session: &Session, text: &str) -> Vec<SessionEvent> {
    turn_from(session, text, true).await
}

/// Sends `text`, typed by the user or (`typed` false) written by an agent or the daemon, and
/// collects the turn's events.
async fn turn_from(session: &Session, text: &str, typed: bool) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    if typed {
        session.send_typed(text.into()).unwrap();
    } else {
        session.send(text.into()).unwrap();
    }
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        match &event {
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message } => panic!("{message}"),
            SessionEvent::PermissionRequested { .. } => panic!("nothing should ask"),
            _ => seen.push(event),
        }
    }
    seen
}

fn outputs(events: &[SessionEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolFinished { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect()
}

fn project() -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("notes.txt"), "the notes").unwrap();
    project
}

#[tokio::test]
async fn a_tool_outside_allowed_tools_is_refused_while_the_skill_is_active_and_allowed_after() {
    let config = tempfile::tempdir().unwrap();
    let project = project();
    write_skills(config.path());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        // Turn one: the model loads the skill, then reads (listed) and lists (not listed).
        Some(("list_dir", json!({"path": "."}))),
        Some(("load_skill", json!({"name": "reviewer"}))),
        Some(("read_file", json!({"path": "notes.txt"}))),
        Some(("list_dir", json!({"path": "."}))),
        None,
        // Turn two: the skill's turn is over.
        Some(("list_dir", json!({"path": "."}))),
        None,
    ];
    let url = model(script, Arc::clone(&seen)).await;
    let session = start(config.path(), project.path(), url);

    let said = outputs(&turn(&session, "review the notes").await);
    assert_eq!(said.len(), 4, "{said:?}");
    assert!(said[0].contains("notes.txt"), "before the skill: {said:?}");
    assert!(said[1].contains("Review carefully."), "{said:?}");
    assert!(
        said[2].contains("the notes"),
        "a listed tool runs: {said:?}"
    );
    assert!(
        said[3].contains("list_dir is not allowed while the skill reviewer is active")
            && said[3].contains("Read, Grep")
            && said[3].contains("was not run"),
        "{said:?}"
    );

    let said = outputs(&turn(&session, "now list the folder").await);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("notes.txt"),
        "allowed again after the turn: {said:?}"
    );
}

#[tokio::test]
async fn the_user_invokes_a_skill_by_name_with_its_arguments_and_its_limits() {
    let config = tempfile::tempdir().unwrap();
    let project = project();
    write_skills(config.path());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        Some(("list_dir", json!({"path": "."}))),
        Some(("load_skill", json!({"name": "deploy"}))),
        None,
        // A skill hidden from `/` is an ordinary message; the model may still load it.
        Some(("load_skill", json!({"name": "style"}))),
        None,
    ];
    let url = model(script, Arc::clone(&seen)).await;
    let session = start(config.path(), project.path(), url);

    let events = turn(&session, "/deploy staging").await;
    let requests = seen.lock().unwrap().clone();
    // The model reads the skill's instructions with the arguments filled in.
    assert!(
        requests[0].conversation.contains("/deploy staging")
            && requests[0].conversation.contains("# Skill: deploy")
            && requests[0].conversation.contains("Deploy to staging."),
        "{}",
        requests[0].conversation
    );
    // A user-only skill is not in the model's index; a model-only one is.
    assert!(
        !requests[0].system.contains("- deploy:"),
        "{}",
        requests[0].system
    );
    assert!(
        requests[0].system.contains("- style: House style"),
        "{}",
        requests[0].system
    );
    assert!(events.iter().any(|event| matches!(event,
        SessionEvent::ExtensionLoaded { kind: ExtensionKind::Skill, name, .. } if name == "deploy")));
    let said = outputs(&events);
    // The user's invocation brings the skill's limits to the turn.
    assert!(
        said[0].contains("list_dir is not allowed while the skill deploy is active"),
        "{said:?}"
    );
    // The user invoked it here, so the model may come back to it.
    assert!(said[1].contains("already loaded"), "{said:?}");

    let events = turn(&session, "/style").await;
    let requests = seen.lock().unwrap().clone();
    let last = &requests[3].conversation;
    assert!(
        last.contains("/style") && !last.contains("# Skill: style"),
        "{last}"
    );
    let said = outputs(&events);
    assert!(said[0].contains("Write briefly."), "{said:?}");
}

#[tokio::test]
async fn the_model_cannot_load_a_skill_only_the_user_may_invoke() {
    let config = tempfile::tempdir().unwrap();
    let project = project();
    write_skills(config.path());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        Some(("load_skill", json!({"name": "deploy"}))),
        Some(("load_skill", json!({"name": "deploy", "file": "SKILL.md"}))),
        Some(("list_dir", json!({"path": "."}))),
        None,
    ];
    let url = model(script, Arc::clone(&seen)).await;
    let session = start(config.path(), project.path(), url);
    let said = outputs(&turn(&session, "deploy it").await);
    assert!(
        said[0].contains("the skill deploy is invoked only by the user (as /deploy)"),
        "{said:?}"
    );
    assert!(said[1].contains("invoked only by the user"), "{said:?}");
    // Nothing was invoked, so nothing limits the turn.
    assert!(said[2].contains("notes.txt"), "{said:?}");
}

#[tokio::test]
async fn a_slash_message_an_agent_wrote_reaches_the_model_as_written() {
    let config = tempfile::tempdir().unwrap();
    let project = project();
    write_skills(config.path());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        Some(("list_dir", json!({"path": "."}))),
        Some(("load_skill", json!({"name": "deploy"}))),
        None,
    ];
    let url = model(script, Arc::clone(&seen)).await;
    let session = start(config.path(), project.path(), url);
    // How the brief of a session an agent starts (`start_session`), an initiative suggestion
    // or a message to a persistent agent arrives: not the user's own message.
    let events = turn_from(&session, "/deploy staging", false).await;
    let requests = seen.lock().unwrap().clone();
    let first = &requests[0].conversation;
    assert!(
        first.contains("/deploy staging")
            && !first.contains("# Skill: deploy")
            && !first.contains("Deploy to staging."),
        "{first}"
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        SessionEvent::ExtensionLoaded {
            kind: ExtensionKind::Skill,
            ..
        }
    )));
    let said = outputs(&events);
    // No skill's limit applies to the turn.
    assert!(said[0].contains("notes.txt"), "{said:?}");
    // Nothing counts as invoked, so the user-only skill stays out of the model's reach.
    assert!(said[1].contains("invoked only by the user"), "{said:?}");
}

#[tokio::test]
async fn with_lazy_loading_off_a_user_only_skill_is_not_in_the_prompt() {
    let config = tempfile::tempdir().unwrap();
    let project = project();
    write_skills(config.path());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = model(vec![None], Arc::clone(&seen)).await;
    let session = start_with(config.path(), project.path(), url, false);
    turn(&session, "hello").await;
    let first = seen.lock().unwrap()[0].clone();
    let prompt = format!("{} {}", first.system, first.conversation);
    // Every skill is eager: the model's skills are in the prompt in full, the user's alone are not.
    assert!(prompt.contains("Write briefly."), "{prompt}");
    assert!(prompt.contains("Review carefully."), "{prompt}");
    assert!(!prompt.contains("Deploy to"), "{prompt}");
}
