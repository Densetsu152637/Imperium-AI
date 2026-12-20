//! RATIO-CTX-GATE: a turn a Ratio harness drives gets the workflow's load manifest and is held by
//! the `required-before-action` gate exactly as a native turn is. The manifest, recalled memories
//! and attached files reach the harness's main conversation in the message the native loop would
//! build; the gate is armed before the harness runs, so an entry that never appends the turn is
//! held too; and a required reference that cannot be loaded is named in the refusal.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_config::{Enforce, RoutingSettings};
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, Program, compile};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_protocol::session::{
    AgentEvent, Attachment, AttachmentKind, PermissionDecision, ROOT_AGENT, SendMode, SessionEvent,
};
use imperium_tools::Workspace;
use imperium_workflow::{ContextIndex, Pack};
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};
use tokio::sync::broadcast;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn sse(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn call(name: &str, arguments: Value) -> String {
    sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":format!("{name}-1"),
        "function":{"name":name,"arguments":arguments.to_string()}}]}}]}),
    )
}

fn text(content: &str) -> String {
    sse(json!({"choices":[{"delta":{"content":content}}]}))
}

fn last_user(body: &Value) -> String {
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// The references listed as required in the manifest of the latest user message.
fn required_refs(body: &Value) -> Vec<String> {
    last_user(body)
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split_once(" (required"))
        .map(|(reference, _)| reference.to_string())
        .collect()
}

/// Tool results after the latest user message: the step of the current turn.
fn step(body: &Value) -> usize {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let from = messages
        .iter()
        .rposition(|m| m["role"] == "user")
        .map_or(0, |at| at + 1);
    messages[from..]
        .iter()
        .filter(|m| m["role"] == "tool")
        .count()
}

type Bodies = Arc<Mutex<Vec<Value>>>;

/// A model answering each request with `reply(body)`, keeping every request body.
async fn serve(
    reply: impl Fn(&Value) -> String + Clone + Send + Sync + 'static,
) -> (String, Bodies) {
    let bodies: Bodies = Arc::default();
    let seen = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            let reply = reply.clone();
            async move {
                let answer = reply(&body);
                lock(&seen).push(body);
                ([("content-type", "text/event-stream")], answer)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, bodies)
}

fn compile_one(name: &str, source: String) -> Program {
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse(name).expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.clone().into_bytes());
    match compile(&reg, &format!("user:{name}")) {
        Ok(program) => program,
        Err(e) => panic!("{name} does not compile: {e:?}\n{source}"),
    }
}

/// `std:default`'s shape: the turn appended to the main conversation, then model calls with the
/// agent's tools until the model answers without any.
fn model_loop() -> Program {
    let source = r#"meta { name: "ctx_loop", version: "0.1.0", description: "RATIO-CTX-GATE test loop" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  var steps = 0
  loop {
    if steps >= 6 {
      break { text: "step limit", status: ReplyStatus.step_limit }
    }
    let reply = model.chat(conv)
    steps += 1
    if list.is_empty(reply.tool_calls) {
      break { text: reply.text, status: ReplyStatus.done }
    }
    let results = tools.dispatch_all(conv, reply.tool_calls)
  }
}
"#;
    compile_one("ctx_loop", source.to_owned())
}

/// One `tools.call_tool` writing `a.txt`, after appending the turn when `append`; the reply says
/// how the call ended.
fn write_probe(append: bool) -> Program {
    let append = if append {
        "context.append_turn(context.main(), turn)"
    } else {
        ""
    };
    let source = format!(
        r#"meta {{ name: "ctx_probe", version: "0.1.0", description: "RATIO-CTX-GATE test probe" }}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  {append}
  let r = result(|| tools.call_tool("write_file", json.encode({{ path: "a.txt", content: "x" }})))
  let said = match r {{
    Ok {{ value }} => "ok: {{value.text}}",
    Err {{ error }} => "err: {{text.show(error)}}",
  }}
  {{ text: said, status: ReplyStatus.done }}
}}
"#
    );
    compile_one("ctx_probe", source)
}

