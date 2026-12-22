//! Search providers behind one trait, and the registry that builds them from `web.search`.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::retry::{RetryPolicy, send_retrying};
use crate::{Hit, WebError, html};

/// The most of a provider's answer that is read.
const SEARCH_BODY_BYTES: usize = 4 * 1024 * 1024;

pub type SearchFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<Hit>, WebError>> + Send + 'a>>;

/// Where `web_search` sends queries; [`Local`], [`Searxng`], [`Brave`], [`Tavily`], [`Kagi`], and
/// [`Exa`] are built in.
pub trait SearchProvider: Send + Sync + fmt::Debug {
    /// Results for `query`, asking for `count` (1 to 20). Extra results are dropped by the caller.
    fn search<'a>(
        &'a self,
        http: &'a reqwest::Client,
        query: &'a str,
        count: usize,
    ) -> SearchFuture<'a>;
}

/// Where the search server the daemon runs on this computer answers, and what it wants to see.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalEndpoint {
    /// `http://127.0.0.1:<port>`.
    pub base_url: String,
    /// The `X-Imperium-Search-Token` of this launch of the server.
    pub token: String,
}

// The token stays out of logs and error messages.
impl fmt::Debug for LocalEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalEndpoint")
            .field("base_url", &self.base_url)
            .field("token", &"<redacted>")
            .finish()
    }
}

pub type LocalEndpointFuture<'a> =
    Pin<Box<dyn Future<Output = Result<LocalEndpoint, WebError>> + Send + 'a>>;

/// The search server the daemon runs on this computer.
pub trait LocalInstance: Send + Sync + fmt::Debug {
    /// Makes sure the server runs, starting it when it does not, and says where it answers.
    /// An error says why there is none: not installed, or it did not start.
    fn endpoint(&self) -> LocalEndpointFuture<'_>;
}

/// What providers may use from `[web]`.
pub struct SearchConfig<'a> {
    /// The daemon's own search server, for `local`; `None` where there is no daemon to run one.
    pub local: Option<&'a Arc<dyn LocalInstance>>,
    /// `web.searxng_url`.
    pub searxng_url: &'a str,
    /// Loads the key for the named provider (its own `web.<name>_key`, else `web.api_key`);
    /// called only by providers that need a key.
    pub api_key: &'a dyn Fn(&str) -> Option<String>,
}

