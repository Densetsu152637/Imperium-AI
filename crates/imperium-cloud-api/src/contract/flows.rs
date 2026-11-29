//! Contract cases for sign-in: the authorization-code flow with PKCE and a loopback redirect,
//! and the RFC 8628 device flow. The user's approval is stood in for by the test-scenario header.

use std::time::Duration;

use super::http::{Ctx, Reply, fresh_bytes};
use super::{CaseResult, pass};
use crate::account::Revoked;
use crate::currency::has_bare_dollar;
use crate::key::KeyKind;
use crate::oauth::{
    AuthorizeQuery, Callback, DeviceAuthorization, DeviceCodeRequest, DeviceKeyKind, OAuthError,
    OAuthErrorCode, SLOW_DOWN_STEP_SECS, TokenRequest, TokenResponse, challenge_s256,
    verifier_from_bytes,
};
use crate::routes;
use crate::scenario::{Scenario, TEST_SCENARIO_HEADER};

const REDIRECT: &str = "http://127.0.0.1:51789/oauth/callback";
const MAX_POLLS: usize = 12;

fn authorize_request(
    ctx: &Ctx,
    query: &AuthorizeQuery,
    scenario: Option<Scenario>,
) -> reqwest::RequestBuilder {
    let mut request = ctx.get(routes::OAUTH_AUTHORIZE).query(&query.to_pairs());
    if let Some(scenario) = scenario {
        request = request.header(TEST_SCENARIO_HEADER, scenario.as_str());
    }
    request
}

/// The `Location` of a redirect answer.
fn location(reply: &Reply) -> Result<String, String> {
    ensure!(
        matches!(reply.status, 302 | 303 | 307),
        "expected a redirect, got {}: {}",
        reply.status,
        reply.excerpt()
    );
    reply
        .header("location")
        .map(str::to_string)
        .ok_or_else(|| "the redirect has no Location".to_string())
}

