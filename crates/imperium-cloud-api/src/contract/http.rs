//! The HTTP plumbing of the contract suite.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::RequestBuilder;
use serde::de::DeserializeOwned;

use super::ContractOptions;
use crate::account::{Balance, Limits};
use crate::catalogue::ModelList;
use crate::chat::ChatRequest;
use crate::currency::Currency;
use crate::error::ErrorBody;
use crate::key::ApiKey;
use crate::policy::{DATA_POLICY_HEADER, DataPolicy, REQUEST_ID_HEADER, RequestId};
use crate::routes;
use crate::scenario::{Scenario, TEST_SCENARIO_HEADER};

/// What the suite knows about the server under test.
pub(crate) struct Ctx {
    pub http: reqwest::Client,
    pub base: String,
    pub key: ApiKey,
    pub options: ContractOptions,
    /// The model chat cases use.
    pub model: String,
    /// The account's billing currency, read from the balance route.
    pub currency: Currency,
    /// The account's default data policy, read from the limits route.
    pub default_policy: DataPolicy,
}

/// A whole answer. A body that broke off is kept as far as it arrived.
pub(crate) struct Reply {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub body: String,
    /// Set when reading the body failed part-way (a dropped connection).
    pub body_error: Option<String>,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_str(&self.body).map_err(|error| {
            format!(
                "status {}: body is not the expected JSON ({error}): {}",
                self.status,
                self.excerpt()
            )
        })
    }

    pub fn error_body(&self) -> Result<ErrorBody, String> {
        self.json::<ErrorBody>()
    }

    /// The start of the body for an error message, with any API key masked.
    pub fn excerpt(&self) -> String {
        crate::key::redact(&self.body).chars().take(300).collect()
    }

    /// Fails unless the status is `want`.
    pub fn expect(&self, want: u16) -> Result<&Self, String> {
        ensure!(
            self.status == want,
            "expected status {want}, got {}: {}",
            self.status,
            self.excerpt()
        );
        Ok(self)
    }

    /// Fails unless the status is `want` and the error body carries `code`.
    pub fn expect_error(
        &self,
        want: u16,
        codes: &[crate::error::ErrorCode],
    ) -> Result<ErrorBody, String> {
        self.expect(want)?;
        let body = self.error_body()?;
        ensure!(
            codes.contains(&body.error.code),
            "expected error code in {codes:?}, got {:?}",
            body.error.code
        );
        ensure!(!body.error.message.is_empty(), "error message is empty");
        Ok(body)
    }
}

/// Options of one chat call.
#[derive(Default, Clone)]
pub(crate) struct ChatCall<'a> {
    pub request_id: Option<&'a str>,
    pub policy: Option<&'a str>,
    pub scenario: Option<Scenario>,
    /// Replaces the suite's key as the bearer token.
    pub bearer: Option<&'a str>,
    /// Send this text as the body instead of the request.
    pub raw_body: Option<&'a str>,
}

static COUNTER: AtomicU64 = AtomicU64::new(1);

/// A fresh ULID for a call.
pub(crate) fn fresh_request_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let count = u128::from(COUNTER.fetch_add(1, Ordering::Relaxed));
    let mixed =
        (u128::from(now.subsec_nanos()) << 40) ^ (count << 8) ^ u128::from(now.as_micros() as u64);
    RequestId::from_parts(now.as_millis() as u64, mixed).to_string()
}