fn harness(program: Program) -> Arc<Harness> {
    Arc::new(Harness {
        program,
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
        watch: None,
        keys: Keys::derive(&[7; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    })
}

fn canonical(dir: &Path) -> PathBuf {
    PathBuf::from(imperium_tools::plain_path(&dir.canonicalize().unwrap()))
}

/// A workflow pack with one entry file, and a project folder.
struct Setup {
    pack: tempfile::TempDir,
    project: tempfile::TempDir,
    journal: tempfile::TempDir,
}

impl Setup {
    fn new() -> Setup {
        let pack = tempfile::tempdir().unwrap();
        std::fs::write(pack.path().join("AGENTS.md"), "Rules.\n").unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".git")).unwrap();
        Setup {
            pack,
            project,
            journal: tempfile::tempdir().unwrap(),
        }
    }

    fn root(&self) -> PathBuf {
        canonical(self.project.path())
    }

    /// A session under `required-before-action`, driven by `harness` (the native loop without).
    fn session(&self, url: &str, harness: Option<Arc<Harness>>) -> Session {
        let context = ContextIndex::new(vec![Pack::load(self.pack.path()).unwrap()], &self.root());
        let config = SessionConfig {
            id: "ctx".into(),
            workspace: Workspace::new(&self.root()).unwrap(),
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
            clients: Default::default(),
            routing: RoutingSettings::default(),
            local: None,
            tools: Vec::new(),
            notices: Vec::new(),
            extensions: Default::default(),
            memory: None,
            context: Some(Arc::new(context)),
            enforce: Enforce::RequiredBeforeAction,
            pre_approved: Vec::new(),
            launcher: None,
            resume: false,
            resume_policy: imperium_engine::default_resume_policy(),
            instructions: None,
            personality: None,
            max_steps: 6,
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
            journal_path: self.journal.path().join("s.jsonl"),
        };
        let options = SessionOptions {
            ratio_harness: harness,
            ..SessionOptions::default()
        };
        Session::spawn_with(config, options).unwrap()
    }
}

/// What a turn showed of the root agent.
#[derive(Debug, Default)]
struct Seen {
    finished: Vec<(bool, String)>,
    manifests: usize,
    notices: Vec<String>,
}

/// Runs one turn, allowing every permission request.
async fn turn(session: &Session, events: &mut broadcast::Receiver<AgentEvent>) -> Seen {
    let mut seen = Seen::default();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        match event.event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                session
                    .respond(request_id, PermissionDecision::Allow)
                    .unwrap();
            }
            SessionEvent::ToolFinished { ok, output, .. } => seen.finished.push((ok, output)),
            SessionEvent::ContextManifest { .. } => seen.manifests += 1,
            SessionEvent::Notice { message } => seen.notices.push(message),
            SessionEvent::TurnCompleted { .. } => return seen,
            SessionEvent::TurnFailed { message } => panic!("the turn failed: {message}"),
            _ => {}
        }
    }
}

