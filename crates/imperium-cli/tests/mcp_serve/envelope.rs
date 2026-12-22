use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::routing::get;
use imperium_cli::client::Client;
use imperium_cli::mcp_serve::serve_reconnecting_with;
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;

use super::{Harness, folder, initialized, quick, relay, this_peer, through_relay, tool_json};

const APPROVAL_REF: &str = "9186d218-42da-416b-a16f-443a44e68b71";
const ENVELOPE_ID: &str = "d6fe3064-e569-4e89-a057-273aff04fbf2";
const SESSION_ID: &str = "test-session";
const PROMPT: &str = "Review this project.";
const CALLER_KEY: &str = "mock-caller-key";

type Requests = Arc<Mutex<Vec<Value>>>;

/// Serve the same WebSocket JSON-RPC handshake as the client normally uses. Every request
/// after the handshake is recorded, including unexpected calls.
async fn mock_daemon(created: Value) -> (DaemonEndpoint, Requests) {
    let requests: Requests = Arc::default();
    let recorded = Arc::clone(&requests);
    let app = Router::new().route(
        "/rpc",
        get(move |upgrade: WebSocketUpgrade| {
            let created = created.clone();
            let recorded = Arc::clone(&recorded);
            async move { upgrade.on_upgrade(move |socket| answer(socket, created, recorded)) }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = DaemonEndpoint {
        url: format!("ws://{}/rpc", listener.local_addr().unwrap()),
        token: "mock-daemon-token".into(),
        pid: std::process::id(),
        socket: None,
        protocol: PROTOCOL_VERSION,
    };
    tokio::spawn(async move { axum::serve(listener, app).await });
    (endpoint, requests)
}

async fn answer(mut socket: WebSocket, created: Value, requests: Requests) {
    while let Some(Ok(Message::Text(text))) = socket.recv().await {
        let request: Value = serde_json::from_str(text.as_str()).unwrap();
        let method = request["method"].as_str().unwrap();
        if method != "system.handshake" {
            requests.lock().unwrap().push(request.clone());
        }
        let result = match method {
            "system.handshake" => json!({
                "daemon": {"name": "imperium-core", "version": "test"},
                "protocol": PROTOCOL_VERSION,
                "server": false,
            }),
            "harnesses.list" => json!({
                "enabled": true,
                "select": "consul",
                "profiles": [{
                    "name": "consul", "description": "Consul", "harness": "ratio:consul",
                    "origin": "builtin", "settings": [],
                }],
                "packages": [],
            }),
            "session.create" => created.clone(),
            "session.subscribe" => json!({"history": []}),
            "session.send" => json!({"id": "test-message"}),
            "session.list" => json!({"sessions": []}),
            "environments.list" => json!({"environments": [], "git": []}),
            "session.control" => json!({"model": null, "context": null}),
            _ => Value::Null,
        };
        let reply = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
        if socket
            .send(Message::Text(reply.to_string().into()))
            .await
            .is_err()
        {
            break;
        }
    }
}

fn created_session(dir: &str) -> Value {
    json!({
        "session_id": SESSION_ID, "model": "test-model", "environment_id": "test-environment",
        "folders": [dir], "isolation": "none", "worktrees": [], "warnings": [],
    })
}

fn approved_start(dir: &str) -> Value {
    json!({"project_dir": dir, "permission_envelope": APPROVAL_REF, "prompt": PROMPT})
}

async fn start_session(harness: &mut Harness, arguments: Value) -> Value {
    // Harness::tool adds a native profile. Use the MCP wire directly to exercise omitted
    // profiles and prove the approval selects native even when the daemon defaults to Ratio.
    harness
        .request(
            "tools/call",
            json!({"name": "start_session", "arguments": arguments}),
        )
        .await
}

fn create_params(requests: &[Value]) -> &Value {
    let mut creates = requests
        .iter()
        .filter(|call| call["method"] == "session.create");
    let params = &creates.next().expect("one session.create")["params"];
    assert!(creates.next().is_none(), "multiple creates: {requests:?}");
    params
}

fn assert_refused(reply: &Value) {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let wire = reply.to_string();
    assert!(!wire.contains(APPROVAL_REF), "{reply}");
    assert!(!wire.contains(CALLER_KEY), "{reply}");
}

#[tokio::test]
async fn approved_mcp_start_pins_native_and_sends_prompt_after_confirmation() {
    let project = tempfile::tempdir().unwrap();
    let dir = folder(&project);
    let mut created = created_session(&dir);
    created["permission_envelope_id"] = json!(ENVELOPE_ID);
    let (endpoint, requests) = mock_daemon(created).await;
    let mut harness = initialized(Harness::start(&endpoint).await).await;

    let reply = start_session(&mut harness, approved_start(&dir)).await;
    let started = tool_json(&reply);
    assert_eq!(started["session_id"], SESSION_ID);
    assert_eq!(started["profile"], "native");
    assert_eq!(started["permission_envelope_id"], ENVELOPE_ID);
    assert!(!reply.to_string().contains(APPROVAL_REF), "{reply}");

    {
        let calls = requests.lock().unwrap();
        assert_eq!(
            create_params(&calls),
            &json!({
                "project_dir": dir, "temporary_environment": true,
                "permission_envelope_ref": APPROVAL_REF, "worktree": false,
                "harness": "native", "release_on_idle": true,
            })
        );
        assert_eq!(calls.first().unwrap()["method"], "session.create");
        let sends: Vec<_> = calls
            .iter()
            .filter(|call| call["method"] == "session.send")
            .collect();
        assert_eq!(sends.len(), 1, "{calls:?}");
        assert_eq!(
            sends[0]["params"],
            json!({"session_id": SESSION_ID, "text": PROMPT})
        );
    }
    harness.disconnect().await;
}

#[tokio::test]
async fn approved_mcp_start_rejects_raw_grants_and_conflicting_arguments_before_rpc() {
    let project = tempfile::tempdir().unwrap();
    let dir = folder(&project);
    let (endpoint, requests) = mock_daemon(created_session(&dir)).await;
    let mut harness = initialized(Harness::start(&endpoint).await).await;

    for (field, value) in [
        ("permission_envelope", json!({"id": "raw-grant"})),
        ("permission_envelope", json!("")),
        ("project_dir", json!(null)),
        ("project_dir", json!("relative/project")),
        ("environment", json!("another-environment")),
        ("subfolder", json!("nested")),
        ("worktree", json!(false)),
        ("read_only", json!(false)),
        ("caller_key", json!(true)),
        ("model", json!("another-model")),
        ("profile", json!("consul")),
        ("harness", json!("consul")),
    ] {
        let mut arguments = approved_start(&dir);
        arguments[field] = value;
        let reply = start_session(&mut harness, arguments).await;
        assert_refused(&reply);
        assert!(requests.lock().unwrap().is_empty(), "{field}: {reply}");
    }
    harness.disconnect().await;
}

#[tokio::test]
async fn unconfirmed_mcp_start_archives_without_dispatching_the_prompt() {
    let project = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let dir = folder(&project);
    for (field, value) in [
        ("permission_envelope_id", None),
        ("permission_envelope_id", Some(json!(""))),
        ("caller_key", Some(json!(CALLER_KEY))),
        ("folders", Some(json!([folder(&other)]))),
        ("folders", Some(json!([dir, folder(&other)]))),
        ("worktrees", None),
        (
            "worktrees",
            Some(json!([{
                "folder": dir, "path": folder(&other), "branch": "imperium/test", "repo": dir,
            }])),
        ),
    ] {
        let mut created = created_session(&dir);
        created["permission_envelope_id"] = json!(ENVELOPE_ID);
        match value {
            Some(value) => created[field] = value,
            None => {
                created.as_object_mut().unwrap().remove(field);
            }
        }
        let (endpoint, requests) = mock_daemon(created).await;
        let mut harness = initialized(Harness::start(&endpoint).await).await;

        let reply = start_session(&mut harness, approved_start(&dir)).await;
        assert_refused(&reply);
        harness.disconnect().await;

        let calls = requests.lock().unwrap();
        assert_eq!(calls.len(), 2, "{field}: {calls:?}");
        assert_eq!(calls[0]["method"], "session.create");
        assert!(create_params(&calls).get("caller_key").is_none());
        assert_eq!(calls[1]["method"], "session.control");
        assert_eq!(
            calls[1]["params"],
            json!({"session_id": SESSION_ID, "action": "archive"})
        );
    }
}

#[tokio::test]
async fn ordinary_mcp_start_still_requests_caller_authority_and_sends_a_prompt() {
    let project = tempfile::tempdir().unwrap();
    let dir = folder(&project);
    let mut created = created_session(&dir);
    created["caller_key"] = json!(CALLER_KEY);
    let (endpoint, requests) = mock_daemon(created).await;
    let mut harness = initialized(Harness::start(&endpoint).await).await;

    let reply = start_session(&mut harness, json!({"project_dir": dir, "prompt": PROMPT})).await;
    let started = tool_json(&reply);
    assert_eq!(started["session_id"], SESSION_ID);
    assert_eq!(started["profile"], "consul");
    assert!(started.get("permission_envelope_id").is_none(), "{started}");
    assert!(!reply.to_string().contains(CALLER_KEY), "{reply}");

    {
        let calls = requests.lock().unwrap();
        assert_eq!(calls.first().unwrap()["method"], "harnesses.list");
        assert_eq!(
            create_params(&calls),
            &json!({
                "project_dir": dir, "temporary_environment": true, "caller_key": true,
                "release_on_idle": true,
            })
        );
        assert!(
            calls.iter().any(|call| call["method"] == "session.send"),
            "{calls:?}"
        );
    }
    harness.disconnect().await;
}

#[tokio::test]
async fn a_lost_approval_create_reply_is_never_retried_or_followed_by_a_prompt() {
    let project = tempfile::tempdir().unwrap();
    let dir = folder(&project);
    let mut created = created_session(&dir);
    created["permission_envelope_id"] = json!(ENVELOPE_ID);
    let (endpoint, requests) = mock_daemon(created).await;
    let relay = relay(&endpoint).await;
    let client = Client::connect(&relay.endpoint, this_peer()).await.unwrap();
    let reconnect = through_relay(&relay);
    let (mine, theirs) = tokio::io::duplex(1 << 20);
    let (input, output) = tokio::io::split(theirs);
    let server = tokio::spawn(async move {
        serve_reconnecting_with(client, reconnect, quick(), BufReader::new(input), output)
            .await
            .unwrap();
    });
    let (read, writer) = tokio::io::split(mine);
    let mut harness = initialized(Harness {
        writer,
        lines: BufReader::new(read).lines(),
        next_id: 1,
        token: endpoint.token,
        server,
    })
    .await;
    *relay.lose.lock().unwrap() = Some("session.create".into());

    let reply = start_session(&mut harness, approved_start(&dir)).await;
    assert_refused(&reply);
    // A later call succeeds after reconnection, so the absence of another create is
    // observed across a working reconnection as well as on the original connection.
    harness.ok("list_sessions", json!({})).await;
    harness.disconnect().await;

    let calls = requests.lock().unwrap();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0]["method"], "session.create");
    assert_eq!(calls[1]["method"], "session.list");
}
