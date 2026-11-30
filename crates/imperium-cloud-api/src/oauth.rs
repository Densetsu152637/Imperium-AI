//! Sign-in wire types: the authorization-code flow with PKCE `S256` and an RFC 8252 loopback
//! redirect (`GET /oauth/authorize`, `POST /oauth/token`) and the RFC 8628 device flow
//! (`POST /oauth/device/code`, `POST /oauth/token`).
//!
//! Requests to `/oauth/token` and `/oauth/device/code` are `application/x-www-form-urlencoded`
//! (build them with [`TokenRequest::to_form`] and [`DeviceCodeRequest::to_form`], parse them
//! with the `from_form` constructors); answers are JSON. Errors are [`OAuthError`] with status
//! `400` (`401` for `invalid_client`).

use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::key::ApiKey;

/// The `grant_type` of a device-code poll (RFC 8628 section 3.4).
pub const DEVICE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// The `grant_type` of the code exchange.
pub const AUTHORIZATION_CODE_GRANT_TYPE: &str = "authorization_code";
/// The fixed path of the loopback redirect.
pub const CALLBACK_PATH: &str = "/oauth/callback";
/// The only PKCE method the authorization server accepts.
pub const PKCE_METHOD: &str = "S256";
/// Seconds an authorization code lives.
pub const AUTH_CODE_TTL_SECS: u64 = 60;
/// Seconds a device code lives.
pub const DEVICE_CODE_TTL_SECS: u64 = 600;
/// Seconds a device-flow poll interval grows by on `slow_down` (RFC 8628 section 3.5).
pub const SLOW_DOWN_STEP_SECS: u64 = 5;

/// An OAuth error code (RFC 6749 section 5.2, RFC 8628 section 3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthErrorCode {
    /// A required parameter is missing or malformed.
    InvalidRequest,
    /// The client is unknown.
    InvalidClient,
    /// The code or verifier is wrong, used, expired or bound to something else.
    InvalidGrant,
    /// The `grant_type` is not supported.
    UnsupportedGrantType,
    /// The scope is not allowed.
    InvalidScope,
    /// The user denied the request.
    AccessDenied,
    /// Device flow: the user has not approved yet; keep polling.
    AuthorizationPending,
    /// Device flow: polling too fast; add five seconds to the interval.
    SlowDown,
    /// Device flow: the device code expired.
    ExpiredToken,
}

impl OAuthErrorCode {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::InvalidClient => "invalid_client",
            Self::InvalidGrant => "invalid_grant",
            Self::UnsupportedGrantType => "unsupported_grant_type",
            Self::InvalidScope => "invalid_scope",
            Self::AccessDenied => "access_denied",
            Self::AuthorizationPending => "authorization_pending",
            Self::SlowDown => "slow_down",
            Self::ExpiredToken => "expired_token",
        }
    }

    /// The HTTP status of a token-endpoint answer with this code.
    pub fn status(self) -> u16 {
        match self {
            Self::InvalidClient => 401,
            _ => 400,
        }
    }
}

/// The JSON body of an OAuth error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthError {
    /// The code.
    pub error: OAuthErrorCode,
    /// A human-readable explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_description: Option<String>,
}

impl OAuthError {
    /// An error with a description.
    pub fn new(error: OAuthErrorCode, description: &str) -> Self {
        Self {
            error,
            error_description: Some(description.to_string()),
        }
    }
}

/// Who vouched for the account at sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityProvider {
    /// Google.
    Google,
    /// GitHub.
    Github,
    /// Microsoft.
    Microsoft,
    /// Any other enabled provider.
    #[serde(other)]
    Other,
}

/// The kind of device key a flow mints, fixed from the requesting client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKeyKind {
    /// The desktop app's loopback flow and the CLI's device flow.
    Computer,
    /// The phone app.
    Phone,
    /// A kind this crate does not know.
    #[serde(other)]
    Unknown,
}

/// The account a key was minted for, shown to the user to confirm before the key is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountInfo {
    /// The account's email.
    pub email: String,
    /// The sign-in provider.
    pub provider: IdentityProvider,
}

/// A successful token answer: the device key is the access token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenResponse {
    /// The device key (shown once).
    #[serde(serialize_with = "crate::key::expose_for_token_response")]
    pub access_token: ApiKey,
    /// Always `Bearer`.
    pub token_type: String,
    /// Space-separated scopes.
    pub scope: String,
    /// The key's kind.
    pub key_kind: DeviceKeyKind,
    /// The account, for the confirmation step.
    pub account: AccountInfo,
}

