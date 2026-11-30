//! The `imperium` endpoint kind's client against the fake gateway (cloud plan 1.1, stage C2):
//! request ids and their reuse, the `409` cases, the error mapping, the charged cost, and the
//! key going to the Imperium host only.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use imperium_api::{BillingCurrency, Charged, ChatMessage, Effort, ToolSpec};
use imperium_cloud_api::currency::Currency;
use imperium_cloud_api::error::Charge;
use imperium_cloud_api::policy::{DataPolicy, RequestId};
use imperium_cloud_fake::{ChatFailure, FakeCloud, IdState, MidStreamKind, Recorded};
use imperium_models::{
    ChatClient, ChatRequest, CloudFailureKind, Completion, Endpoint, ImperiumClient,
    ImperiumOptions, ModelError,
};
use serde_json::{Value, json};

const MODEL: &str = "anthropic/claude-test";

/// A fake whose address the client may treat as the Imperium host (the test seam).
async fn fake() -> FakeCloud {
    let fake = FakeCloud::start().await;
    imperium_api::cloud_host::allow_test_origin(&fake.url());
    fake
}

/// A fake that was never named the Imperium host. Origins are allowed for the life of the process
/// and a dropped fake's port may come back, so one that was allowed is not used.
async fn stranger() -> FakeCloud {
    for _ in 0..50 {
        let fake = FakeCloud::start().await;
        if !imperium_api::cloud_host::is_cloud_host(&fake.url()) {
            return fake;
        }
    }
    panic!("no unallowed port");
}

fn endpoint(fake: &FakeCloud) -> Endpoint {
    Endpoint {
        base_url: format!("{}/v1", fake.url()),
        api_key: Some(fake.test_key().expose_secret().to_string()),
    }
}

/// Ids `…0001`, `…0002`, … so a test knows each call's id in advance.
fn numbered_ids() -> Arc<dyn Fn() -> RequestId + Send + Sync> {
    let next = AtomicU64::new(0);
    Arc::new(move || {
        RequestId::from_parts(
            1_700_000_000_000,
            u128::from(next.fetch_add(1, Ordering::SeqCst) + 1),
        )
    })
}

fn id(n: u128) -> RequestId {
    RequestId::from_parts(1_700_000_000_000, n)
}

fn quick() -> ImperiumOptions {
    ImperiumOptions {
        in_flight_wait: Duration::from_millis(600),
        longest_backoff: Duration::from_millis(40),
        default_backoff: Duration::from_millis(40),
        dropped_backoff: Duration::from_millis(20),
        ids: numbered_ids(),
        ..ImperiumOptions::default()
    }
}

fn client(fake: &FakeCloud, options: ImperiumOptions) -> ImperiumClient {
    ImperiumClient::with_options(endpoint(fake), options)
}

async fn ask(
    client: &ImperiumClient,
    tools: &[ToolSpec],
    effort: Option<Effort>,
) -> Result<Completion, ModelError> {
    client
        .stream(
            ChatRequest {
                model: MODEL,
                messages: &[ChatMessage::user("hi")],
                tools,
                slot: None,
                max_tokens: Some(100),
                effort,
            },
            &mut |_| {},
        )
        .await
}

fn chat_requests(fake: &FakeCloud) -> Vec<Recorded> {
    fake.requests_to("/v1/chat/completions")
}

fn request_id_of(request: &Recorded) -> String {
    request
        .header("imperium-request-id")
        .expect("every call carries an id")
        .to_string()
}

fn charge(micro: i64) -> Charge {
    Charge {
        cost_micro: micro,
        currency: Currency::Usd,
    }
}

fn usd(micro: i64) -> Charged {
    Charged {
        micro,
        currency: BillingCurrency::Usd,
    }
}

fn cloud_failure(error: &ModelError) -> &imperium_models::CloudFailure {
    match error {
        ModelError::Cloud(failure) => failure,
        other => panic!("expected a gateway failure, got {other:?}"),
    }
}