impl Ctx {
    /// Connects and reads the account's currency, default data policy and a chat model.
    pub async fn discover(
        base_url: &str,
        key: &ApiKey,
        options: ContractOptions,
    ) -> Result<Self, String> {
        let base = crate::origin(base_url);
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| format!("cannot build an HTTP client: {error}"))?;
        let mut ctx = Self {
            http,
            base,
            key: key.clone(),
            options,
            model: String::new(),
            currency: Currency::Usd,
            default_policy: DataPolicy::NoTraining,
        };
        let balance: Balance = ctx
            .send(ctx.get(routes::BALANCE))
            .await
            .map_err(|error| format!("cannot reach {}: {error}", ctx.base))?
            .expect(200)
            .map_err(|error| format!("balance route: {error}"))?
            .json()?;
        let limits: Limits = ctx
            .send(ctx.get(routes::LIMITS))
            .await?
            .expect(200)
            .map_err(|error| format!("limits route: {error}"))?
            .json()?;
        let models: ModelList = ctx
            .send(ctx.get(routes::MODELS))
            .await?
            .expect(200)
            .map_err(|error| format!("models route: {error}"))?
            .json()?;
        ctx.currency = balance.currency;
        ctx.default_policy = limits.data_policy;
        ctx.model = match &ctx.options.model {
            Some(model) => model.clone(),
            None => models
                .data
                .iter()
                .find(|entry| entry.serves(limits.data_policy))
                .or(models.data.first())
                .map(|entry| entry.id.clone())
                .ok_or("the catalogue is empty")?,
        };
        Ok(ctx)
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// An authenticated GET.
    pub fn get(&self, path: &str) -> RequestBuilder {
        self.http
            .get(self.url(path))
            .bearer_auth(self.key.expose_secret())
    }

    pub fn get_anonymous(&self, path: &str) -> RequestBuilder {
        self.http.get(self.url(path))
    }

    /// An authenticated POST.
    pub fn post(&self, path: &str) -> RequestBuilder {
        self.http
            .post(self.url(path))
            .bearer_auth(self.key.expose_secret())
    }

    /// Sends a request and reads the whole body, keeping what arrived if it breaks off.
    pub async fn send(&self, request: RequestBuilder) -> Result<Reply, String> {
        let mut response = request
            .send()
            .await
            .map_err(|error| format!("request failed: {error}"))?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let mut bytes = Vec::new();
        let mut body_error = None;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(error) => {
                    body_error = Some(error.to_string());
                    break;
                }
            }
        }
        Ok(Reply {
            status,
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
            body_error,
        })
    }

    /// `GET path` with the suite's key.
    pub async fn fetch(&self, path: &str) -> Result<Reply, String> {
        self.send(self.get(path)).await
    }

    /// `POST /v1/chat/completions`.
    pub async fn chat(&self, request: &ChatRequest, call: ChatCall<'_>) -> Result<Reply, String> {
        let mut builder = self
            .http
            .post(self.url(routes::CHAT_COMPLETIONS))
            .bearer_auth(call.bearer.unwrap_or(self.key.expose_secret()))
            .header("content-type", "application/json");
        if let Some(id) = call.request_id {
            builder = builder.header(REQUEST_ID_HEADER, id);
        }
        if let Some(policy) = call.policy {
            builder = builder.header(DATA_POLICY_HEADER, policy);
        }
        if let Some(scenario) = call.scenario {
            builder = builder.header(TEST_SCENARIO_HEADER, scenario.as_str());
        }
        builder = match call.raw_body {
            Some(raw) => builder.body(raw.to_string()),
            None => builder.body(serde_json::to_string(request).map_err(|e| e.to_string())?),
        };
        self.send(builder).await
    }

    pub fn request(&self, text: &str) -> ChatRequest {
        ChatRequest::user(&self.model, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::KeyKind;
    use crate::oauth::{AccountInfo, DeviceKeyKind, IdentityProvider, TokenResponse};

    #[test]
    fn an_excerpt_of_a_token_response_holds_no_full_key() {
        let key = ApiKey::from_body(KeyKind::Test, "aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345").unwrap();
        let body = serde_json::to_string(&TokenResponse {
            access_token: key.clone(),
            token_type: "Bearer".into(),
            scope: "inference".into(),
            key_kind: DeviceKeyKind::Computer,
            account: AccountInfo {
                email: "a@example.test".into(),
                provider: IdentityProvider::Google,
            },
        })
        .unwrap();
        assert!(
            body.contains(key.expose_secret()),
            "the wire form carries the key"
        );
        let reply = Reply {
            status: 200,
            headers: reqwest::header::HeaderMap::new(),
            body,
            body_error: None,
        };
        let excerpt = reply.excerpt();
        assert!(!excerpt.contains(key.expose_secret()), "{excerpt}");
        assert!(excerpt.contains(&key.to_string()), "{excerpt}");
        // A json error message goes through the same excerpt.
        let message = reply.json::<crate::error::ErrorBody>().unwrap_err();
        assert!(!message.contains(key.expose_secret()), "{message}");
    }
}