/// The body of `POST /oauth/token`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenRequest {
    /// Exchange an authorization code with its PKCE verifier.
    AuthorizationCode {
        /// The code from the redirect.
        code: String,
        /// The redirect URI used at `/oauth/authorize`.
        redirect_uri: String,
        /// The PKCE verifier whose S256 challenge was sent at `/oauth/authorize`.
        code_verifier: String,
        /// The client id.
        client_id: String,
    },
    /// Poll a device code.
    DeviceCode {
        /// The device code.
        device_code: String,
        /// The client id.
        client_id: String,
    },
}

impl TokenRequest {
    /// The form fields to send.
    pub fn to_form(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::AuthorizationCode {
                code,
                redirect_uri,
                code_verifier,
                client_id,
            } => vec![
                ("grant_type", AUTHORIZATION_CODE_GRANT_TYPE.to_string()),
                ("code", code.clone()),
                ("redirect_uri", redirect_uri.clone()),
                ("code_verifier", code_verifier.clone()),
                ("client_id", client_id.clone()),
            ],
            Self::DeviceCode {
                device_code,
                client_id,
            } => vec![
                ("grant_type", DEVICE_GRANT_TYPE.to_string()),
                ("device_code", device_code.clone()),
                ("client_id", client_id.clone()),
            ],
        }
    }

    /// Reads a parsed form body; the error is what the endpoint must answer.
    pub fn from_form(form: &HashMap<String, String>) -> Result<Self, OAuthError> {
        let field = |name: &str| {
            form.get(name)
                .filter(|value| !value.is_empty())
                .cloned()
                .ok_or_else(|| {
                    OAuthError::new(OAuthErrorCode::InvalidRequest, &format!("missing `{name}`"))
                })
        };
        match field("grant_type")?.as_str() {
            AUTHORIZATION_CODE_GRANT_TYPE => Ok(Self::AuthorizationCode {
                code: field("code")?,
                redirect_uri: field("redirect_uri")?,
                code_verifier: field("code_verifier")?,
                client_id: field("client_id").unwrap_or_default(),
            }),
            DEVICE_GRANT_TYPE => Ok(Self::DeviceCode {
                device_code: field("device_code")?,
                client_id: field("client_id").unwrap_or_default(),
            }),
            _ => Err(OAuthError::new(
                OAuthErrorCode::UnsupportedGrantType,
                "unsupported grant_type",
            )),
        }
    }
}

/// The body of `POST /oauth/device/code`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCodeRequest {
    /// The client id.
    pub client_id: String,
    /// The device's name, chosen by the device (so not proof of anything).
    pub device_name: Option<String>,
    /// Requested scopes, space-separated.
    pub scope: Option<String>,
}

impl DeviceCodeRequest {
    /// The form fields to send.
    pub fn to_form(&self) -> Vec<(&'static str, String)> {
        let mut form = vec![("client_id", self.client_id.clone())];
        if let Some(name) = &self.device_name {
            form.push(("device_name", name.clone()));
        }
        if let Some(scope) = &self.scope {
            form.push(("scope", scope.clone()));
        }
        form
    }

    /// Reads a parsed form body.
    pub fn from_form(form: &HashMap<String, String>) -> Result<Self, OAuthError> {
        let client_id = form
            .get("client_id")
            .filter(|value| !value.is_empty())
            .cloned()
            .ok_or_else(|| {
                OAuthError::new(OAuthErrorCode::InvalidRequest, "missing `client_id`")
            })?;
        Ok(Self {
            client_id,
            device_name: form.get("device_name").cloned(),
            scope: form.get("scope").cloned(),
        })
    }
}

/// The answer to a device-code request (RFC 8628 section 3.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceAuthorization {
    /// The secret the device polls with.
    pub device_code: String,
    /// The 8-character code the user types.
    pub user_code: String,
    /// Where the user enters it.
    pub verification_uri: String,
    /// The same with the code filled in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_uri_complete: Option<String>,
    /// Seconds until the device code expires.
    pub expires_in: u64,
    /// Minimum seconds between polls.
    pub interval: u64,
}