#[tokio::test]
async fn a_call_streams_text_with_its_ids_and_the_gateways_charge() {
    let fake = fake().await;
    let mut options = quick();
    options.data_policy = Some(DataPolicy::Zdr);
    let client = client(&fake, options);
    let mut streamed = String::new();
    let completion = client
        .stream(
            ChatRequest {
                model: MODEL,
                messages: &[ChatMessage::user("hi")],
                tools: &[],
                slot: None,
                max_tokens: None,
                effort: None,
            },
            &mut |text| streamed.push_str(text),
        )
        .await
        .unwrap();
    assert_eq!(streamed, "Hello from the Imperium fake.");
    assert_eq!(completion.text, streamed);
    // The ledger's charge, not a price lookup.
    assert_eq!(completion.usage.unwrap().charged, Some(usd(1_500)));
    assert_eq!(completion.usage.unwrap().prompt_tokens, 12);

    let requests = chat_requests(&fake);
    assert_eq!(requests.len(), 1);
    let sent = &requests[0];
    assert_eq!(request_id_of(sent), id(1).to_string());
    assert!(RequestId::parse(&request_id_of(sent)).is_ok());
    assert_eq!(sent.header("imperium-data-policy"), Some("zdr"));
    // The Authorization header carries the key (the recorder shows it redacted).
    assert!(
        sent.header("authorization")
            .unwrap()
            .starts_with("Bearer imk_test_")
    );
    let body: Value = sent.json().unwrap();
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"], json!({"include_usage": true}));
    assert!(body.get("max_tokens").is_none());
}

#[tokio::test]
async fn a_call_runs_a_tool_and_sends_effort_max_intact() {
    let fake = fake().await;
    let client = client(&fake, quick());
    let tools = [ToolSpec {
        name: "read_file".into(),
        description: "Reads a file".into(),
        parameters: json!({"type": "object"}),
    }];
    let completion = ask(&client, &tools, Some(Effort::Max)).await.unwrap();
    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.tool_calls[0].function.name, "read_file");
    assert_eq!(
        completion.tool_calls[0].function.arguments,
        r#"{"input":"test"}"#
    );
    let body: Value = chat_requests(&fake)[0].json().unwrap();
    assert_eq!(body["reasoning"], json!({"effort": "max"}));
    assert!(body.get("reasoning_effort").is_none());
    assert!(body.get("thinking").is_none());
    assert_eq!(body["tools"][0]["function"]["name"], "read_file");
    for effort in Effort::ALL {
        fake.clear_requests();
        ask(&client, &[], Some(effort)).await.unwrap();
        let body: Value = chat_requests(&fake)[0].json().unwrap();
        assert_eq!(body["reasoning"]["effort"], effort.as_str());
    }
}

