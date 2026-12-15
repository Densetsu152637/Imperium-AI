//! [`HttpGitHub`]: the GitHub client over GraphQL and REST. It sends the token only to its base
//! URL, never follows a redirect with the token, scrubs every error, and slows down when GitHub
//! says it is rate limited.
//!
//! Proxies: the underlying `reqwest` client keeps honouring `HTTPS_PROXY`, `HTTP_PROXY` and
//! `NO_PROXY`, because users behind a corporate proxy need it. The proxy sees only a TLS tunnel
//! (`CONNECT api.github.com:443`); the certificate of `api.github.com` is still verified, so a
//! proxy cannot read the token or change the host. A proxy is therefore part of the trust path
//! only for availability.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;
use reqwest::{Client, Method, StatusCode, redirect};
use serde_json::{Value, json};

use crate::secret::{Secret, TokenSource, scrub};

/// The only host the daemon sends the token to. No setting, environment variable or file changes
/// it; a different base URL exists only as the argument of [`HttpGitHub::new`], for tests.
pub const API_BASE: &str = "https://api.github.com";

const MAX_LOG_BYTES: usize = 64 * 1024;
const MAX_COMMENT_PAGES: usize = 10;

#[derive(Default)]
struct Limits {
    /// No request before this.
    blocked_until: Option<Instant>,
    /// When the rate-limit window resets, from `x-ratelimit-reset`.
    reset_at: Option<Instant>,
    graphql_remaining: Option<u32>,
    last_cost: u32,
}

pub struct HttpGitHub {
    client: Client,
    base: String,
    tokens: Arc<dyn TokenSource>,
    token: Mutex<Option<Secret>>,
    /// The signed-in user's login, for the search in `failing_prs`.
    login: Mutex<Option<String>>,
    limits: Mutex<Limits>,
    /// Longest a call sleeps for the rate limit; a longer wait is an error instead.
    max_wait: Duration,
    /// GraphQL points kept back: a query is deferred when fewer than `reserve + last cost` remain.
    reserve: u32,
}

impl fmt::Debug for HttpGitHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpGitHub")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

/// Splits `owner/name`, accepting only the characters GitHub allows in each part. An owner never
/// starts with a dot and a name is never `.` or `..` (`.github` is a real name), so no part can
/// climb out of a URL path.
pub fn split_repo(repo: &str) -> Result<(&str, &str), String> {
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    match repo.split_once('/') {
        Some((owner, name))
            if valid(owner)
                && valid(name)
                && !owner.starts_with('.')
                && !matches!(name, "." | "..") =>
        {
            Ok((owner, name))
        }
        _ => Err(format!("not an owner/name repository: {repo:?}")),
    }
}

#[cfg(feature = "test-host")]
fn is_loopback_http(base: &str) -> bool {
    ["http://127.0.0.1", "http://localhost", "http://[::1]"]
        .iter()
        .any(|prefix| {
            base.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
        })
}

impl HttpGitHub {
    /// The client for `https://api.github.com`: what the daemon builds.
    pub fn api(tokens: Arc<dyn TokenSource>) -> Result<Self, String> {
        Self::build(API_BASE.to_string(), tokens)
    }

    /// A client for another base URL, for in-process tests against the fake server. It exists
    /// only with the `test-host` feature, which only this crate's dev-dependencies enable, so no
    /// shipped code can pass a host. Plain `http` is accepted only for a loopback address.
    #[cfg(feature = "test-host")]
    pub fn new(base_url: &str, tokens: Arc<dyn TokenSource>) -> Result<Self, String> {
        let base = base_url.trim_end_matches('/');
        if !(base.starts_with("https://") || is_loopback_http(base)) {
            return Err("the GitHub base URL must be https, or http on loopback".to_string());
        }
        Self::build(base.to_string(), tokens)
    }

    fn build(base: String, tokens: Arc<dyn TokenSource>) -> Result<Self, String> {
        let client = Client::builder()
            // The token must never follow a redirect to another host.
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .user_agent("imperium-github")
            .build()
            .map_err(|error| error.without_url().to_string())?;
        Ok(Self {
            client,
            base,
            tokens,
            token: Mutex::new(None),
            login: Mutex::new(None),
            limits: Mutex::new(Limits::default()),
            max_wait: Duration::from_secs(60),
            reserve: 100,
        })
    }