/// The query of `GET /oauth/authorize`.
///
/// There is no `nonce` here: a `nonce` belongs to the upstream OpenID Connect leg (Imperium to
/// Google or another provider), not to Imperium's own authorization request, which is protected
/// by `state` and PKCE.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizeQuery {
    /// Must be `code`.
    #[serde(default)]
    pub response_type: String,
    /// The client id.
    #[serde(default)]
    pub client_id: String,
    /// `http://127.0.0.1:<port>/oauth/callback` or `http://[::1]:<port>/oauth/callback`.
    #[serde(default)]
    pub redirect_uri: String,
    /// Required; echoed in the redirect.
    #[serde(default)]
    pub state: String,
    /// The S256 challenge of the PKCE verifier.
    #[serde(default)]
    pub code_challenge: String,
    /// Must be `S256`; `plain` is refused.
    #[serde(default)]
    pub code_challenge_method: String,
    /// Requested scopes, space-separated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// The device's name, shown on the consent page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}

impl AuthorizeQuery {
    /// A request with every required field set.
    pub fn new(client_id: &str, redirect_uri: &str, state: &str, verifier: &str) -> Self {
        Self {
            response_type: "code".into(),
            client_id: client_id.into(),
            redirect_uri: redirect_uri.into(),
            state: state.into(),
            code_challenge: challenge_s256(verifier),
            code_challenge_method: PKCE_METHOD.into(),
            scope: None,
            device_name: None,
        }
    }

    /// The query pairs to send.
    pub fn to_pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs = vec![
            ("response_type", self.response_type.clone()),
            ("client_id", self.client_id.clone()),
            ("redirect_uri", self.redirect_uri.clone()),
            ("state", self.state.clone()),
            ("code_challenge", self.code_challenge.clone()),
            ("code_challenge_method", self.code_challenge_method.clone()),
        ];
        if let Some(scope) = &self.scope {
            pairs.push(("scope", scope.clone()));
        }
        if let Some(name) = &self.device_name {
            pairs.push(("device_name", name.clone()));
        }
        pairs
    }

    /// Checks everything except the redirect URI (which must be checked first, with
    /// [`is_loopback_redirect`], because an error is only ever redirected to a valid one).
    pub fn validate_parameters(&self) -> Result<(), OAuthError> {
        let bad = |what: &str| Err(OAuthError::new(OAuthErrorCode::InvalidRequest, what));
        if self.response_type != "code" {
            return bad("response_type must be `code`");
        }
        if self.client_id.is_empty() {
            return bad("client_id is required");
        }
        if self.state.is_empty() {
            return bad("state is required");
        }
        if self.code_challenge_method != PKCE_METHOD {
            return bad("code_challenge_method must be S256");
        }
        if self.code_challenge.len() != 43 || !self.code_challenge.bytes().all(is_base64url_byte) {
            return bad("code_challenge must be an S256 challenge");
        }
        Ok(())
    }
}

fn is_base64url_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

/// Whether `uri` is exactly `http://127.0.0.1:<port>/oauth/callback` or
/// `http://[::1]:<port>/oauth/callback`: any port, that fixed path, no other host (not
/// `localhost`), scheme, path, query or fragment.
pub fn is_loopback_redirect(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("http://") else {
        return false;
    };
    let Some(authority) = rest.strip_suffix(CALLBACK_PATH) else {
        return false;
    };
    let port = authority
        .strip_prefix("127.0.0.1:")
        .or_else(|| authority.strip_prefix("[::1]:"));
    port.is_some_and(|port| {
        !port.is_empty()
            && port.len() <= 5
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u32>().is_ok_and(|n| (1..=65535).contains(&n))
    })
}

/// The S256 code challenge of a PKCE verifier: base64url (no padding) of its SHA-256.
pub fn challenge_s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A PKCE verifier from 32 bytes: 43 base64url characters (RFC 7636 section 4.1).
///
/// **The bytes must come from a cryptographic random source**; a predictable verifier defeats
/// PKCE. Real callers use [`generate_verifier`]; this exists for tests with fixed bytes.
pub fn verifier_from_bytes(bytes: &[u8; 32]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A fresh PKCE verifier from the operating system's random source.
pub fn generate_verifier() -> String {
    verifier_from_bytes(&random_bytes())
}

/// A fresh `state` value (32 random bytes, base64url) from the operating system's random source.
pub fn generate_state() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes())
}