/// A connection dropped before any response is retried with the same id; a failure that was
/// received (`502`, `503`, `429`) is returned, and the next call uses a new id.
#[tokio::test]
async fn a_dropped_connection_reuses_the_id_and_a_received_5xx_does_not() {
    let fake = fake().await;
    let upstream = fake.url().trim_start_matches("http://").to_string();
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_origin = format!("http://{}", proxy.local_addr().unwrap());
    imperium_api::cloud_host::allow_test_origin(&proxy_origin);
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut connections = 0;
        loop {
            let Ok((mut client, _)) = proxy.accept().await else {
                return;
            };
            connections += 1;
            if connections == 1 {
                // Read the request, then hang up without a word.
                let mut buffer = vec![0u8; 16_384];
                let read = client.read(&mut buffer).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buffer[..read]).to_lowercase();
                let id = text
                    .lines()
                    .find_map(|line| line.strip_prefix("imperium-request-id: "))
                    .unwrap_or_default()
                    .trim()
                    .to_uppercase();
                log.lock().unwrap().push(id);
                drop(client);
                continue;
            }
            let upstream = upstream.clone();
            tokio::spawn(async move {
                if let Ok(mut gateway) = tokio::net::TcpStream::connect(upstream).await {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut gateway).await;
                }
            });
        }
    });
    let client = ImperiumClient::with_options(
        Endpoint {
            base_url: format!("{proxy_origin}/v1"),
            api_key: Some(fake.test_key().expose_secret().to_string()),
        },
        quick(),
    );
    let completion = ask(&client, &[], None).await.unwrap();
    assert_eq!(completion.text, "Hello from the Imperium fake.");
    // The gateway saw the retry only; both tries carried the same id.
    let requests = chat_requests(&fake);
    assert_eq!(requests.len(), 1);
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        [request_id_of(&requests[0])]
    );
    assert_eq!(request_id_of(&requests[0]), id(1).to_string());

    // A received 5xx or 429 is returned as it is; the next call is a new call with a new id.
    let plain = ImperiumClient::with_options(
        endpoint(&fake),
        ImperiumOptions {
            ids: Arc::new(|| id(50)),
            ..quick()
        },
    );
    for (failure, status, wait) in [
        (ChatFailure::ProviderError, 502, None),
        (ChatFailure::Unavailable, 503, Some(1)),
        (
            ChatFailure::RateLimited {
                retry_after_secs: 7,
            },
            429,
            Some(7),
        ),
    ] {
        fake.clear_requests();
        fake.script_chat(failure);
        let error = ask(&plain, &[], None).await.unwrap_err();
        match &error {
            ModelError::Status {
                status: got,
                retry_after_s,
                ..
            } => {
                assert_eq!(*got, status);
                assert_eq!(*retry_after_s, wait);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            chat_requests(&fake).len(),
            1,
            "{status} is not retried here"
        );
    }
}

#[tokio::test]
async fn consecutive_calls_use_new_ids_so_a_retry_after_a_5xx_is_a_new_call() {
    let fake = fake().await;
    let client = client(&fake, quick());
    fake.script_chat(ChatFailure::ProviderError);
    assert!(ask(&client, &[], None).await.is_err());
    // What the engine's retry does: call again.
    ask(&client, &[], None).await.unwrap();
    let ids: Vec<String> = chat_requests(&fake).iter().map(request_id_of).collect();
    assert_eq!(ids, [id(1).to_string(), id(2).to_string()]);
}

/// An in-flight `409` is asked again with the same id after a back-off until it resolves; it
/// resolved as charged, so the charge comes back as a charged conflict for the caller to book.
#[tokio::test]
async fn an_in_flight_conflict_is_waited_out_with_the_same_id() {
    let fake = Arc::new(fake().await);
    let client = client(&fake, quick());
    fake.script_request_id(fake.test_key(), id(1).as_str(), IdState::InFlight);
    let resolver = Arc::clone(&fake);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        resolver.script_request_id(
            resolver.test_key(),
            id(1).as_str(),
            IdState::Charged(charge(7_000)),
        );
    });
    let error = ask(&client, &[], None).await.unwrap_err();
    let ids: Vec<String> = chat_requests(&fake).iter().map(request_id_of).collect();
    assert!(
        ids.len() >= 3 && ids.iter().all(|seen| *seen == id(1).to_string()),
        "asked again with the same id: {ids:?}"
    );
    assert_eq!(
        cloud_failure(&error).kind,
        CloudFailureKind::ChargedConflict
    );
    assert_eq!(error.charged(), Some(usd(7_000)));
}

#[tokio::test]
async fn an_in_flight_conflict_that_never_resolves_loses_the_result_after_the_wait() {
    let fake = fake().await;
    let mut options = quick();
    options.in_flight_wait = Duration::from_millis(250);
    let client = client(&fake, options);
    fake.script_request_id(fake.test_key(), id(1).as_str(), IdState::InFlight);
    let error = ask(&client, &[], None).await.unwrap_err();
    let failure = cloud_failure(&error);
    assert_eq!(failure.kind, CloudFailureKind::ResultLost);
    assert!(failure.message.contains("result was lost"), "{failure:?}");
    assert!(failure.message.contains("charge is pending"), "{failure:?}");
    let sent = chat_requests(&fake);
    assert!(sent.len() >= 2, "it did wait and ask again");
    assert!(
        sent.iter()
            .all(|request| request_id_of(request) == id(1).to_string())
    );
}

