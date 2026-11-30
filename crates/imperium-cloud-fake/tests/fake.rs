//! Behaviour of the fake itself: recording, scripting, and the flows the contract suite does not
//! drive through the scripting API.

use imperium_cloud_api::chat::{ChatChunk, ChatRequest, ChatResponse, StreamAssembler};
use imperium_cloud_api::currency::Currency;
use imperium_cloud_api::error::{Charge, ErrorBody, ErrorCode};
use imperium_cloud_api::key::KeyKind;
use imperium_cloud_api::oauth::{
    AuthorizeQuery, Callback, DeviceAuthorization, OAuthError, OAuthErrorCode, TokenRequest,
    TokenResponse, verifier_from_bytes,
};
use imperium_cloud_api::policy::DataPolicy;
use imperium_cloud_api::routes;
use imperium_cloud_api::sse::{StreamEvent, parse_stream};
use imperium_cloud_fake::{
    AuthorizeOutcome, ChatFailure, DeviceOutcome, FakeCloud, FakeConfig, IdState, MidStreamKind,
};
use reqwest::{Client, Response};

const MODEL: &str = "anthropic/claude-test";
const ID_A: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn client() -> Client {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

async fn chat(fake: &FakeCloud, request: &ChatRequest, extra: &[(&str, &str)]) -> Response {
    let mut builder = client()
        .post(format!("{}{}", fake.url(), routes::CHAT_COMPLETIONS))
        .bearer_auth(fake.test_key().expose_secret())
        .json(request);
    for (name, value) in extra {
        builder = builder.header(*name, *value);
    }
    builder.send().await.unwrap()
}

fn plain() -> ChatRequest {
    ChatRequest::user(MODEL, "hello")
}

async fn error_of(response: Response) -> (u16, ErrorBody) {
    let status = response.status().as_u16();
    (status, response.json().await.unwrap())
}

#[tokio::test]
async fn records_every_request_and_redacts_the_key() {
    let fake = FakeCloud::start().await;
    let response = chat(
        &fake,
        &plain().streaming(),
        &[
            ("Imperium-Request-Id", ID_A),
            ("Imperium-Data-Policy", "no_training"),
        ],
    )
    .await;
    assert_eq!(response.status(), 200);
    let _ = response.text().await.unwrap();
    client()
        .get(format!("{}{}", fake.url(), routes::MODELS))
        .send()
        .await
        .unwrap();

    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    let first = &requests[0];
    assert_eq!(first.method, "POST");
    assert_eq!(first.path, routes::CHAT_COMPLETIONS);
    assert_eq!(first.status, 200);
    assert_eq!(first.header("imperium-request-id"), Some(ID_A));
    assert_eq!(first.header("Imperium-Data-Policy"), Some("no_training"));
    let sent: ChatRequest = first.json().unwrap();
    assert!(sent.stream && sent.wants_usage_chunk());
    let shown = first.header("authorization").unwrap();
    let secret = fake.test_key().expose_secret();
    assert!(!shown.contains(secret), "the recorded header leaks the key");
    assert!(shown.starts_with("Bearer imk_test_..."), "{shown}");
    assert_eq!(
        requests[1].status, 401,
        "an unauthenticated call is refused"
    );
    assert_eq!(fake.requests_to(routes::MODELS).len(), 1);
    fake.clear_requests();
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn scripted_failures_are_taken_in_order_then_cleared() {
    let fake = FakeCloud::start().await;
    fake.script_chat(ChatFailure::Unauthorized);
    fake.script_chat(ChatFailure::CapExceeded);
    fake.script_chat(ChatFailure::Forbidden);
    fake.script_chat(ChatFailure::Unavailable);
    fake.script_chat(ChatFailure::RateLimited {
        retry_after_secs: 7,
    });
    let expected = [
        (401, ErrorCode::InvalidApiKey),
        (402, ErrorCode::CapExceeded),
        (403, ErrorCode::DataPolicyWidening),
        (503, ErrorCode::ServiceUnavailable),
        (429, ErrorCode::RateLimited),
    ];
    for (status, code) in expected {
        let response = chat(&fake, &plain(), &[]).await;
        if code == ErrorCode::RateLimited {
            assert_eq!(response.headers()["retry-after"], "7");
        }
        let (got, body) = error_of(response).await;
        assert_eq!((got, body.error.code), (status, code));
    }
    assert_eq!(chat(&fake, &plain(), &[]).await.status(), 200);
    assert_eq!(fake.charges().len(), 1, "failures are never charged");
}

#[tokio::test]
async fn reused_ids_meet_409_in_flight_and_charged() {
    let fake = FakeCloud::start().await;
    let charge = Charge {
        cost_micro: 4_242,
        currency: Currency::Usd,
    };
    fake.script_request_id(fake.test_key(), ID_A, IdState::InFlight);
    let response = chat(&fake, &plain(), &[("Imperium-Request-Id", ID_A)]).await;
    assert_eq!(response.headers()["retry-after"], "1");
    let (status, body) = error_of(response).await;
    assert_eq!((status, body.error.code), (409, ErrorCode::RequestInFlight));
    assert_eq!(body.error.charge, None);

    fake.script_request_id(fake.test_key(), ID_A, IdState::Charged(charge));
    let (status, body) =
        error_of(chat(&fake, &plain(), &[("Imperium-Request-Id", ID_A)]).await).await;
    assert_eq!((status, body.error.code), (409, ErrorCode::RequestCharged));
    assert_eq!(body.error.charge, Some(charge));
    assert_eq!(fake.balance(), 50_000_000, "a 409 never charges");
}

#[tokio::test]
async fn a_charged_request_id_is_remembered_per_key() {
    let fake = FakeCloud::start().await;
    let first = chat(&fake, &plain(), &[("Imperium-Request-Id", ID_A)]).await;
    assert_eq!(first.status(), 200);
    let usage = first.json::<ChatResponse>().await.unwrap().usage;
    let (status, body) =
        error_of(chat(&fake, &plain(), &[("Imperium-Request-Id", ID_A)]).await).await;
    assert_eq!(status, 409);
    assert_eq!(body.error.charge, Some(usage.charge()));
    assert_eq!(fake.charges().len(), 1);
}

#[tokio::test]
async fn streams_tool_calls_and_a_final_usage_chunk_in_the_account_currency() {
    let fake = FakeCloud::start_with(FakeConfig {
        currency: Currency::Aud,
        request_cost_micro: 2_500,
        ..FakeConfig::default()
    })
    .await;
    let mut request = plain().streaming();
    request.tools = serde_json::from_value(serde_json::json!([
        {"type": "function", "function": {"name": "read_file", "parameters": {"type": "object"}}}
    ]))
    .unwrap();
    let text = chat(&fake, &request, &[]).await.text().await.unwrap();
    let events = parse_stream(&text).unwrap();
    assert_eq!(events.last(), Some(&StreamEvent::Done));
    let mut assembler = StreamAssembler::new();
    let mut last: Option<ChatChunk> = None;
    for event in events {
        if let StreamEvent::Chunk(chunk) = event {
            assembler.push(&chunk);
            last = Some(chunk);
        }
    }
    let assembled = assembler.finish();
    assert_eq!(assembled.tool_calls[0].function.name, "read_file");
    assert_eq!(
        assembled.tool_calls[0].function.arguments,
        "{\"input\":\"test\"}"
    );
    let usage = last.unwrap().usage.expect("final usage chunk");
    assert_eq!((usage.cost_micro, usage.currency), (2_500, Currency::Aud));
    assert_eq!(fake.balance(), 50_000_000 - 2_500);
}

#[tokio::test]
async fn a_stream_without_include_usage_has_no_usage_chunk() {
    let fake = FakeCloud::start().await;
    let mut request = plain().streaming();
    request.stream_options = None;
    let text = chat(&fake, &request, &[]).await.text().await.unwrap();
    assert!(!text.contains("cost_micro"));
    assert!(text.ends_with("data: [DONE]\n\n"));
}

#[tokio::test]
async fn mid_stream_failure_as_an_error_event_and_as_a_dropped_connection() {
    let fake = FakeCloud::start().await;
    fake.script_chat(ChatFailure::MidStream {
        after_chunks: 2,
        kind: MidStreamKind::ErrorEvent,
    });
    let text = chat(
        &fake,
        &plain().streaming(),
        &[("Imperium-Request-Id", ID_A)],
    )
    .await
    .text()
    .await
    .unwrap();
    let events = parse_stream(&text).unwrap();
    assert!(
        matches!(events.last(), Some(StreamEvent::Error(body)) if body.error.code == ErrorCode::ProviderError)
    );
    assert!(!events.contains(&StreamEvent::Done));
    // The failure came after dispatch, so it is charged at the full hold, flagged estimated.
    let Some(StreamEvent::Error(body)) = events.last() else {
        panic!("no error event");
    };
    let charge = Charge {
        cost_micro: 1_500,
        currency: Currency::Usd,
    };
    assert_eq!(body.error.charge, Some(charge));
    assert!(body.error.estimated);
    assert_eq!(fake.charges().len(), 1);
    assert_eq!(fake.balance(), 50_000_000 - 1_500);
    // The id is spent: reusing it meets the charge.
    let (status, conflict) =
        error_of(chat(&fake, &plain(), &[("Imperium-Request-Id", ID_A)]).await).await;
    assert_eq!(
        (status, conflict.error.code),
        (409, ErrorCode::RequestCharged)
    );
    assert_eq!(conflict.error.charge, Some(charge));

    fake.script_chat(ChatFailure::MidStream {
        after_chunks: 1,
        kind: MidStreamKind::Disconnect,
    });
    let response = chat(&fake, &plain().streaming(), &[]).await;
    assert_eq!(response.status(), 200);
    assert!(
        response.bytes().await.is_err(),
        "the connection should drop mid-body"
    );
    // A dropped connection is charged as well.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(fake.charges().len(), 2);
}

#[tokio::test]
async fn policy_and_balance_checks_arise_naturally() {
    let fake = FakeCloud::start().await;
    // Weaker than the default: 403.
    let (status, body) =
        error_of(chat(&fake, &plain(), &[("Imperium-Data-Policy", "standard")]).await).await;
    assert_eq!(
        (status, body.error.code),
        (403, ErrorCode::DataPolicyWidening)
    );
    // A model with no zero-retention route under `zdr`: 451.
    let other = ChatRequest::user("openai/gpt-test", "hi");
    let (status, body) =
        error_of(chat(&fake, &other, &[("Imperium-Data-Policy", "zdr")]).await).await;
    assert_eq!(
        (status, body.error.code),
        (451, ErrorCode::NoRouteForPolicy)
    );
    // A model that only trains: 451 under the default policy.
    let training = ChatRequest::user("community/open-test", "hi");
    assert_eq!(chat(&fake, &training, &[]).await.status(), 451);
    // Unknown model: 404.
    let ghost = ChatRequest::user("x/ghost", "hi");
    assert_eq!(chat(&fake, &ghost, &[]).await.status(), 404);
    // Not enough balance for the hold: 402.
    fake.set_balance(10);
    let (status, body) = error_of(chat(&fake, &plain(), &[]).await).await;
    assert_eq!(
        (status, body.error.code),
        (402, ErrorCode::InsufficientBalance)
    );
    // The default can be changed for a test.
    fake.set_balance(1_000_000);
    fake.set_data_policy(DataPolicy::Standard);
    let training_ok = chat(&fake, &training, &[("Imperium-Data-Policy", "standard")]).await;
    assert_eq!(training_ok.status(), 200);
}

fn authorize_query(verifier: &str) -> AuthorizeQuery {
    AuthorizeQuery::new(
        "test",
        "http://127.0.0.1:50000/oauth/callback",
        "the-state",
        verifier,
    )
}

fn location_callback(reply: &Response) -> Callback {
    Callback::parse(reply.headers()["location"].to_str().unwrap())
}

async fn authorize(
    fake: &FakeCloud,
    query: &AuthorizeQuery,
    scenario: Option<&str>,
    key: bool,
) -> Response {
    let mut builder = client()
        .get(format!("{}{}", fake.url(), routes::OAUTH_AUTHORIZE))
        .query(&query.to_pairs());
    if key {
        builder = builder.bearer_auth(fake.test_key().expose_secret());
    }
    if let Some(scenario) = scenario {
        builder = builder.header("Imperium-Test-Scenario", scenario);
    }
    builder.send().await.unwrap()
}

#[tokio::test]
async fn authorization_code_flow_with_scripted_outcomes() {
    let fake = FakeCloud::start().await;
    let verifier = verifier_from_bytes(&[3; 32]);
    let query = authorize_query(&verifier);

    // A scripted wrong state, with no header at all (a real browser sends none).
    fake.script_authorize(AuthorizeOutcome::WrongState);
    let reply = authorize(&fake, &query, None, false).await;
    assert_eq!(reply.status(), 302);
    let Callback::Approved { state, .. } = location_callback(&reply) else {
        panic!("expected an approval");
    };
    assert_ne!(state, "the-state");

    // The scenario header is ignored without a test key: this still approves.
    let reply = authorize(&fake, &query, Some("oauth_deny"), false).await;
    assert!(
        matches!(location_callback(&reply), Callback::Approved { .. }),
        "an anonymous scenario header was honoured"
    );

    // Scripted denial.
    fake.script_authorize(AuthorizeOutcome::Deny);
    let reply = authorize(&fake, &query, None, false).await;
    assert_eq!(
        location_callback(&reply),
        Callback::Denied {
            error: "access_denied".into(),
            state: "the-state".into()
        }
    );

    // Approve, then exchange: wrong verifier fails, the right one is burned by then.
    let reply = authorize(&fake, &query, None, false).await;
    let Callback::Approved { code, .. } = location_callback(&reply) else {
        panic!("expected an approval");
    };
    let exchange = |verifier: String| {
        let request = TokenRequest::AuthorizationCode {
            code: code.clone(),
            redirect_uri: query.redirect_uri.clone(),
            code_verifier: verifier,
            client_id: "test".into(),
        };
        let url = format!("{}{}", fake.url(), routes::OAUTH_TOKEN);
        async move {
            client()
                .post(url)
                .form(&request.to_form())
                .send()
                .await
                .unwrap()
        }
    };
    let wrong = exchange(verifier_from_bytes(&[4; 32])).await;
    assert_eq!(wrong.status(), 400);
    assert_eq!(
        wrong.json::<OAuthError>().await.unwrap().error,
        OAuthErrorCode::InvalidGrant
    );
    assert_eq!(exchange(verifier.clone()).await.status(), 400);

    // A fresh approval exchanges cleanly and names the account.
    let reply = authorize(&fake, &query, None, false).await;
    let Callback::Approved { code: code2, .. } = location_callback(&reply) else {
        panic!("expected an approval");
    };
    let request = TokenRequest::AuthorizationCode {
        code: code2,
        redirect_uri: query.redirect_uri.clone(),
        code_verifier: verifier,
        client_id: "test".into(),
    };
    let reply = client()
        .post(format!("{}{}", fake.url(), routes::OAUTH_TOKEN))
        .form(&request.to_form())
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    let token: TokenResponse = reply.json().await.unwrap();
    assert_eq!(token.access_token.kind(), KeyKind::Test);
    assert_eq!(token.account.email, "tester@example.test");
    assert!(fake.key_is_active(&token.access_token));
    // The recorded token request holds the form, and the minted key is not in the recording.
    let recorded = fake.requests_to(routes::OAUTH_TOKEN);
    assert!(
        recorded
            .iter()
            .all(|r| !r.body.contains(token.access_token.expose_secret()))
    );
}

#[tokio::test]
async fn a_code_is_bound_to_its_client_id() {
    let fake = FakeCloud::start().await;
    let verifier = verifier_from_bytes(&[5; 32]);
    let query = authorize_query(&verifier);
    let reply = authorize(&fake, &query, None, false).await;
    let Callback::Approved { code, .. } = location_callback(&reply) else {
        panic!("expected an approval");
    };
    let request = TokenRequest::AuthorizationCode {
        code,
        redirect_uri: query.redirect_uri.clone(),
        code_verifier: verifier,
        client_id: "someone-else".into(),
    };
    let reply = client()
        .post(format!("{}{}", fake.url(), routes::OAUTH_TOKEN))
        .form(&request.to_form())
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 400);
    assert_eq!(
        reply.json::<OAuthError>().await.unwrap().error,
        OAuthErrorCode::InvalidGrant
    );
}

async fn device(fake: &FakeCloud) -> DeviceAuthorization {
    client()
        .post(format!("{}{}", fake.url(), routes::OAUTH_DEVICE_CODE))
        .form(&[("client_id", "test"), ("device_name", "unit-test")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn poll(fake: &FakeCloud, code: &str) -> Result<TokenResponse, OAuthErrorCode> {
    let request = TokenRequest::DeviceCode {
        device_code: code.to_string(),
        client_id: "test".into(),
    };
    let reply = client()
        .post(format!("{}{}", fake.url(), routes::OAUTH_TOKEN))
        .form(&request.to_form())
        .send()
        .await
        .unwrap();
    if reply.status() == 200 {
        Ok(reply.json().await.unwrap())
    } else {
        Err(reply.json::<OAuthError>().await.unwrap().error)
    }
}

#[tokio::test]
async fn device_flow_outcomes_with_a_zero_interval() {
    let fake = FakeCloud::start_with(FakeConfig {
        device_interval_secs: 0,
        slow_down_step_secs: 0,
        ..FakeConfig::default()
    })
    .await;
    // approve: pending, then a key.
    let auth = device(&fake).await;
    assert_eq!(auth.user_code.len(), 8);
    assert_eq!(
        poll(&fake, &auth.device_code).await.unwrap_err(),
        OAuthErrorCode::AuthorizationPending
    );
    let token = poll(&fake, &auth.device_code).await.unwrap();
    assert!(fake.key_is_active(&token.access_token));
    assert_eq!(
        poll(&fake, &auth.device_code).await.unwrap_err(),
        OAuthErrorCode::InvalidGrant
    );

    // deny
    fake.script_device(DeviceOutcome::Deny);
    let auth = device(&fake).await;
    assert_eq!(
        poll(&fake, &auth.device_code).await.unwrap_err(),
        OAuthErrorCode::AuthorizationPending
    );
    assert_eq!(
        poll(&fake, &auth.device_code).await.unwrap_err(),
        OAuthErrorCode::AccessDenied
    );

    // expire
    fake.script_device(DeviceOutcome::Expire);
    let auth = device(&fake).await;
    assert_eq!(
        poll(&fake, &auth.device_code).await.unwrap_err(),
        OAuthErrorCode::ExpiredToken
    );

    // slow_down: forced once, then approved.
    fake.script_device(DeviceOutcome::SlowDown);
    let auth = device(&fake).await;
    assert_eq!(
        poll(&fake, &auth.device_code).await.unwrap_err(),
        OAuthErrorCode::SlowDown
    );
    assert!(poll(&fake, &auth.device_code).await.is_ok());
}

#[tokio::test]
async fn polling_faster_than_the_interval_gets_slow_down() {
    let fake = FakeCloud::start_with(FakeConfig {
        device_interval_secs: 30,
        slow_down_step_secs: 5,
        ..FakeConfig::default()
    })
    .await;
    let auth = device(&fake).await;
    assert_eq!(auth.interval, 30);
    assert_eq!(
        poll(&fake, &auth.device_code).await.unwrap_err(),
        OAuthErrorCode::AuthorizationPending
    );
    assert_eq!(
        poll(&fake, &auth.device_code).await.unwrap_err(),
        OAuthErrorCode::SlowDown
    );
}

#[tokio::test]
async fn revoking_a_key_ends_it() {
    let fake = FakeCloud::start_with(FakeConfig {
        device_interval_secs: 0,
        ..FakeConfig::default()
    })
    .await;
    let auth = device(&fake).await;
    let _ = poll(&fake, &auth.device_code).await;
    let token = poll(&fake, &auth.device_code).await.unwrap();
    let key = token.access_token;
    let revoke = || {
        client()
            .post(format!("{}{}", fake.url(), routes::REVOKE_SELF))
            .bearer_auth(key.expose_secret())
            .send()
    };
    assert_eq!(revoke().await.unwrap().status(), 200);
    assert!(!fake.key_is_active(&key));
    assert_eq!(revoke().await.unwrap().status(), 401);
}

#[tokio::test]
async fn pushed_notices_and_the_usage_report_show_up() {
    let fake = FakeCloud::start().await;
    fake.push_notice(
        imperium_cloud_api::account::NoticeKind::NewDevice,
        "A new device key was created.",
    );
    chat(&fake, &plain(), &[]).await;
    let notices: imperium_cloud_api::account::NoticeList = client()
        .get(format!("{}{}", fake.url(), routes::NOTICES))
        .bearer_auth(fake.test_key().expose_secret())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(notices.notices[0].message, "A new device key was created.");
    let usage: imperium_cloud_api::account::UsageReport = client()
        .get(format!("{}{}", fake.url(), routes::USAGE))
        .bearer_auth(fake.test_key().expose_secret())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(usage.rows.len(), 1);
    assert_eq!(usage.rows[0].group, MODEL);
    assert_eq!(usage.total_charged_display, "US$0.0015");
}

/// The fake is dev-only, and the `contract` feature (which pulls in an HTTP client and the test
/// scenarios) is enabled only by dev-dependencies. Uses `cargo metadata`, so the table form
/// (`[dependencies.imperium-cloud-fake]`), renamed packages and target tables are all caught.
#[test]
fn only_dev_dependencies_name_the_fake_or_enable_contract() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = std::process::Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut seen = 0;
    for package in metadata["packages"].as_array().unwrap() {
        let name = package["name"].as_str().unwrap();
        for dependency in package["dependencies"].as_array().unwrap() {
            let target = dependency["name"].as_str().unwrap();
            let kind = dependency["kind"].as_str().unwrap_or("normal");
            if target == "imperium-cloud-fake" && name != "imperium-cloud-fake" {
                seen += 1;
                assert_eq!(kind, "dev", "{name} names the fake as a {kind} dependency");
            }
            let features = dependency["features"].as_array().unwrap();
            let enables_contract = features.iter().any(|f| f == "contract");
            if target == "imperium-cloud-api" && enables_contract {
                seen += 1;
                assert_eq!(
                    kind, "dev",
                    "{name} enables `contract` as a {kind} dependency"
                );
            }
        }
    }
    // The fake's own dev-dependency on the api crate with `contract` is always there.
    assert!(seen >= 1, "the guard saw no dependency to check");
}