fn random_bytes() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    bytes
}

/// Whether `verifier` is a legal PKCE verifier: 43 to 128 unreserved characters.
pub fn is_valid_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| is_base64url_byte(b) || b == b'.' || b == b'~')
}

/// Percent-encodes `text` for a query value.
pub fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Decodes `%XX` escapes and `+` (as a space) in a query value. A `%` not followed by two hex
/// digits (for example `%+`), or bytes that are not UTF-8, make it `None`.
pub fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                let hex = bytes.get(index + 1..index + 3)?;
                if !hex.iter().all(u8::is_ascii_hexdigit) {
                    return None;
                }
                out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
                index += 3;
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The redirect that ends an approved authorization: `redirect_uri?code=...&state=...`.
pub fn redirect_with_code(redirect_uri: &str, code: &str, state: &str) -> String {
    format!(
        "{redirect_uri}?code={}&state={}",
        percent_encode(code),
        percent_encode(state)
    )
}

/// The redirect that ends a refused authorization: `redirect_uri?error=...&state=...`.
pub fn redirect_with_error(redirect_uri: &str, error: OAuthErrorCode, state: &str) -> String {
    format!(
        "{redirect_uri}?error={}&state={}",
        error.as_str(),
        percent_encode(state)
    )
}

/// What a loopback redirect says, as the daemon's listener sees it. Parsing is strict: anything
/// that is not exactly one well-formed approval or refusal is [`Callback::Malformed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callback {
    /// `?code=...&state=...`.
    Approved {
        /// The authorization code.
        code: String,
        /// The `state` echoed back; the caller must compare it with the one it sent.
        state: String,
    },
    /// `?error=...&state=...`.
    Denied {
        /// The OAuth error (for example `access_denied`).
        error: String,
        /// The `state` echoed back.
        state: String,
    },
    /// Wrong path, a repeated parameter, `code` together with `error`, a missing `code` or
    /// `state`, or a bad percent escape.
    Malformed,
}

impl Callback {
    /// Parses a redirect URL (`http://127.0.0.1:<port>/oauth/callback?...`) or a request target
    /// (`/oauth/callback?...`). The path must be exactly [`CALLBACK_PATH`].
    pub fn parse(url_or_target: &str) -> Self {
        Self::try_parse(url_or_target).unwrap_or(Self::Malformed)
    }

