//! The `imperium` endpoint kind through the daemon (cloud plan 1.1 and 1.5, stage C2): a session
//! on `imperium:` runs against the fake gateway, budgets count the gateway's charge, the key
//! goes only to the locked host, and with no `imperium` endpoint nothing connects (G1).

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, StatusCode};
use axum::routing::post;
use imperium_config::{CloudSecret, CloudSecrets, MemorySecrets, SecretStore};
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

const MODEL: &str = "anthropic/claude-test";

/// Forwards to the fake without the tools a session always offers (the fake answers a request
/// that offers tools with a call to the first one), keeping headers and the answer.
async fn pass_through(upstream: String) -> String {
    let http = reqwest::Client::new();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, body: Bytes| {
            let (http, upstream) = (http.clone(), upstream.clone());
            async move {
                let mut json: Value = serde_json::from_slice(&body).unwrap();
                json.as_object_mut().unwrap().remove("tools");
                let mut request = http
                    .post(format!("{upstream}/v1/chat/completions"))
                    .body(json.to_string());
                for (name, value) in &headers {
                    if !matches!(name.as_str(), "host" | "content-length") {
                        request = request.header(name, value);
                    }
                }
                let reply = request.send().await.unwrap();
                let status = StatusCode::from_u16(reply.status().as_u16()).unwrap();
                let mut out = HeaderMap::new();
                for (name, value) in reply.headers() {
                    if matches!(name.as_str(), "content-type" | "retry-after") {
                        out.insert(
                            HeaderName::from_bytes(name.as_str().as_bytes()).unwrap(),
                            value.clone(),
                        );
                    }
                }
                (status, out, reply.bytes().await.unwrap())
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    origin
}

/// A plain model server that answers "Done." and counts nothing: the daemon's default model in
/// the tests that have no `imperium` endpoint.
async fn plain_model() -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let text = json!({"choices":[{"delta":{"content":"Done."}}]});
            let usage = json!({"choices":[],"usage":{"prompt_tokens":6,"completion_tokens":4}});
            (
                [("content-type", "text/event-stream")],
                format!("data: {text}\n\ndata: {usage}\n\ndata: [DONE]\n\n"),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

struct Daemon {
    state: Arc<DaemonState>,
    connection: Connection,
    warnings: Vec<String>,
    secrets: Arc<MemorySecrets>,
    _home: tempfile::TempDir,
}

fn daemon(config: &str, key: Option<&str>) -> Daemon {
    let home = tempfile::tempdir().unwrap();
    let paths = imperium_config::Paths::under(home.path());
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        format!("{config}\n[workflow]\nenabled = false\n[memory]\nenabled = false\n"),
    )
    .unwrap();
    let loaded = imperium_config::load(&paths, None, Vec::new()).unwrap();
    let warnings = loaded.warnings().to_vec();
    let settings = loaded.settings().unwrap();
    let secrets = Arc::new(MemorySecrets::new());
    if let Some(key) = key {
        CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
            .store(CloudSecret::Key, key)
            .unwrap();
    }
    let state = DaemonState::with_secrets(paths, settings, None, secrets.clone());
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(&state));
    call(
        &mut connection,
        1,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 6}}),
    );
    Daemon {
        state,
        connection,
        warnings,
        secrets,
        _home: home,
    }
}

fn call(connection: &mut Connection, id: i64, method: &str, params: Value) -> Value {
    let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    let handled = connection.handle_text(&frame.to_string());
    let Some(Response { outcome, .. }) = handled.response else {
        panic!("no immediate reply to {method}");
    };
    match outcome {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{method}: {error:?}"),
    }
}

async fn run_turn(daemon: &mut Daemon, id: i64) {
    let created = call(&mut daemon.connection, id, "session.create", json!({}));
    let session_id = created["session_id"].as_str().unwrap().to_string();
    let session = daemon.state.session(&session_id).unwrap();
    let mut events = session.subscribe();
    call(
        &mut daemon.connection,
        id + 1,
        "session.send",
        json!({"session_id": session_id, "text": "say hello"}),
    );
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends within 30 s");
}

fn cloud_config(origin: &str, extra: &str) -> String {
    format!(
        "[models]\ndefault = \"imperium:{MODEL}\"\n[endpoints.imperium]\nkind = \"imperium\"\n\
         base_url = \"{origin}/v1\"\n{extra}"
    )
}