async fn exchange(
    ctx: &Ctx,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<Reply, String> {
    let request = TokenRequest::AuthorizationCode {
        code: code.to_string(),
        redirect_uri: redirect_uri.to_string(),
        code_verifier: verifier.to_string(),
        client_id: ctx.options.client_id.clone(),
    };
    ctx.send(
        ctx.http
            .post(ctx.url(routes::OAUTH_TOKEN))
            .form(&request.to_form()),
    )
    .await
}

fn oauth_error(reply: &Reply, status: u16, codes: &[OAuthErrorCode]) -> Result<OAuthError, String> {
    reply.expect(status)?;
    let error: OAuthError = reply.json()?;
    ensure!(
        codes.contains(&error.error),
        "expected {codes:?}, got {:?}",
        error.error
    );
    Ok(error)
}

/// Checks a token answer, proves the key works, and signs it out again.
async fn check_token_and_sign_out(ctx: &Ctx, reply: &Reply) -> Result<(), String> {
    reply.expect(200)?;
    let cache = reply.header("cache-control").unwrap_or("");
    ensure!(
        cache.contains("no-store"),
        "a token answer must be Cache-Control: no-store, got `{cache}`"
    );
    let token: TokenResponse = reply.json()?;
    ensure!(
        token.access_token.kind() == KeyKind::Test,
        "a test environment must mint imk_test_ keys"
    );
    ensure!(
        token.token_type.eq_ignore_ascii_case("bearer"),
        "token_type is `{}`",
        token.token_type
    );
    ensure!(
        token.account.email.contains('@'),
        "the token names no account email"
    );
    ensure!(
        token.key_kind == DeviceKeyKind::Computer,
        "key_kind is {:?}",
        token.key_kind
    );
    ensure!(!token.scope.is_empty(), "no scope");
    ensure!(!has_bare_dollar(&reply.body), "bare $ in a token answer");
    let secret = token.access_token.expose_secret();
    let balance = ctx
        .send(ctx.http.get(ctx.url(routes::BALANCE)).bearer_auth(secret))
        .await?;
    ensure!(
        balance.status == 200,
        "the minted key is refused by the balance route ({})",
        balance.status
    );
    let revoke = ctx
        .send(
            ctx.http
                .post(ctx.url(routes::REVOKE_SELF))
                .bearer_auth(secret),
        )
        .await?;
    revoke.expect(200)?;
    ensure!(revoke.json::<Revoked>()?.revoked, "revoked is not true");
    let after = ctx
        .send(ctx.http.get(ctx.url(routes::BALANCE)).bearer_auth(secret))
        .await?;
    ensure!(
        after.status == 401,
        "a revoked key still works ({})",
        after.status
    );
    let again = ctx
        .send(
            ctx.http
                .post(ctx.url(routes::REVOKE_SELF))
                .bearer_auth(secret),
        )
        .await?;
    ensure!(
        again.status == 401,
        "revoking a revoked key answered {}",
        again.status
    );
    Ok(())
}

struct Authorized {
    verifier: String,
    state: String,
    callback: Callback,
}

async fn authorize(
    ctx: &Ctx,
    redirect_uri: &str,
    scenario: Scenario,
) -> Result<Authorized, String> {
    let verifier = verifier_from_bytes(&fresh_bytes());
    let state = format!("state-{}", &challenge_s256(&verifier)[..12]);
    let query = AuthorizeQuery::new(&ctx.options.client_id, redirect_uri, &state, &verifier);
    let reply = ctx
        .send(authorize_request(ctx, &query, Some(scenario)))
        .await?;
    let target = location(&reply)?;
    ensure!(
        target.starts_with(redirect_uri),
        "redirected to `{target}`, not to the redirect_uri"
    );
    Ok(Authorized {
        verifier,
        state,
        callback: Callback::parse(&target),
    })
}

pub(super) async fn code_approved(ctx: &Ctx) -> CaseResult {
    let granted = authorize(ctx, REDIRECT, Scenario::OauthApprove).await?;
    ensure!(
        granted.callback.state.as_deref() == Some(granted.state.as_str()),
        "the redirect echoes state {:?}, not {:?}",
        granted.callback.state,
        granted.state
    );
    let code = granted
        .callback
        .code
        .ok_or("the redirect carries no code")?;
    let reply = exchange(ctx, &code, REDIRECT, &granted.verifier).await?;
    check_token_and_sign_out(ctx, &reply).await?;
    pass()
}

pub(super) async fn code_ipv6(ctx: &Ctx) -> CaseResult {
    let uri = "http://[::1]:51790/oauth/callback";
    let granted = authorize(ctx, uri, Scenario::OauthApprove).await?;
    let code = granted
        .callback
        .code
        .ok_or("the redirect carries no code")?;
    let reply = exchange(ctx, &code, uri, &granted.verifier).await?;
    check_token_and_sign_out(ctx, &reply).await?;
    pass()
}

pub(super) async fn code_denied(ctx: &Ctx) -> CaseResult {
    let denied = authorize(ctx, REDIRECT, Scenario::OauthDeny).await?;
    ensure!(
        denied.callback.error.as_deref() == Some("access_denied"),
        "the redirect carries error {:?}",
        denied.callback.error
    );
    ensure!(
        denied.callback.code.is_none(),
        "a denied authorization carries a code"
    );
    ensure!(
        denied.callback.state.as_deref() == Some(denied.state.as_str()),
        "a denial must echo the state"
    );
    pass()
}

pub(super) async fn code_wrong_state(ctx: &Ctx) -> CaseResult {
    let tampered = authorize(ctx, REDIRECT, Scenario::OauthWrongState).await?;
    ensure!(
        tampered.callback.state.is_some()
            && tampered.callback.state.as_deref() != Some(tampered.state.as_str()),
        "the wrong-state hook must redirect with a state other than the one sent"
    );
    pass()
}

pub(super) async fn code_wrong_verifier(ctx: &Ctx) -> CaseResult {
    let granted = authorize(ctx, REDIRECT, Scenario::OauthApprove).await?;
    let code = granted
        .callback
        .code
        .clone()
        .ok_or("the redirect carries no code")?;
    let wrong = verifier_from_bytes(&fresh_bytes().map(|byte| byte ^ 0x5A));
    ensure!(
        wrong != granted.verifier,
        "test bug: the wrong verifier equals the right one"
    );
    let reply = exchange(ctx, &code, REDIRECT, &wrong).await?;
    oauth_error(&reply, 400, &[OAuthErrorCode::InvalidGrant])?;
    // The failed attempt burns the code.
    let reply = exchange(ctx, &code, REDIRECT, &granted.verifier).await?;
    oauth_error(&reply, 400, &[OAuthErrorCode::InvalidGrant])?;
    pass()
}

pub(super) async fn code_single_use(ctx: &Ctx) -> CaseResult {
    let granted = authorize(ctx, REDIRECT, Scenario::OauthApprove).await?;
    let code = granted
        .callback
        .code
        .clone()
        .ok_or("the redirect carries no code")?;
    let reply = exchange(ctx, &code, REDIRECT, &granted.verifier).await?;
    check_token_and_sign_out(ctx, &reply).await?;
    let reply = exchange(ctx, &code, REDIRECT, &granted.verifier).await?;
    oauth_error(&reply, 400, &[OAuthErrorCode::InvalidGrant])?;
    // A code is bound to its redirect URI.
    let other = authorize(ctx, REDIRECT, Scenario::OauthApprove).await?;
    let code = other
        .callback
        .code
        .clone()
        .ok_or("the redirect carries no code")?;
    let reply = exchange(
        ctx,
        &code,
        "http://127.0.0.1:60000/oauth/callback",
        &other.verifier,
    )
    .await?;
    oauth_error(&reply, 400, &[OAuthErrorCode::InvalidGrant])?;
    pass()
}

pub(super) async fn bad_redirects(ctx: &Ctx) -> CaseResult {
    let verifier = verifier_from_bytes(&fresh_bytes());
    for uri in [
        "http://localhost:51789/oauth/callback",
        "https://127.0.0.1:51789/oauth/callback",
        "http://127.0.0.1:51789/elsewhere",
        "http://127.0.0.1:51789/oauth/callback?x=1",
        "http://example.com/oauth/callback",
    ] {
        let query = AuthorizeQuery::new(&ctx.options.client_id, uri, "s", &verifier);
        let reply = ctx
            .send(authorize_request(ctx, &query, Some(Scenario::OauthApprove)))
            .await?;
        ensure!(
            reply.status == 400 && reply.header("location").is_none(),
            "redirect_uri `{uri}` was not refused before redirecting (status {}, location {:?})",
            reply.status,
            reply.header("location")
        );
    }
    pass()
}

pub(super) async fn plain_pkce(ctx: &Ctx) -> CaseResult {
    let verifier = verifier_from_bytes(&fresh_bytes());
    let mut query = AuthorizeQuery::new(&ctx.options.client_id, REDIRECT, "s", &verifier);
    query.code_challenge_method = "plain".to_string();
    query.code_challenge = verifier.clone();
    let reply = ctx
        .send(authorize_request(ctx, &query, Some(Scenario::OauthApprove)))
        .await?;
    let refused = match reply.status {
        400 => true,
        302 | 303 | 307 => {
            let callback = Callback::parse(&location(&reply)?);
            callback.code.is_none() && callback.error.as_deref() == Some("invalid_request")
        }
        _ => false,
    };
    ensure!(
        refused,
        "PKCE method `plain` was not refused (status {})",
        reply.status
    );
    pass()
}

pub(super) async fn bad_token_requests(ctx: &Ctx) -> CaseResult {
    let post = |form: &[(&str, &str)]| ctx.http.post(ctx.url(routes::OAUTH_TOKEN)).form(form);
    let reply = ctx
        .send(post(&[
            ("grant_type", "password"),
            ("username", "a"),
            ("password", "b"),
        ]))
        .await?;
    oauth_error(&reply, 400, &[OAuthErrorCode::UnsupportedGrantType])?;
    let reply = ctx.send(post(&[])).await?;
    oauth_error(
        &reply,
        400,
        &[
            OAuthErrorCode::InvalidRequest,
            OAuthErrorCode::UnsupportedGrantType,
        ],
    )?;
    // An authorization-code exchange without the PKCE verifier.
    let reply = ctx
        .send(post(&[
            ("grant_type", "authorization_code"),
            ("code", "whatever"),
            ("redirect_uri", REDIRECT),
        ]))
        .await?;
    oauth_error(
        &reply,
        400,
        &[OAuthErrorCode::InvalidRequest, OAuthErrorCode::InvalidGrant],
    )?;
    pass()
}

// ----- device flow -----

async fn start_device(ctx: &Ctx, scenario: Scenario) -> Result<DeviceAuthorization, String> {
    let request = DeviceCodeRequest {
        client_id: ctx.options.client_id.clone(),
        device_name: Some("contract-test-device".to_string()),
        scope: None,
    };
    let reply = ctx
        .send(
            ctx.post(routes::OAUTH_DEVICE_CODE)
                .header(TEST_SCENARIO_HEADER, scenario.as_str())
                .form(&request.to_form()),
        )
        .await?;
    reply.expect(200)?;
    let auth: DeviceAuthorization = reply.json()?;
    ensure!(!auth.device_code.is_empty(), "no device_code");
    ensure!(
        auth.user_code
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .count()
            == 8,
        "user_code `{}` is not 8 characters",
        auth.user_code
    );
    ensure!(!auth.verification_uri.is_empty(), "no verification_uri");
    ensure!(
        auth.expires_in >= 60,
        "expires_in {} is too short",
        auth.expires_in
    );
    ensure!(
        auth.interval >= 1,
        "interval {} is below one second",
        auth.interval
    );
    Ok(auth)
}

enum Poll {
    Token(Box<Reply>),
    Error(OAuthErrorCode),
}

async fn poll(ctx: &Ctx, device_code: &str) -> Result<Poll, String> {
    let request = TokenRequest::DeviceCode {
        device_code: device_code.to_string(),
        client_id: ctx.options.client_id.clone(),
    };
    let reply = ctx
        .send(
            ctx.http
                .post(ctx.url(routes::OAUTH_TOKEN))
                .form(&request.to_form()),
        )
        .await?;
    if reply.status == 200 {
        return Ok(Poll::Token(Box::new(reply)));
    }
    ensure!(
        reply.status == 400,
        "a pending poll answered {}: {}",
        reply.status,
        reply.excerpt()
    );
    let error: OAuthError = reply.json()?;
    ensure!(
        reply
            .header("cache-control")
            .is_some_and(|value| value.contains("no-store")),
        "a token-endpoint error must be Cache-Control: no-store"
    );
    Ok(Poll::Error(error.error))
}

pub(super) async fn device_request_shape(ctx: &Ctx) -> CaseResult {
    let reply = ctx
        .send(
            ctx.post(routes::OAUTH_DEVICE_CODE)
                .form(&[("device_name", "no client id")]),
        )
        .await?;
    oauth_error(
        &reply,
        400,
        &[
            OAuthErrorCode::InvalidRequest,
            OAuthErrorCode::InvalidClient,
        ],
    )?;
    match poll(ctx, "unknown-device-code").await? {
        Poll::Error(OAuthErrorCode::InvalidGrant | OAuthErrorCode::ExpiredToken) => pass(),
        Poll::Error(other) => Err(format!("an unknown device code answered {other:?}")),
        Poll::Token(_) => Err("an unknown device code was approved".to_string()),
    }
}

pub(super) async fn device_approve_then_revoke(ctx: &Ctx) -> CaseResult {
    let auth = start_device(ctx, Scenario::DeviceApprove).await?;
    let wait = Duration::from_secs(auth.interval);
    let mut pending = 0;
    for _ in 0..MAX_POLLS {
        tokio::time::sleep(wait).await;
        match poll(ctx, &auth.device_code).await? {
            Poll::Error(OAuthErrorCode::AuthorizationPending) => pending += 1,
            Poll::Error(other) => return Err(format!("the poll answered {other:?}")),
            Poll::Token(reply) => {
                ensure!(pending >= 1, "approved before ever being pending");
                check_token_and_sign_out(ctx, &reply).await?;
                // The device code is spent.
                return match poll(ctx, &auth.device_code).await? {
                    Poll::Error(OAuthErrorCode::InvalidGrant | OAuthErrorCode::ExpiredToken) => {
                        pass()
                    }
                    Poll::Error(other) => Err(format!("a spent device code answered {other:?}")),
                    Poll::Token(_) => Err("a spent device code minted a second key".to_string()),
                };
            }
        }
    }
    Err("the device code was never approved".to_string())
}

pub(super) async fn device_denied(ctx: &Ctx) -> CaseResult {
    let auth = start_device(ctx, Scenario::DeviceDeny).await?;
    let wait = Duration::from_secs(auth.interval);
    for _ in 0..MAX_POLLS {
        tokio::time::sleep(wait).await;
        match poll(ctx, &auth.device_code).await? {
            Poll::Error(OAuthErrorCode::AuthorizationPending) => {}
            Poll::Error(OAuthErrorCode::AccessDenied) => return pass(),
            Poll::Error(other) => return Err(format!("the poll answered {other:?}")),
            Poll::Token(_) => return Err("a denied device code minted a key".to_string()),
        }
    }
    Err("the denial never arrived".to_string())
}

pub(super) async fn device_expired(ctx: &Ctx) -> CaseResult {
    let auth = start_device(ctx, Scenario::DeviceExpire).await?;
    tokio::time::sleep(Duration::from_secs(auth.interval)).await;
    match poll(ctx, &auth.device_code).await? {
        Poll::Error(OAuthErrorCode::ExpiredToken) => pass(),
        Poll::Error(other) => Err(format!("an expired device code answered {other:?}")),
        Poll::Token(_) => Err("an expired device code minted a key".to_string()),
    }
}

pub(super) async fn device_slow_down(ctx: &Ctx) -> CaseResult {
    let auth = start_device(ctx, Scenario::DeviceSlowDown).await?;
    // The first poll is answered `slow_down`.
    match poll(ctx, &auth.device_code).await? {
        Poll::Error(OAuthErrorCode::SlowDown) => {}
        Poll::Error(other) => {
            return Err(format!("the first poll answered {other:?}, not slow_down"));
        }
        Poll::Token(_) => return Err("the first poll was approved, not slowed down".to_string()),
    }
    // RFC 8628 section 3.5: add five seconds to the interval, and keep that interval.
    let wait = Duration::from_secs(auth.interval + SLOW_DOWN_STEP_SECS);
    for _ in 0..MAX_POLLS {
        tokio::time::sleep(wait).await;
        match poll(ctx, &auth.device_code).await? {
            Poll::Error(OAuthErrorCode::AuthorizationPending) => {}
            Poll::Error(OAuthErrorCode::SlowDown) => {
                return Err("slow_down again although the longer interval was kept".to_string());
            }
            Poll::Error(other) => return Err(format!("the poll answered {other:?}")),
            Poll::Token(reply) => {
                check_token_and_sign_out(ctx, &reply).await?;
                return pass();
            }
        }
    }
    Err("the device code was never approved after slowing down".to_string())
}