/// A charged `409` is not retried by the client: it comes back carrying the charge, for the
/// caller to book and to check its budgets before it calls again (which is a new call, with a
/// new id).
#[tokio::test]
async fn a_charged_conflict_returns_the_charge_and_the_next_call_has_a_new_id() {
    let fake = fake().await;
    let client = client(&fake, quick());
    fake.script_request_id(
        fake.test_key(),
        id(1).as_str(),
        IdState::Charged(charge(4_200)),
    );
    let error = ask(&client, &[], None).await.unwrap_err();
    assert_eq!(
        cloud_failure(&error).kind,
        CloudFailureKind::ChargedConflict
    );
    assert!(error.is_charged_conflict());
    assert_eq!(error.charged(), Some(usd(4_200)));
    assert!(!error.cost_unknown());
    assert_eq!(
        chat_requests(&fake).len(),
        1,
        "the client made no second request"
    );
    let completion = ask(&client, &[], None).await.unwrap();
    let ids: Vec<String> = chat_requests(&fake).iter().map(request_id_of).collect();
    assert_eq!(ids, [id(1).to_string(), id(2).to_string()]);
    assert_eq!(completion.usage.unwrap().charged, Some(usd(1_500)));
}

/// A raw server answering every chat request with `status` and `body`.
async fn answering(status: u16, body: &'static str, hits: Arc<AtomicU64>) -> Endpoint {
    use axum::routing::post;
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        post(move || {
            hits.fetch_add(1, Ordering::SeqCst);
            async move {
                (
                    axum::http::StatusCode::from_u16(status).unwrap(),
                    [("content-type", "application/json")],
                    body,
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    imperium_api::cloud_host::allow_test_origin(&origin);
    tokio::spawn(async move { axum::serve(listener, app).await });
    let key = imperium_cloud_api::key::ApiKey::from_body(
        imperium_cloud_api::key::KeyKind::Test,
        "abcdefghijklmnopqrstuvwxyz012345",
    )
    .unwrap();
    Endpoint {
        base_url: format!("{origin}/v1"),
        api_key: Some(key.expose_secret().to_string()),
    }
}

/// A charged `409` whose charge cannot be read (no charge, or a currency this client does not
/// know) is not dropped: it is still a charged conflict, booked as a cost-unknown event.
#[tokio::test]
async fn a_charged_conflict_with_an_unreadable_charge_is_booked_as_cost_unknown() {
    for body in [
        r#"{"error":{"code":"request_charged","message":"charged"}}"#,
        r#"{"error":{"code":"request_charged","message":"charged","charge":{"cost_micro":5,"currency":"EUR"}}}"#,
    ] {
        let hits = Arc::new(AtomicU64::new(0));
        let client =
            ImperiumClient::with_options(answering(409, body, hits.clone()).await, quick());
        let error = ask(&client, &[], None).await.unwrap_err();
        assert!(error.is_charged_conflict(), "{body}");
        assert_eq!(error.charged(), None, "{body}");
        assert!(error.cost_unknown(), "{body}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}

/// A stream that breaks after the answer began (here, a malformed event) is a charged failure of
/// unknown cost, not a plain decode error.
#[tokio::test]
async fn a_decode_error_after_the_stream_began_is_a_charge_of_unknown_cost() {
    let endpoint = answering(
        200,
        "data: {not json

",
        Arc::new(AtomicU64::new(0)),
    )
    .await;
    let client = ImperiumClient::with_options(endpoint, quick());
    let error = ask(&client, &[], None).await.unwrap_err();
    assert_eq!(cloud_failure(&error).kind, CloudFailureKind::Failed);
    assert!(error.cost_unknown());
}

/// The client never follows a redirect: a `307` would resend the prompt body and the key to
/// wherever it points. The registry's client does not either, whatever HTTP client it is given.
#[tokio::test]
async fn a_redirect_is_not_followed() {
    use axum::routing::post;
    let landed = Arc::new(AtomicU64::new(0));
    let hits = Arc::clone(&landed);
    let target = axum::Router::new().route(
        "/v1/chat/completions",
        post(move || {
            hits.fetch_add(1, Ordering::SeqCst);
            async { "landed" }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_url = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    tokio::spawn(async move { axum::serve(listener, target).await });
    let source = axum::Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let location = target_url.clone();
            async move {
                (
                    axum::http::StatusCode::TEMPORARY_REDIRECT,
                    [("location", location)],
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    imperium_api::cloud_host::allow_test_origin(&origin);
    tokio::spawn(async move { axum::serve(listener, source).await });
    let key = imperium_cloud_api::key::ApiKey::from_body(
        imperium_cloud_api::key::KeyKind::Test,
        "abcdefghijklmnopqrstuvwxyz012345",
    )
    .unwrap();
    let endpoint = Endpoint {
        base_url: format!("{origin}/v1"),
        api_key: Some(key.expose_secret().to_string()),
    };
    // Built through the registry with an HTTP client that would follow redirects.
    let clients = imperium_models::ChatClients::default();
    let client = clients
        .build("imperium", &reqwest::Client::new(), endpoint)
        .unwrap();
    let error = client
        .stream(
            ChatRequest {
                model: MODEL,
                messages: &[ChatMessage::user("hi")],
                tools: &[],
                slot: None,
                max_tokens: None,
                effort: None,
            },
            &mut |_| {},
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, ModelError::Status { status: 307, .. }),
        "{error:?}"
    );
    assert_eq!(
        landed.load(Ordering::SeqCst),
        0,
        "the redirect target saw nothing"
    );
}

#[tokio::test]
async fn a_402_is_a_budget_stop_and_the_other_refusals_are_never_retried() {
    let fake = fake().await;
    let client = client(&fake, quick());
    for (failure, kind, words) in [
        (
            ChatFailure::InsufficientBalance,
            CloudFailureKind::BudgetStop,
            "balance or a spending cap",
        ),
        (
            ChatFailure::CapExceeded,
            CloudFailureKind::BudgetStop,
            "Daily",
        ),
        (
            ChatFailure::Unauthorized,
            CloudFailureKind::KeyRevoked,
            "sign in again",
        ),
        (
            ChatFailure::Forbidden,
            CloudFailureKind::PolicyRefused,
            "data policy",
        ),
        (
            ChatFailure::NoRoute,
            CloudFailureKind::PolicyRefused,
            "data policy",
        ),
    ] {
        fake.clear_requests();
        fake.script_chat(failure);
        let error = ask(&client, &[], None).await.unwrap_err();
        let got = cloud_failure(&error);
        assert_eq!(got.kind, kind, "{failure:?}");
        assert!(got.message.contains(words), "{failure:?}: {}", got.message);
        assert_eq!(error.is_budget_stop(), kind == CloudFailureKind::BudgetStop);
        assert!(
            !error.is_usage_limit(),
            "{failure:?} is no reason to wait and retry"
        );
        assert_eq!(chat_requests(&fake).len(), 1, "{failure:?} was sent once");
    }
}

#[tokio::test]
async fn a_mid_stream_failure_is_charged_and_reports_it() {
    let fake = fake().await;
    let client = client(&fake, quick());
    fake.script_chat(ChatFailure::MidStream {
        after_chunks: 2,
        kind: MidStreamKind::ErrorEvent,
    });
    let mut streamed = String::new();
    let error = client
        .stream(
            ChatRequest {
                model: MODEL,
                messages: &[ChatMessage::user("hi")],
                tools: &[],
                slot: None,
                max_tokens: None,
                effort: None,
            },
            &mut |text| streamed.push_str(text),
        )
        .await
        .unwrap_err();
    assert_eq!(cloud_failure(&error).kind, CloudFailureKind::Failed);
    assert_eq!(error.charged(), Some(usd(1_500)));
    assert!(error.to_string().contains("full hold"), "{error}");
    assert_eq!(
        chat_requests(&fake).len(),
        1,
        "a received failure is not retried by the client"
    );
}

/// A key with a wrong checksum is refused before any request; so is a missing one.
#[tokio::test]
async fn a_bad_key_is_refused_before_any_request() {
    let fake = fake().await;
    let good = fake.test_key().expose_secret().to_string();
    let mut wrong = good.clone();
    let last = wrong.pop().unwrap();
    wrong.push(if last == 'A' { 'B' } else { 'A' });
    for key in [Some(wrong), Some("not-a-key".to_string()), None] {
        let client = ImperiumClient::with_options(
            Endpoint {
                base_url: format!("{}/v1", fake.url()),
                api_key: key.clone(),
            },
            quick(),
        );
        let error = ask(&client, &[], None).await.unwrap_err();
        assert_eq!(
            cloud_failure(&error).kind,
            CloudFailureKind::NotSent,
            "{key:?}"
        );
    }
    assert!(fake.requests().is_empty(), "nothing reached the gateway");
}

/// T9: the key goes only to the built-in host over TLS. A fake whose address was never named the
/// Imperium host, or plain HTTP to the real one, receives nothing.
#[tokio::test]
async fn a_changed_base_url_sends_nothing_and_no_key() {
    let stranger = stranger().await;
    for base_url in [
        format!("{}/v1", stranger.url()),
        "http://api.imperium-cloud.invalid/v1".to_string(),
        "https://api.imperium-cloud.invalid.evil.example/v1".to_string(),
    ] {
        let client = ImperiumClient::with_options(
            Endpoint {
                base_url: base_url.clone(),
                api_key: Some(stranger.test_key().expose_secret().to_string()),
            },
            quick(),
        );
        let error = ask(&client, &[], None).await.unwrap_err();
        assert_eq!(
            cloud_failure(&error).kind,
            CloudFailureKind::NotSent,
            "{base_url}"
        );
    }
    assert!(
        stranger.requests().is_empty(),
        "no request, so no key, reached it"
    );
}

/// A `200` stream whose usage carries a cost in a currency this client cannot read, or no usage
/// at all, left the charge unknown: it is marked, never read as free.
#[tokio::test]
async fn a_successful_stream_with_no_readable_charge_is_marked_cost_unknown() {
    let hello = r#"data: {"choices":[{"delta":{"content":"hi"}}]}"#;
    let bodies: [&'static str; 3] = [
        Box::leak(
            format!(
                "{hello}\n\ndata: {}\n\ndata: [DONE]\n\n",
                r#"{"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":1,"cost_micro":5,"currency":"EUR"}}"#
            )
            .into_boxed_str(),
        ),
        Box::leak(format!("{hello}\n\ndata: [DONE]\n\n").into_boxed_str()),
        Box::leak(
            format!(
                "{hello}\n\ndata: {}\n\ndata: [DONE]\n\n",
                r#"{"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#
            )
            .into_boxed_str(),
        ),
    ];
    for body in bodies {
        let endpoint = answering(200, body, Arc::new(AtomicU64::new(0))).await;
        let client = ImperiumClient::with_options(endpoint, quick());
        let completion = ask(&client, &[], None).await.unwrap();
        let usage = completion.usage.expect("usage is always present");
        assert_eq!(usage.charged, None, "{body}");
        assert!(usage.cost_unknown, "{body}");
        assert_eq!(usage.cost(None), None, "unknown is not zero: {body}");
    }
    // A readable charge is not marked.
    let fake = fake().await;
    let client = client(&fake, quick());
    let usage = ask(&client, &[], None).await.unwrap().usage.unwrap();
    assert!(!usage.cost_unknown);
    assert_eq!(usage.charged, Some(usd(1_500)));
}