    fn try_parse(url_or_target: &str) -> Option<Self> {
        let target = url_or_target.split('#').next()?;
        let target = match target.strip_prefix("http://") {
            Some(rest) => &rest[rest.find('/')?..],
            None => target,
        };
        let (path, query) = target.split_once('?')?;
        if path != CALLBACK_PATH {
            return None;
        }
        let (mut code, mut state, mut error) = (None, None, None);
        for pair in query.split('&') {
            let (name, value) = pair.split_once('=')?;
            let slot = match name {
                "code" => &mut code,
                "state" => &mut state,
                "error" => &mut error,
                _ => continue,
            };
            if slot.replace(percent_decode(value)?).is_some() {
                return None;
            }
        }
        match (code, error, state) {
            (Some(code), None, Some(state)) if !code.is_empty() => {
                Some(Self::Approved { code, state })
            }
            (None, Some(error), Some(state)) => Some(Self::Denied { error, state }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7636_appendix_b_challenge() {
        assert_eq!(
            challenge_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn verifier_from_bytes_is_legal() {
        let verifier = verifier_from_bytes(&[7; 32]);
        assert_eq!(verifier.len(), 43);
        assert!(is_valid_verifier(&verifier));
        assert!(!is_valid_verifier("short"));
    }

    #[test]
    fn redirect_uri_must_be_the_exact_loopback_callback() {
        for good in [
            "http://127.0.0.1:51789/oauth/callback",
            "http://[::1]:8080/oauth/callback",
            "http://127.0.0.1:1/oauth/callback",
        ] {
            assert!(is_loopback_redirect(good), "{good}");
        }
        for bad in [
            "http://localhost:8080/oauth/callback",
            "https://127.0.0.1:8080/oauth/callback",
            "http://127.0.0.1:8080/other",
            "http://127.0.0.1:8080/oauth/callback?x=1",
            "http://127.0.0.1:8080/oauth/callback#frag",
            "http://127.0.0.1/oauth/callback",
            "http://127.0.0.1:0/oauth/callback",
            "http://127.0.0.1:99999/oauth/callback",
            "http://example.com:8080/oauth/callback",
            "http://127.0.0.1:80a/oauth/callback",
            "",
        ] {
            assert!(!is_loopback_redirect(bad), "{bad}");
        }
    }

    #[test]
    fn plain_pkce_is_refused() {
        let mut query = AuthorizeQuery::new(
            "c",
            "http://127.0.0.1:1/oauth/callback",
            "s",
            "v".repeat(43).as_str(),
        );
        assert_eq!(query.validate_parameters(), Ok(()));
        query.code_challenge_method = "plain".into();
        assert_eq!(
            query.validate_parameters().unwrap_err().error,
            OAuthErrorCode::InvalidRequest
        );
    }

    #[test]
    fn callback_round_trips_state_and_code() {
        let url = redirect_with_code("http://127.0.0.1:9/oauth/callback", "a+b/c", "st&te=1");
        assert_eq!(
            Callback::parse(&url),
            Callback::Approved {
                code: "a+b/c".into(),
                state: "st&te=1".into()
            }
        );
        let refused = Callback::parse(&redirect_with_error(
            "http://127.0.0.1:9/oauth/callback",
            OAuthErrorCode::AccessDenied,
            "s",
        ));
        assert_eq!(
            refused,
            Callback::Denied {
                error: "access_denied".into(),
                state: "s".into()
            }
        );
    }

    #[test]
    fn callback_parsing_is_strict() {
        assert!(matches!(
            Callback::parse("/oauth/callback?code=c&state=s"),
            Callback::Approved { .. }
        ));
        for bad in [
            "/oauth/callback?code=c&code=d&state=s",
            "/oauth/callback?code=c&state=s&state=t",
            "/oauth/callback?code=c&error=x&state=s",
            "/oauth/callback?code=%+1&state=s",
            "/oauth/callback?code=%4&state=s",
            "/oauth/callback?code=%zz&state=s",
            "/oauth/callback?code=%ff&state=s",
            "/other?code=c&state=s",
            "/oauth/callback/x?code=c&state=s",
            "http://127.0.0.1:9/elsewhere?code=c&state=s",
            "/oauth/callback?state=s",
            "/oauth/callback?code=c",
            "/oauth/callback?code=&state=s",
            "/oauth/callback",
            "/oauth/callback?code",
        ] {
            assert_eq!(Callback::parse(bad), Callback::Malformed, "{bad}");
        }
        // Unknown parameters are ignored; a fragment is not part of the query.
        assert!(matches!(
            Callback::parse("http://[::1]:9/oauth/callback?code=c&state=s&iss=x#frag"),
            Callback::Approved { .. }
        ));
    }

    #[test]
    fn generated_verifiers_and_states_are_legal_and_distinct() {
        let (a, b) = (generate_verifier(), generate_verifier());
        assert!(is_valid_verifier(&a) && is_valid_verifier(&b));
        assert_ne!(a, b);
        assert_ne!(generate_state(), generate_state());
    }

    #[test]
    fn token_requests_round_trip_through_forms() {
        let requests = [
            TokenRequest::AuthorizationCode {
                code: "c".into(),
                redirect_uri: "http://127.0.0.1:1/oauth/callback".into(),
                code_verifier: "v".into(),
                client_id: "imperium-desktop".into(),
            },
            TokenRequest::DeviceCode {
                device_code: "d".into(),
                client_id: "imperium-cli".into(),
            },
        ];
        for request in requests {
            let form: HashMap<String, String> = request
                .to_form()
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect();
            assert_eq!(TokenRequest::from_form(&form), Ok(request));
        }
        let mut form = HashMap::new();
        form.insert("grant_type".to_string(), "password".to_string());
        assert_eq!(
            TokenRequest::from_form(&form).unwrap_err().error,
            OAuthErrorCode::UnsupportedGrantType
        );
    }

    #[test]
    fn device_errors_use_rfc8628_names() {
        let body = serde_json::to_string(&OAuthError::new(OAuthErrorCode::SlowDown, "x")).unwrap();
        assert!(body.contains("\"slow_down\""));
        assert_eq!(
            OAuthErrorCode::AuthorizationPending.as_str(),
            "authorization_pending"
        );
        assert_eq!(OAuthErrorCode::ExpiredToken.status(), 400);
    }
}