/// Builds a provider from `[web]`, or `None` when its settings are incomplete.
pub type SearchProviderBuilder =
    Box<dyn Fn(&SearchConfig<'_>) -> Option<Arc<dyn SearchProvider>> + Send + Sync>;

/// Provider builders by `web.search` name. The default has `local`, `searxng`, `brave`,
/// `tavily`, `kagi`, and `exa`.
pub struct SearchProviders {
    builders: Vec<(String, SearchProviderBuilder)>,
}

impl Default for SearchProviders {
    fn default() -> Self {
        let mut providers = SearchProviders {
            builders: Vec::new(),
        };
        providers.register("local", |config| {
            config.local.map(|instance| {
                Arc::new(Local::new(Arc::clone(instance))) as Arc<dyn SearchProvider>
            })
        });
        providers.register("searxng", |config| {
            (!config.searxng_url.is_empty()).then(|| {
                Arc::new(Searxng {
                    url: config.searxng_url.to_string(),
                }) as Arc<dyn SearchProvider>
            })
        });
        providers.register("brave", |config| {
            (config.api_key)("brave")
                .map(|api_key| Arc::new(Brave { api_key }) as Arc<dyn SearchProvider>)
        });
        providers.register("tavily", |config| {
            (config.api_key)("tavily")
                .map(|api_key| Arc::new(Tavily { api_key }) as Arc<dyn SearchProvider>)
        });
        providers.register("kagi", |config| {
            (config.api_key)("kagi")
                .map(|api_key| Arc::new(Kagi::new(api_key)) as Arc<dyn SearchProvider>)
        });
        providers.register("exa", |config| {
            (config.api_key)("exa")
                .map(|api_key| Arc::new(Exa::new(api_key)) as Arc<dyn SearchProvider>)
        });
        providers
    }
}

impl SearchProviders {
    /// Adds a provider under `name`, replacing any provider already called that.
    pub fn register(
        &mut self,
        name: &str,
        builder: impl Fn(&SearchConfig<'_>) -> Option<Arc<dyn SearchProvider>> + Send + Sync + 'static,
    ) {
        self.builders.retain(|(existing, _)| existing != name);
        self.builders.push((name.to_string(), Box::new(builder)));
    }

    /// The provider called `name`, or `None` when the name is unknown (such as `none`) or the
    /// provider's settings are incomplete.
    pub fn build(&self, name: &str, config: &SearchConfig<'_>) -> Option<Arc<dyn SearchProvider>> {
        self.builders
            .iter()
            .find(|(existing, _)| existing == name)
            .and_then(|(_, builder)| builder(config))
    }
}

/// SearXNG on this computer, run by the daemon ([`LocalInstance`]). It is a provider even while
/// nothing is installed: its searches then say so.
#[derive(Debug, Clone)]
pub struct Local {
    instance: Arc<dyn LocalInstance>,
    /// A client of its own that never uses a proxy: the shared one follows `HTTP_PROXY`, which
    /// would be handed the token. `None` when it could not be built.
    http: Option<reqwest::Client>,
}

impl Local {
    pub fn new(instance: Arc<dyn LocalInstance>) -> Self {
        Local {
            instance,
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(crate::TIMEOUT)
                .user_agent(crate::USER_AGENT)
                .build()
                .ok(),
        }
    }

    /// One query to the running server. `Err(None)` is a failure worth one more try: no
    /// connection, or a server error.
    async fn ask(
        http: &reqwest::Client,
        endpoint: &LocalEndpoint,
        query: &str,
    ) -> Result<Value, Option<WebError>> {
        let response = http
            .get(format!("{}/search", endpoint.base_url))
            .query(&[("q", query), ("format", "json")])
            .header("X-Imperium-Search-Token", &endpoint.token)
            .send()
            .await
            .map_err(|error| {
                (!error.is_connect()).then(|| {
                    WebError::Http(format!(
                        "local search did not answer: {}",
                        error.without_url()
                    ))
                })
            })?;
        let status = response.status();
        if status.is_server_error() {
            return Err(None);
        }
        if status.as_u16() == 403 {
            return Err(Some(WebError::Http(
                "local search is misconfigured (its JSON format is off)".into(),
            )));
        }
        if !status.is_success() {
            return Err(Some(WebError::Http(format!(
                "local search refused the request (HTTP {})",
                status.as_u16()
            ))));
        }
        let body = crate::read_capped(response, SEARCH_BODY_BYTES).await;
        serde_json::from_str(&body).map_err(|_| {
            Some(WebError::Http(
                "local search did not answer with JSON".into(),
            ))
        })
    }
}

/// The engines that pushed back (`unresponsive_engines`: pairs of a name and a reason), each with
/// the kind of its reason. SearXNG's own text is not repeated: part of it comes from the engine.
fn walled_engines(body: &Value) -> Vec<String> {
    const SHOWN: usize = 10;
    const NAME_CHARS: usize = 40;
    body.get("unresponsive_engines")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|pair| {
            let reason = pair.get(1)?.as_str()?.to_ascii_lowercase();
            let kind = if reason.contains("captcha") {
                "CAPTCHA"
            } else if reason.contains("too many requests") {
                "too many requests"
            } else if reason.contains("access denied") {
                "access denied"
            } else {
                return None;
            };
            let name: String = pair
                .get(0)?
                .as_str()?
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '+'))
                .take(NAME_CHARS)
                .collect();
            Some(format!("{name}: {kind}"))
        })
        .take(SHOWN)
        .collect()
}