/// A session on `imperium:` through the daemon: the key comes from the secret store (through
/// `CloudSecrets` only), the usage and the budget count the gateway's charge, and a price on the
/// row is ignored with a warning.
#[tokio::test]
async fn a_session_runs_on_the_gateway_and_budgets_count_its_charge() {
    let fake = imperium_cloud_fake::FakeCloud::start().await;
    let origin = pass_through(fake.url()).await;
    imperium_api::cloud_host::allow_test_origin(&origin);
    let config = cloud_config(
        &origin,
        "[endpoints.imperium.pricing]\n\"anthropic/claude-test\" = { input_usd_per_mtok = 1000.0, output_usd_per_mtok = 1000.0 }\n\
         [budgets]\nlimits = [{ id = \"cloud\", scope = \"endpoint\", target = \"imperium\", window = \"daily\", cost_usd = 1.0, action = \"warn\" }]\n",
    );
    let mut daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    assert!(
        daemon
            .warnings
            .iter()
            .any(|warning| warning.contains("pricing is ignored")),
        "{:?}",
        daemon.warnings
    );
    // The general store cannot read the key; the cloud handle can.
    assert!(daemon.secrets.load(&CloudSecret::Key.name()).is_err());
    run_turn(&mut daemon, 2).await;
    let charged = fake.charges();
    assert_eq!(charged.len(), 1);
    assert_eq!(charged[0].1.cost_micro, 1_500);
    // The budget counts the 1,500 micro-units, not the configured 1000-per-Mtok price.
    let status = loop {
        let status = call(&mut daemon.connection, 9, "budgets.get", json!({}));
        if status["status"][0]["cost_usd_used"].as_f64() == Some(0.0015) {
            break status;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(status["status"][0]["budget"]["target"], "imperium");
    let usage = call(
        &mut daemon.connection,
        10,
        "budgets.usage",
        json!({"days": 1}),
    );
    assert_eq!(usage["endpoints"][0]["key"], "imperium");
    let request = &fake.requests_to("/v1/chat/completions")[0];
    assert!(request.header("imperium-request-id").is_some());
}

/// G1: with the built-in host pointed at a recording fake and no `imperium` endpoint, a full
/// session records no connection, whatever else is in the secret store.
#[tokio::test]
async fn with_no_imperium_endpoint_a_full_session_connects_to_nothing() {
    let fake = imperium_cloud_fake::FakeCloud::start().await;
    imperium_api::cloud_host::allow_test_origin(&fake.url());
    let url = plain_model().await;
    let config =
        format!("[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n");
    // Even a stored key is never read or sent without the endpoint.
    let mut daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    run_turn(&mut daemon, 2).await;
    assert!(daemon.state.resolve_model(Some("imperium:x/y")).is_err());
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());
}

/// T9: a changed `base_url` sends no key and no request; plain HTTP to the real host is refused.
#[tokio::test]
async fn a_changed_base_url_sends_no_key() {
    let stranger = imperium_cloud_fake::FakeCloud::start().await; // never named the host
    let key = stranger.test_key().expose_secret().to_string();
    for url in [
        stranger.url(),
        "http://api.imperium-cloud.invalid".to_string(),
    ] {
        let daemon = daemon(&cloud_config(&url, ""), Some(&key));
        assert!(
            daemon
                .warnings
                .iter()
                .any(|w| w.contains("its key is left out")),
            "{:?}",
            daemon.warnings
        );
        assert!(
            daemon
                .state
                .resolve_model(Some(&format!("imperium:{MODEL}")))
                .is_err()
        );
    }
    assert!(stranger.requests().is_empty());
}

/// T9: an `openai` endpoint whose `api_key` names `imperium.cloud` is refused at load and sends
/// nothing.
#[tokio::test]
async fn an_openai_endpoint_naming_the_cloud_key_is_refused_and_sends_nothing() {
    let fake = imperium_cloud_fake::FakeCloud::start().await;
    let config = format!(
        "[models]\ndefault = \"router:m\"\n[endpoints.router]\nbase_url = \"{}/v1\"\n\
         api_key = {{ secret = \"imperium.cloud\" }}\n",
        fake.url()
    );
    let daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    assert!(
        daemon
            .warnings
            .iter()
            .any(|w| w.starts_with("endpoints.router is left out")),
        "{:?}",
        daemon.warnings
    );
    assert!(daemon.state.resolve_model(Some("router:m")).is_err());
    assert!(fake.requests().is_empty());
}