    /// Sets the longest rate-limit sleep and the GraphQL points kept in reserve.
    pub fn with_rate_policy(mut self, max_wait: Duration, graphql_reserve: u32) -> Self {
        self.max_wait = max_wait;
        self.reserve = graphql_reserve;
        self
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    fn scrub(&self, text: &str) -> String {
        let token = self.token.lock().expect("token lock").clone();
        scrub(text, token.as_ref())
    }

    async fn current_token(&self, refresh: bool) -> Result<Secret, String> {
        let cached = self.token.lock().expect("token lock").clone();
        if let (false, Some(token)) = (refresh, cached) {
            return Ok(token);
        }
        let fresh = self.tokens.token().await?;
        // A new token may belong to another account.
        *self.login.lock().expect("login lock") = None;
        *self.token.lock().expect("token lock") = Some(fresh.clone());
        Ok(fresh)
    }

    /// Waits out a rate limit GitHub reported, or fails when the wait is longer than `max_wait`.
    async fn gate(&self, graphql: bool) -> Result<(), String> {
        let wait = {
            let limits = self.limits.lock().expect("limits lock");
            let now = Instant::now();
            let mut until = limits.blocked_until.filter(|t| *t > now);
            let low = graphql
                && matches!(
                    (limits.graphql_remaining, limits.reset_at),
                    (Some(remaining), Some(reset))
                        if reset > now && remaining < limits.last_cost.saturating_add(self.reserve)
                );
            if low {
                until = until.max(limits.reset_at);
            }
            until.map(|t| t - now)
        };
        match wait {
            None => Ok(()),
            Some(wait) if wait > self.max_wait => Err(format!(
                "GitHub rate limit: the next call is allowed in {}s",
                wait.as_secs() + 1
            )),
            Some(wait) => {
                tokio::time::sleep(wait).await;
                Ok(())
            }
        }
    }

    /// Reads `Retry-After`, `x-ratelimit-remaining` and `x-ratelimit-reset` from a response.
    fn note_headers(&self, headers: &HeaderMap) {
        let number = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        let now = Instant::now();
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut limits = self.limits.lock().expect("limits lock");
        if let Some(seconds) = number("retry-after") {
            let until = now + Duration::from_secs(seconds.min(3600));
            limits.blocked_until = limits.blocked_until.max(Some(until));
        }
        if let Some(reset) = number("x-ratelimit-reset") {
            let delay = Duration::from_secs(reset.saturating_sub(epoch).min(3600));
            limits.reset_at = Some(now + delay);
            if number("x-ratelimit-remaining") == Some(0) && !delay.is_zero() {
                limits.blocked_until = limits.blocked_until.max(Some(now + delay));
            }
        }
    }

    /// One request with the token. A 401 fetches a fresh token from the source and retries once;
    /// a rate-limit answer is recorded and returned as an error. Other statuses come back to
    /// the caller.
    async fn send(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
        graphql: bool,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), String> {
        let mut refresh = false;
        for attempt in 0..2 {
            self.gate(graphql).await?;
            let token = self.current_token(refresh).await?;
            let mut request = self
                .client
                .request(method.clone(), url)
                .bearer_auth(token.expose())
                .header("accept", "application/vnd.github+json")
                .header("x-github-api-version", "2022-11-28");
            if let Some(body) = body {
                request = request.json(body);
            }
            let response = request
                .send()
                .await
                .map_err(|error| scrub(&error.without_url().to_string(), Some(&token)))?;
            let status = response.status();
            let headers = response.headers().clone();
            self.note_headers(&headers);
            let bytes = response
                .bytes()
                .await
                .map_err(|error| scrub(&error.without_url().to_string(), Some(&token)))?
                .to_vec();
            if status == StatusCode::UNAUTHORIZED {
                if attempt == 0 {
                    refresh = true;
                    continue;
                }
                return Err("GitHub rejected the token (401)".to_string());
            }
            let limited = headers.contains_key("retry-after")
                || headers
                    .get("x-ratelimit-remaining")
                    .is_some_and(|v| v.as_bytes() == b"0");
            if status == StatusCode::TOO_MANY_REQUESTS
                || (status == StatusCode::FORBIDDEN && limited)
            {
                return Err(format!("GitHub rate limit ({status}); backing off"));
            }
            return Ok((status, headers, bytes));
        }
        Err("GitHub rejected the token (401)".to_string())
    }

    /// An error for a status that is neither success nor redirect, with GitHub's message scrubbed.
    fn check(&self, status: StatusCode, bytes: &[u8]) -> Result<(), String> {
        if status.is_success() || status.is_redirection() {
            return Ok(());
        }
        let message = serde_json::from_slice::<Value>(bytes)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_string))
            .unwrap_or_default();
        let message: String = message.chars().take(200).collect();
        Err(format!(
            "GitHub returned {status}: {}",
            self.scrub(&message)
        ))
    }

    async fn rest(&self, path: &str, allow_missing: bool) -> Result<Option<Value>, String> {
        let url = format!("{}{path}", self.base);
        let (status, _, bytes) = self.send(Method::GET, &url, None, false).await?;
        if allow_missing && status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        self.check(status, &bytes)?;
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| format!("GitHub sent unreadable JSON: {error}"))
    }

    async fn graphql(
        &self,
        operation: &str,
        query: &str,
        variables: Value,
    ) -> Result<Value, String> {
        let body = json!({"query": query, "operationName": operation, "variables": variables});
        let url = format!("{}/graphql", self.base);
        let (status, _, bytes) = self.send(Method::POST, &url, Some(&body), true).await?;
        self.check(status, &bytes)?;
        let reply: Value = serde_json::from_slice(&bytes)
            .map_err(|error| format!("GitHub sent unreadable JSON: {error}"))?;
        if let Some(first) = reply["errors"].as_array().and_then(|e| e.first()) {
            let message: String = first["message"]
                .as_str()
                .unwrap_or("error")
                .chars()
                .take(200)
                .collect();
            return Err(format!("GitHub GraphQL error: {}", self.scrub(&message)));
        }
        let data = reply["data"].clone();
        if let Some(cost) = data["rateLimit"]["cost"].as_u64() {
            let mut limits = self.limits.lock().expect("limits lock");
            limits.last_cost = u32::try_from(cost).unwrap_or(u32::MAX);
            limits.graphql_remaining = data["rateLimit"]["remaining"]
                .as_u64()
                .map(|r| u32::try_from(r).unwrap_or(u32::MAX));
        }
        Ok(data)
    }
}

mod api;
mod queries;

#[cfg(test)]
mod split_tests {
    use super::split_repo;

    #[test]
    fn dot_parts_cannot_climb_out_of_a_url_path() {
        for bad in [
            "./x",
            "../x",
            ".hidden/x",
            "o/.",
            "o/..",
            "o/",
            "/x",
            "o/a/b",
        ] {
            assert!(split_repo(bad).is_err(), "{bad}");
        }
        assert_eq!(split_repo("o/.github").unwrap(), ("o", ".github"));
        assert_eq!(split_repo("a-b/c_d.e").unwrap(), ("a-b", "c_d.e"));
    }
}
