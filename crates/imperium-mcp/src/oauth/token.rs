//! PKCE, randomness and the token endpoint.

use super::OAuthError;
use super::url::{clean, form_body, read_limited};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;

pub(super) fn random_token() -> Result<String, OAuthError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| OAuthError(format!("no random source for the sign-in: {error}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// The `S256` code challenge of a verifier (RFC 7636).
pub(super) fn code_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    let bytes: Vec<u8> = digest.iter().copied().collect();
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Compares two secrets without stopping at the first difference.
pub(super) fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |difference, (x, y)| difference | (x ^ y))
            == 0
}

// ---- token endpoint ----

pub(super) struct TokenResponse {
    pub(super) access_token: String,
    pub(super) refresh_token: Option<String>,
    pub(super) expires_in: u64,
    pub(super) scope: Option<String>,
}

pub(super) struct TokenFailure {
    /// The authorization server rejected the grant itself; trying again cannot help.
    pub(super) permanent: bool,
    pub(super) message: String,
}

pub(super) async fn token_request(
    http: &reqwest::Client,
    endpoint: &str,
    params: &[(&str, &str)],
) -> Result<TokenResponse, TokenFailure> {
    let transient = |message: String| TokenFailure {
        permanent: false,
        message,
    };
    let response = http
        .post(endpoint)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(form_body(params))
        .send()
        .await
        .map_err(|error| transient(format!("could not reach the token endpoint: {error}")))?;
    let status = response.status();
    let bytes = read_limited(response).await.map_err(|error| {
        transient(format!(
            "could not read the token endpoint's answer: {error}"
        ))
    })?;
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if !status.is_success() {
        let code = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let description = body
            .get("error_description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let permanent = matches!(
            code,
            "invalid_grant" | "invalid_client" | "unauthorized_client"
        );
        let detail = if code.is_empty() {
            String::new()
        } else {
            format!(": {} {}", clean(code), clean(description))
        };
        return Err(TokenFailure {
            permanent,
            message: format!("the token endpoint answered HTTP {status}{detail}"),
        });
    }
    let Some(access_token) = body
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
    else {
        return Err(transient(
            "the token endpoint answered without an access token".into(),
        ));
    };
    if let Some(kind) = body.get("token_type").and_then(Value::as_str)
        && !kind.eq_ignore_ascii_case("bearer")
    {
        return Err(transient(format!(
            "the token endpoint issued a {} token, not a bearer token",
            clean(kind)
        )));
    }
    Ok(TokenResponse {
        access_token: access_token.to_string(),
        refresh_token: body
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_string),
        expires_in: body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600),
        scope: body
            .get("scope")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

// ---- signing in ----