impl SearchProvider for Local {
    fn search<'a>(
        &'a self,
        _http: &'a reqwest::Client,
        query: &'a str,
        _count: usize,
    ) -> SearchFuture<'a> {
        Box::pin(async move {
            let http = self
                .http
                .as_ref()
                .ok_or_else(|| WebError::Http("local search has no HTTP client".into()))?;
            // A server that crashed since the last search is started again by the second
            // `endpoint`.
            for _ in 0..2 {
                let endpoint = self.instance.endpoint().await?;
                let body = match Self::ask(http, &endpoint, query).await {
                    Ok(body) => body,
                    Err(Some(error)) => return Err(error),
                    Err(None) => continue,
                };
                let hits = parse_hits(body.get("results"));
                let walled = walled_engines(&body);
                if hits.is_empty() && !walled.is_empty() {
                    return Err(blocked("local search".into(), walled.join(", "), None));
                }
                return Ok(hits);
            }
            Err(WebError::Http("local search failed twice".into()))
        })
    }
}

/// A SearXNG instance with the JSON format enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Searxng {
    pub url: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Brave {
    pub api_key: String,
}

// The key stays out of logs and error messages.
impl fmt::Debug for Brave {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Brave")
            .field("api_key", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Tavily {
    pub api_key: String,
}

// The key stays out of logs and error messages.
impl fmt::Debug for Tavily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tavily")
            .field("api_key", &"<redacted>")
            .finish()
    }
}

const KAGI_URL: &str = "https://kagi.com/api/v0";
const EXA_URL: &str = "https://api.exa.ai";

/// Kagi's Search API (an API token, billed per query).
#[derive(Clone, PartialEq, Eq)]
pub struct Kagi {
    pub api_key: String,
    /// The API root; only tests change it.
    pub base_url: String,
}

impl Kagi {
    pub fn new(api_key: String) -> Self {
        Kagi {
            api_key,
            base_url: KAGI_URL.into(),
        }
    }
}

// The key stays out of logs and error messages.
impl fmt::Debug for Kagi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kagi")
            .field("api_key", &"<redacted>")
            .finish()
    }
}

/// Exa's search API, which returns each result with a text excerpt.
#[derive(Clone, PartialEq, Eq)]
pub struct Exa {
    pub api_key: String,
    /// The API root; only tests change it.
    pub base_url: String,
}

impl Exa {
    pub fn new(api_key: String) -> Self {
        Exa {
            api_key,
            base_url: EXA_URL.into(),
        }
    }
}

// The key stays out of logs and error messages.
impl fmt::Debug for Exa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Exa")
            .field("api_key", &"<redacted>")
            .finish()
    }
}

fn http_error(error: reqwest::Error) -> WebError {
    WebError::Http(error.to_string())
}

/// The JSON a provider answers with. A rate limit or server error is asked again politely
/// (see [`crate::retry`]); an answer that is bot protection or an access rule rather than JSON
/// is [`WebError::Blocked`], and nothing of its text is returned. Errors name the provider's
/// host, never the request's query string or headers (the key is in a header).
async fn json_body(request: reqwest::RequestBuilder) -> Result<Value, WebError> {
    let response = send_retrying(request, &RetryPolicy::default())
        .await
        .map_err(|error| http_error(error.without_url()))?;
    let status = response.status();
    let host = response
        .url()
        .host_str()
        .unwrap_or("the provider")
        .to_string();
    let mitigated = crate::cf_mitigated(response.headers());
    let wait = crate::retry::retry_after(response.headers());
    let body = crate::read_capped(response, SEARCH_BODY_BYTES).await;
    if status.is_success() {
        if let Ok(json) = serde_json::from_str(&body) {
            return Ok(json);
        }
        // Not JSON: usually a challenge page standing in for the answer.
        let title = html::title(&body);
        let text = html::to_text(&body);
        return Err(
            match crate::block::detect(status.as_u16(), mitigated, &body, title.as_deref(), &text) {
                Some(reason) => blocked(host, reason, wait),
                None => WebError::Http(format!("{host} did not answer with JSON")),
            },
        );
    }
    if matches!(status.as_u16(), 401 | 402) {
        return Err(WebError::Http(format!(
            "HTTP {} from {host}: the provider did not accept the key or plan",
            status.as_u16()
        )));
    }
    let title = html::title(&body);
    let text = html::to_text(&body);
    Err(
        match crate::block::detect(status.as_u16(), mitigated, &body, title.as_deref(), &text) {
            Some(reason) => blocked(host, reason, wait),
            None => WebError::Http(format!("HTTP {} from {host}", status.as_u16())),
        },
    )
}

