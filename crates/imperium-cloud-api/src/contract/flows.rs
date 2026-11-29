//! Contract cases for sign-in: the authorization-code flow with PKCE and a loopback redirect,
//! and the RFC 8628 device flow. The user's approval is stood in for by the test-scenario header
//! (see [`crate::scenario`]); any key a case mints is revoked before the case ends, including
//! when the server wrongly hands one out.

use std::time::Duration;

use super::http::{ChatCall, Ctx, Reply, fresh_request_id};
use super::{CaseResult, Verdict, pass};
use crate::account::Revoked;
use crate::chat::ChatResponse;
use crate::currency::has_bare_dollar;
use crate::key::{ApiKey, KeyKind};
use crate::oauth::{
    AuthorizeQuery, Callback, DeviceAuthorization, DeviceCodeRequest, DeviceKeyKind, OAuthError,
    OAuthErrorCode, SLOW_DOWN_STEP_SECS, TokenRequest, TokenResponse, generate_state,
    generate_verifier,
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

async fn revoke(ctx: &Ctx, key: &ApiKey) -> Result<Reply, String> {
    ctx.send(
        ctx.http
            .post(ctx.url(routes::REVOKE_SELF))
            .bearer_auth(key.expose_secret()),
    )
    .await
}

/// The key a 200 answer minted: from a full token response, or, failing that, from any
/// `access_token` string that is a valid key (so a malformed token response is still revoked).
fn minted_key(reply: &Reply) -> Option<ApiKey> {
    if reply.status != 200 {
        return None;
    }
    if let Ok(token) = reply.json::<TokenResponse>() {
        return Some(token.access_token);
    }
    let value: serde_json::Value = serde_json::from_str(&reply.body).ok()?;
    ApiKey::parse(value.get("access_token")?.as_str()?).ok()
}

/// If `reply` wrongly carries a token, revokes the key it minted so nothing outlives the case.
async fn discard_token(ctx: &Ctx, reply: &Reply) {
    if let Some(key) = minted_key(reply) {
        let _ = revoke(ctx, &key).await;
    }
}

async fn exchange(
    ctx: &Ctx,
    client_id: &str,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<Reply, String> {
    let request = TokenRequest::AuthorizationCode {
        code: code.to_string(),
        redirect_uri: redirect_uri.to_string(),
        code_verifier: verifier.to_string(),
        client_id: client_id.to_string(),
    };
    ctx.send(
        ctx.http
            .post(ctx.url(routes::OAUTH_TOKEN))
            .form(&request.to_form()),
    )
    .await
}

/// Expects an OAuth error; a token answer is revoked, then reported as a failure.
async fn oauth_error(
    ctx: &Ctx,
    reply: &Reply,
    status: u16,
    codes: &[OAuthErrorCode],
) -> Result<OAuthError, String> {
    discard_token(ctx, reply).await;
    reply.expect(status)?;
    let error: OAuthError = reply.json()?;
    ensure!(
        codes.contains(&error.error),
        "expected {codes:?}, got {:?}",
        error.error
    );
    Ok(error)
}

/// Checks a token answer without revoking its key.
fn check_token(reply: &Reply) -> Result<TokenResponse, String> {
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
    Ok(token)
}

/// Checks a token answer, proves the key works, and signs it out again. The key is revoked even
/// when a check fails.
async fn check_token_and_sign_out(ctx: &Ctx, reply: &Reply) -> Result<(), String> {
    let token = match check_token(reply) {
        Ok(token) => token,
        Err(error) => {
            discard_token(ctx, reply).await;
            return Err(error);
        }
    };
    let secret = token.access_token.expose_secret();
    let balance = ctx
        .send(ctx.http.get(ctx.url(routes::BALANCE)).bearer_auth(secret))
        .await;
    let revoked = revoke(ctx, &token.access_token).await?;
    let balance = balance?;
    ensure!(
        balance.status == 200,
        "the minted key is refused by the balance route ({})",
        balance.status
    );
    revoked.expect(200)?;
    ensure!(revoked.json::<Revoked>()?.revoked, "revoked is not true");
    let after = ctx
        .send(ctx.http.get(ctx.url(routes::BALANCE)).bearer_auth(secret))
        .await?;
    ensure!(
        after.status == 401,
        "a revoked key still works ({})",
        after.status
    );
    let again = revoke(ctx, &token.access_token).await?;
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

impl Authorized {
    /// The code of an approval whose `state` is the one sent.
    fn code(&self) -> Result<String, String> {
        match &self.callback {
            Callback::Approved { code, state } => {
                ensure!(
                    *state == self.state,
                    "the redirect echoes state `{state}`, not `{}`",
                    self.state
                );
                Ok(code.clone())
            }
            other => Err(format!("expected an approval, got {other:?}")),
        }
    }
}

async fn authorize(
    ctx: &Ctx,
    redirect_uri: &str,
    scenario: Scenario,
) -> Result<Authorized, String> {
    let verifier = generate_verifier();
    let state = generate_state();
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
    let code = granted.code()?;
    let reply = exchange(
        ctx,
        &ctx.options.client_id,
        &code,
        REDIRECT,
        &granted.verifier,
    )
    .await?;
    check_token_and_sign_out(ctx, &reply).await?;
    pass()
}

pub(super) async fn code_ipv6(ctx: &Ctx) -> CaseResult {
    let uri = "http://[::1]:51790/oauth/callback";
    let granted = authorize(ctx, uri, Scenario::OauthApprove).await?;
    let code = granted.code()?;
    let reply = exchange(ctx, &ctx.options.client_id, &code, uri, &granted.verifier).await?;
    check_token_and_sign_out(ctx, &reply).await?;
    pass()
}

pub(super) async fn code_denied(ctx: &Ctx) -> CaseResult {
    let denied = authorize(ctx, REDIRECT, Scenario::OauthDeny).await?;
    match &denied.callback {
        Callback::Denied { error, state } => {
            ensure!(
                error == "access_denied",
                "the redirect carries error `{error}`"
            );
            ensure!(*state == denied.state, "a denial must echo the state");
        }
        other => return Err(format!("expected a denial, got {other:?}")),
    }
    pass()
}

pub(super) async fn code_wrong_verifier(ctx: &Ctx) -> CaseResult {
    let granted = authorize(ctx, REDIRECT, Scenario::OauthApprove).await?;
    let code = granted.code()?;
    let wrong = generate_verifier();
    let client = &ctx.options.client_id;
    let reply = exchange(ctx, client, &code, REDIRECT, &wrong).await?;
    oauth_error(ctx, &reply, 400, &[OAuthErrorCode::InvalidGrant]).await?;
    // The failed attempt burns the code.
    let reply = exchange(ctx, client, &code, REDIRECT, &granted.verifier).await?;
    oauth_error(ctx, &reply, 400, &[OAuthErrorCode::InvalidGrant]).await?;
    pass()
}

pub(super) async fn code_other_client(ctx: &Ctx) -> CaseResult {
    let granted = authorize(ctx, REDIRECT, Scenario::OauthApprove).await?;
    let code = granted.code()?;
    let other = format!("{}-other", ctx.options.client_id);
    let reply = exchange(ctx, &other, &code, REDIRECT, &granted.verifier).await?;
    oauth_error(
        ctx,
        &reply,
        400,
        &[OAuthErrorCode::InvalidGrant, OAuthErrorCode::InvalidClient],
    )
    .await?;
    pass()
}

pub(super) async fn code_single_use(ctx: &Ctx) -> CaseResult {
    let client = &ctx.options.client_id;
    let granted = authorize(ctx, REDIRECT, Scenario::OauthApprove).await?;
    let code = granted.code()?;
    let reply = exchange(ctx, client, &code, REDIRECT, &granted.verifier).await?;
    check_token_and_sign_out(ctx, &reply).await?;
    let reply = exchange(ctx, client, &code, REDIRECT, &granted.verifier).await?;
    oauth_error(ctx, &reply, 400, &[OAuthErrorCode::InvalidGrant]).await?;
    // A code is bound to its redirect URI.
    let other = authorize(ctx, REDIRECT, Scenario::OauthApprove).await?;
    let code = other.code()?;
    let reply = exchange(
        ctx,
        client,
        &code,
        "http://127.0.0.1:60000/oauth/callback",
        &other.verifier,
    )
    .await?;
    oauth_error(ctx, &reply, 400, &[OAuthErrorCode::InvalidGrant]).await?;
    pass()
}

pub(super) async fn bad_redirects(ctx: &Ctx) -> CaseResult {
    let verifier = generate_verifier();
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
    let verifier = generate_verifier();
    let mut query = AuthorizeQuery::new(&ctx.options.client_id, REDIRECT, "s", &verifier);
    query.code_challenge_method = "plain".to_string();
    query.code_challenge = verifier.clone();
    let reply = ctx
        .send(authorize_request(ctx, &query, Some(Scenario::OauthApprove)))
        .await?;
    let refused = match reply.status {
        400 => true,
        302 | 303 | 307 => matches!(
            Callback::parse(&location(&reply)?),
            Callback::Denied { error, .. } if error == "invalid_request"
        ),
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
    oauth_error(ctx, &reply, 400, &[OAuthErrorCode::UnsupportedGrantType]).await?;
    let reply = ctx.send(post(&[])).await?;
    oauth_error(
        ctx,
        &reply,
        400,
        &[
            OAuthErrorCode::InvalidRequest,
            OAuthErrorCode::UnsupportedGrantType,
        ],
    )
    .await?;
    // An authorization-code exchange without the PKCE verifier.
    let reply = ctx
        .send(post(&[
            ("grant_type", "authorization_code"),
            ("code", "whatever"),
            ("redirect_uri", REDIRECT),
        ]))
        .await?;
    oauth_error(
        ctx,
        &reply,
        400,
        &[OAuthErrorCode::InvalidRequest, OAuthErrorCode::InvalidGrant],
    )
    .await?;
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

/// A poll answered with a token where none was due: the key is revoked and the case fails.
async fn unexpected_token(ctx: &Ctx, reply: &Reply, what: &str) -> CaseResult {
    discard_token(ctx, reply).await;
    Err(what.to_string())
}

pub(super) async fn device_request_shape(ctx: &Ctx) -> CaseResult {
    let reply = ctx
        .send(
            ctx.post(routes::OAUTH_DEVICE_CODE)
                .form(&[("device_name", "no client id")]),
        )
        .await?;
    oauth_error(
        ctx,
        &reply,
        400,
        &[
            OAuthErrorCode::InvalidRequest,
            OAuthErrorCode::InvalidClient,
        ],
    )
    .await?;
    match poll(ctx, "unknown-device-code").await? {
        Poll::Error(OAuthErrorCode::InvalidGrant | OAuthErrorCode::ExpiredToken) => pass(),
        Poll::Error(other) => Err(format!("an unknown device code answered {other:?}")),
        Poll::Token(reply) => {
            unexpected_token(ctx, &reply, "an unknown device code was approved").await
        }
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
                if pending == 0 {
                    return unexpected_token(ctx, &reply, "approved before ever being pending")
                        .await;
                }
                check_token_and_sign_out(ctx, &reply).await?;
                // The device code is spent.
                return match poll(ctx, &auth.device_code).await? {
                    Poll::Error(OAuthErrorCode::InvalidGrant | OAuthErrorCode::ExpiredToken) => {
                        pass()
                    }
                    Poll::Error(other) => Err(format!("a spent device code answered {other:?}")),
                    Poll::Token(second) => {
                        unexpected_token(ctx, &second, "a spent device code minted a second key")
                            .await
                    }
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
            Poll::Token(reply) => {
                return unexpected_token(ctx, &reply, "a denied device code minted a key").await;
            }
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
        Poll::Token(reply) => {
            unexpected_token(ctx, &reply, "an expired device code minted a key").await
        }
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
        Poll::Token(reply) => {
            return unexpected_token(ctx, &reply, "the first poll was approved, not slowed down")
                .await;
        }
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

// ----- a second key -----

/// Mints a second key through whichever sign-in flow is enabled.
async fn mint_second_key(ctx: &Ctx) -> Result<Option<ApiKey>, String> {
    if ctx.options.oauth_code_flow {
        let granted = authorize(ctx, REDIRECT, Scenario::OauthApprove).await?;
        let code = granted.code()?;
        let reply = exchange(
            ctx,
            &ctx.options.client_id,
            &code,
            REDIRECT,
            &granted.verifier,
        )
        .await?;
        return match check_token(&reply) {
            Ok(token) => Ok(Some(token.access_token)),
            Err(error) => {
                discard_token(ctx, &reply).await;
                Err(error)
            }
        };
    }
    if ctx.options.device_flow {
        let auth = start_device(ctx, Scenario::DeviceApprove).await?;
        let wait = Duration::from_secs(auth.interval);
        for _ in 0..MAX_POLLS {
            tokio::time::sleep(wait).await;
            match poll(ctx, &auth.device_code).await? {
                Poll::Error(OAuthErrorCode::AuthorizationPending) => {}
                Poll::Error(other) => return Err(format!("the poll answered {other:?}")),
                Poll::Token(reply) => {
                    return match check_token(&reply) {
                        Ok(token) => Ok(Some(token.access_token)),
                        Err(error) => {
                            discard_token(ctx, &reply).await;
                            Err(error)
                        }
                    };
                }
            }
        }
        return Err("the device code was never approved".to_string());
    }
    Ok(None)
}

/// The same `Imperium-Request-Id` on another key is independent: it runs, it is not a `409`.
pub(super) async fn request_id_scoped_per_key(ctx: &Ctx) -> CaseResult {
    let Some(second) = mint_second_key(ctx).await? else {
        return Ok(Verdict::Skip(
            "no sign-in flow is enabled to mint a second key".to_string(),
        ));
    };
    let result = async {
        let id = fresh_request_id();
        let call = |bearer| ChatCall {
            request_id: Some(&id),
            bearer,
            ..ChatCall::default()
        };
        let first = ctx.chat(&ctx.request("scoped"), call(None)).await?;
        first.expect(200)?;
        let other = ctx
            .chat(&ctx.request("scoped"), call(Some(second.expose_secret())))
            .await?;
        ensure!(
            other.status == 200,
            "the same id on another key answered {}: {}",
            other.status,
            other.excerpt()
        );
        other.json::<ChatResponse>()?;
        let again = ctx.chat(&ctx.request("scoped"), call(None)).await?;
        ensure!(
            again.status == 409,
            "the first key's id is no longer charged"
        );
        Ok::<(), String>(())
    }
    .await;
    let _ = revoke(ctx, &second).await;
    result?;
    pass()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> Reply {
        Reply {
            status,
            headers: reqwest::header::HeaderMap::new(),
            body: body.to_string(),
            body_error: None,
        }
    }

    #[test]
    fn a_malformed_token_response_still_yields_its_key() {
        let key = ApiKey::from_body(KeyKind::Test, "aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345").unwrap();
        let secret = key.expose_secret();
        // Missing every other field: not a full TokenResponse.
        let partial = format!("{{\"access_token\":\"{secret}\"}}");
        assert_eq!(minted_key(&reply(200, &partial)), Some(key.clone()));
        // Extra junk and a wrong type for another field.
        let odd = format!("{{\"access_token\":\"{secret}\",\"account\":7}}");
        assert_eq!(minted_key(&reply(200, &odd)), Some(key));
        // Nothing to revoke.
        assert_eq!(
            minted_key(&reply(400, "{\"error\":\"invalid_grant\"}")),
            None
        );
        assert_eq!(minted_key(&reply(200, "{\"access_token\":\"nope\"}")), None);
        assert_eq!(minted_key(&reply(200, "not json")), None);
    }
}