fn attachment(path: &Path) -> Attachment {
    let canonical = path.canonicalize().unwrap().display().to_string();
    let shown = canonical
        .strip_prefix(r"\\?\")
        .unwrap_or(&canonical)
        .to_string();
    Attachment {
        id: "a-notes".into(),
        name: path.file_name().unwrap().to_string_lossy().into_owned(),
        kind: AttachmentKind::Text,
        mime: "text/plain".into(),
        size: std::fs::metadata(path).unwrap().len(),
        path: shown,
        copied: false,
        vision: false,
        preview: None,
    }
}

/// The user message the model was sent for a turn with an attached file (with `<pack>` and
/// `<project>` for the temporary folders), and what the turn showed.
async fn message_sent(harness: Option<Arc<Harness>>) -> (String, Seen) {
    let setup = Setup::new();
    let notes = setup.root().join("notes.txt");
    std::fs::write(&notes, "the launch code is 4242").unwrap();
    let (url, bodies) = serve(|_| text("done")).await;
    let session = setup.session(&url, harness);
    let mut events = session.subscribe();
    session
        .send_with_attachments(
            "summarise the notes".into(),
            vec![attachment(&notes)],
            SendMode::Queue,
            None,
            true,
        )
        .unwrap();
    let seen = turn(&session, &mut events).await;
    session.stop();
    let body = lock(&bodies).last().cloned().expect("a model call");
    // The temporary folders' names are the only difference two sessions may have.
    let pack = setup
        .pack
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let notes = notes.parent().unwrap().display().to_string();
    let message = last_user(&body)
        .replace(&pack, "<pack>")
        .replace(&notes, "<project>");
    (message, seen)
}

#[tokio::test]
async fn append_turn_matches_native() {
    let (native, _) = message_sent(None).await;
    let (ratio, seen) = message_sent(Some(harness(model_loop()))).await;
    // The parts the message carries: the manifest naming the pack's entry, the file, the text.
    for part in [
        "AGENTS.md (required",
        "the launch code is 4242",
        "summarise the notes",
    ] {
        assert!(native.contains(part), "native lacks {part:?}: {native}");
    }
    assert_eq!(
        ratio, native,
        "the Ratio turn's message differs from the native one"
    );
    assert!(
        !seen
            .notices
            .iter()
            .any(|n| n.contains("not given to a Ratio harness")),
        "{:?}",
        seen.notices
    );
}

#[tokio::test]
async fn a_ratio_turn_emits_the_context_manifest() {
    let setup = Setup::new();
    let (url, _) = serve(|_| text("done")).await;
    let session = setup.session(&url, Some(harness(model_loop())));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = turn(&session, &mut events).await;
    session.stop();
    assert_eq!(seen.manifests, 1, "{seen:?}");
}

/// A write by a harness's own `tools.call_tool`, with the turn appended (`append`) or not:
/// refused by the gate, and nothing written.
async fn probe_is_refused(append: bool) {
    let setup = Setup::new();
    let (url, _) = serve(|_| text("done")).await;
    let session = setup.session(&url, Some(harness(write_probe(append))));
    let mut events = session.subscribe();
    session.send("write a.txt".into()).unwrap();
    let seen = turn(&session, &mut events).await;
    session.stop();
    let (ok, output) = seen.finished.first().expect("the write was dispatched");
    assert!(!ok, "append={append}: {output}");
    assert!(
        output.contains("workflow gate") && output.contains("context_load"),
        "append={append}: {output}"
    );
    assert!(!setup.root().join("a.txt").exists(), "append={append}");
}

#[tokio::test]
async fn required_before_action_refuses_write_on_ratio_turn() {
    probe_is_refused(true).await;
}

#[tokio::test]
async fn a_ratio_entry_that_skips_append_turn_is_still_gated() {
    probe_is_refused(false).await;
}

/// The model loads what its message's manifest requires, then writes: the gate opens on a Ratio
/// turn as on a native one.
#[tokio::test]
async fn a_ratio_turn_writes_once_the_required_context_is_loaded() {
    for harnessed in [false, true] {
        let setup = Setup::new();
        let (url, _) = serve(|body| match step(body) {
            0 => call("context_load", json!({"references": required_refs(body)})),
            1 => call("write_file", json!({"path": "a.txt", "content": "x"})),
            _ => text("done"),
        })
        .await;
        let session = setup.session(&url, harnessed.then(|| harness(model_loop())));
        let mut events = session.subscribe();
        session.send("write a.txt".into()).unwrap();
        let seen = turn(&session, &mut events).await;
        session.stop();
        assert!(
            seen.finished.len() == 2 && seen.finished.iter().all(|(ok, _)| *ok),
            "harnessed={harnessed}: {seen:?}"
        );
        assert!(
            setup.root().join("a.txt").is_file(),
            "harnessed={harnessed}"
        );
    }
}

/// A required reference that cannot be loaded (its file went missing after the manifest named
/// it) still holds the gate, and the refusal names it and what to do instead of asking for it
/// forever.
#[tokio::test]
async fn an_unloadable_required_reference_is_named_in_the_refusal() {
    for harnessed in [false, true] {
        let setup = Setup::new();
        let entry = setup.pack.path().join("AGENTS.md");
        let (url, _) = serve(move |body| match step(body) {
            0 => {
                let _ = std::fs::remove_file(&entry);
                call("write_file", json!({"path": "a.txt", "content": "x"}))
            }
            _ => text("done"),
        })
        .await;
        let session = setup.session(&url, harnessed.then(|| harness(model_loop())));
        let mut events = session.subscribe();
        session.send("write a.txt".into()).unwrap();
        let seen = turn(&session, &mut events).await;
        session.stop();
        let (ok, output) = seen.finished.first().expect("the write was dispatched");
        assert!(!ok, "harnessed={harnessed}: {output}");
        for part in ["cannot be loaded", "AGENTS.md", "workflow.enforce"] {
            assert!(
                output.contains(part),
                "harnessed={harnessed}, {part}: {output}"
            );
        }
        assert!(!setup.root().join("a.txt").exists());
    }
}

/// CTX-G3: a Ratio turn arms the gate through the one function the native turn uses
/// (`arm_gate`, owned by TOOLFAIL/2), reached through the shared turn builder; nothing under
/// `src/ratio` (`ai:ratio-host`) touches the gate's state or re-implements its reset.
#[test]
fn the_ratio_turn_uses_the_native_gate_reset() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let read = |rel: &str| std::fs::read_to_string(src.join(rel)).unwrap();
    let mut sources = Vec::new();
    collect(&src, &mut sources);
    let arms: Vec<_> = sources
        .iter()
        .filter(|(_, text)| text.contains("self.arm_gate("))
        .map(|(path, _)| path.clone())
        .collect();
    assert_eq!(arms.len(), 1, "one caller of arm_gate: {arms:?}");
    assert!(
        arms[0].ends_with(Path::new("agent/turn/run.rs")),
        "{arms:?}"
    );
    let run = read("agent/turn/run.rs");
    let turn_parts = &run[run.find("fn turn_parts(").expect("the shared builder")..];
    let turn_parts = &turn_parts[..turn_parts.find("\n    }\n").unwrap()];
    assert!(turn_parts.contains("self.manifest_part("), "{turn_parts}");
    let ratio_run = read("agent/turn/ratio_run.rs");
    assert!(
        ratio_run.contains("self.turn_parts("),
        "the Ratio turn builds its parts natively"
    );
    for (path, text) in sources
        .iter()
        .filter(|(path, _)| path.starts_with(src.join("ratio")))
    {
        for forbidden in ["unloaded", "arm_gate", "still_unloaded", "manifest_part"] {
            assert!(
                !text.contains(forbidden),
                "{} mentions {forbidden}: the gate belongs to the agent",
                path.display()
            );
        }
    }
}

fn collect(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            out.push((path, text));
        }
    }
}