fn blocked(host: String, reason: String, wait: Option<std::time::Duration>) -> WebError {
    WebError::Blocked {
        url: host,
        reason: crate::with_wait(reason, wait),
        tried: Vec::new(),
    }
}

impl SearchProvider for Searxng {
    fn search<'a>(
        &'a self,
        http: &'a reqwest::Client,
        query: &'a str,
        _count: usize,
    ) -> SearchFuture<'a> {
        Box::pin(async move {
            let request = http
                .get(format!("{}/search", self.url.trim_end_matches('/')))
                .query(&[("q", query), ("format", "json")]);
            Ok(parse_hits(json_body(request).await?.get("results")))
        })
    }
}

impl SearchProvider for Brave {
    fn search<'a>(
        &'a self,
        http: &'a reqwest::Client,
        query: &'a str,
        count: usize,
    ) -> SearchFuture<'a> {
        Box::pin(async move {
            let request = http
                .get("https://api.search.brave.com/res/v1/web/search")
                .query(&[("q", query), ("count", &count.to_string())])
                .header("X-Subscription-Token", &self.api_key)
                .header("Accept", "application/json");
            Ok(parse_hits(
                json_body(request).await?.pointer("/web/results"),
            ))
        })
    }
}

impl SearchProvider for Tavily {
    fn search<'a>(
        &'a self,
        http: &'a reqwest::Client,
        query: &'a str,
        count: usize,
    ) -> SearchFuture<'a> {
        Box::pin(async move {
            let request = http
                .post("https://api.tavily.com/search")
                .bearer_auth(&self.api_key)
                .json(&json!({"query": query, "max_results": count}));
            Ok(parse_hits(json_body(request).await?.get("results")))
        })
    }
}

impl SearchProvider for Kagi {
    fn search<'a>(
        &'a self,
        http: &'a reqwest::Client,
        query: &'a str,
        count: usize,
    ) -> SearchFuture<'a> {
        Box::pin(async move {
            let request = http
                .get(format!("{}/search", self.base_url.trim_end_matches('/')))
                .query(&[("q", query), ("limit", &count.to_string())])
                .header("Authorization", format!("Bot {}", self.api_key));
            let body = json_body(request).await?;
            // `t` is 0 for a search result and 1 for related searches, which are not results.
            let results: Vec<Value> = body
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|item| item.get("t").and_then(Value::as_i64) == Some(0))
                .cloned()
                .collect();
            Ok(parse_hits(Some(&Value::Array(results))))
        })
    }
}

impl SearchProvider for Exa {
    fn search<'a>(
        &'a self,
        http: &'a reqwest::Client,
        query: &'a str,
        count: usize,
    ) -> SearchFuture<'a> {
        Box::pin(async move {
            let request = http
                .post(format!("{}/search", self.base_url.trim_end_matches('/')))
                .header("x-api-key", &self.api_key)
                .json(&json!({
                    "query": query,
                    "numResults": count,
                    "contents": {"text": {"maxCharacters": 400}}
                }));
            Ok(parse_hits(json_body(request).await?.get("results")))
        })
    }
}

/// Results from a provider's JSON result list; entries without a URL are skipped.
pub(crate) fn parse_hits(list: Option<&Value>) -> Vec<Hit> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        title: String,
        #[serde(default)]
        url: String,
        #[serde(default, alias = "content", alias = "description", alias = "text")]
        snippet: String,
    }
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| serde_json::from_value::<Raw>(item.clone()).ok())
        .filter(|raw| !raw.url.is_empty())
        .map(|raw| Hit {
            title: html::to_text(&raw.title),
            url: raw.url,
            snippet: html::to_text(&raw.snippet),
        })
        .collect()
}
