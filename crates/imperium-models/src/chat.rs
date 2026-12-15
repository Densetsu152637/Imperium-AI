use std::fmt;
use std::time::Instant;

use futures_util::StreamExt;
use imperium_api::{
    BillingCurrency, Charged, ChatMessage, Effort, FunctionCall, ToolCall, ToolSpec, Usage,
};
use serde::Deserialize;
use serde_json::json;

use crate::seam::{
    Applied, Enforced, RequestSeam, SeamCompletion, SeamSupport, TokenLogprob, takes_temperature,
};
use crate::sse::DataLines;

/// An OpenAI-compatible endpoint, such as `https://openrouter.ai/api/v1` or
/// `http://127.0.0.1:8080/v1`.
#[derive(Clone)]
pub struct Endpoint {
    pub base_url: String,
    pub api_key: Option<String>,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub messages: &'a [ChatMessage],
    pub tools: &'a [ToolSpec],
    /// For a llama.cpp server: the slot to run the request on (`id_slot`), with the slot's
    /// cached prompt kept and reused (`cache_prompt`). `None` leaves both to the server, and
    /// other endpoints never receive these fields.
    pub slot: Option<u32>,
    /// Most tokens the reply may generate (`max_tokens`); `None` sends none.
    pub max_tokens: Option<u32>,
    /// How hard a model that can reason thinks, sent in the endpoint's own form (see
    /// [`ReasoningStyle`]); `None` for models that cannot reason, which are sent nothing.
    pub effort: Option<Effort>,
}

/// How an endpoint takes a reasoning effort, decided by who serves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningStyle {
    /// `reasoning_effort`: `low`, `medium` or `high` (`max` is sent as `high`, the highest
    /// level every server accepts). OpenAI's Chat Completions, llama.cpp (whose chat template
    /// receives the value; there is no per-request thinking budget, only the server's
    /// `--reasoning-budget`), vLLM, Ollama, and most other OpenAI-compatible services.
    ReasoningEffort,
    /// OpenRouter's `reasoning: {"effort": ...}`, which takes `max` as it is.
    OpenRouter,
    /// Anthropic's OpenAI-compatible endpoint, which ignores `reasoning_effort`: extended
    /// thinking with a token budget, `thinking: {"type": "enabled", "budget_tokens": N}`, at
    /// least 1024 and below `max_tokens`. Claude 5 models think adaptively whatever the budget.
    AnthropicThinking,
    /// No effort control is known (DeepSeek's and Mistral's APIs), so nothing is sent.
    Unsupported,
}

/// Thinking budget sent to Anthropic for each effort, in tokens.
const ANTHROPIC_BUDGETS: [(Effort, u32); 4] = [
    (Effort::Low, 1024),
    (Effort::Medium, 4096),
    (Effort::High, 12_288),
    (Effort::Max, 24_000),
];
/// Smallest thinking budget Anthropic accepts.
const ANTHROPIC_MIN_BUDGET: u32 = 1024;
/// Room for the answer after the thinking budget when the request sets no `max_tokens` (the
/// budget must stay below it); with the largest budget it totals 32,000, the smallest output
/// limit among the Claude models that take a budget.
const ANTHROPIC_REPLY_ROOM: u32 = 8000;

impl ReasoningStyle {
    /// The style for an endpoint, from its base URL's host.
    pub fn for_base_url(base_url: &str) -> Self {
        let after_scheme = base_url
            .split_once("://")
            .map_or(base_url, |(_, rest)| rest);
        let host = after_scheme
            .split(['/', ':'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let on = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
        if on("anthropic.com") {
            ReasoningStyle::AnthropicThinking
        } else if on("openrouter.ai") {
            ReasoningStyle::OpenRouter
        } else if on("deepseek.com") || on("mistral.ai") {
            ReasoningStyle::Unsupported
        } else {
            ReasoningStyle::ReasoningEffort
        }
    }

    /// Adds `effort` to a Chat Completions request body in this style.
    pub fn apply(self, body: &mut serde_json::Value, effort: Effort) {
        match self {
            ReasoningStyle::ReasoningEffort => {
                let level = match effort {
                    Effort::Max => Effort::High,
                    level => level,
                };
                body["reasoning_effort"] = json!(level.as_str());
            }
            ReasoningStyle::OpenRouter => {
                body["reasoning"] = json!({ "effort": effort.as_str() });
            }
            ReasoningStyle::AnthropicThinking => {
                let budget = ANTHROPIC_BUDGETS
                    .iter()
                    .find(|(level, _)| *level == effort)
                    .map_or(ANTHROPIC_MIN_BUDGET, |(_, budget)| *budget);
                let cap = body.get("max_tokens").and_then(serde_json::Value::as_u64);
                let budget = match cap {
                    Some(cap) => {
                        budget.min(u32::try_from(cap).unwrap_or(u32::MAX).saturating_sub(1))
                    }
                    None => {
                        body["max_tokens"] = json!(budget + ANTHROPIC_REPLY_ROOM);
                        budget
                    }
                };
                // A cap too small for the least budget leaves thinking off.
                if budget >= ANTHROPIC_MIN_BUDGET {
                    body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
                }
            }
            ReasoningStyle::Unsupported => {}
        }
    }
}

/// The assembled result of one streamed completion.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Completion {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    /// Absent when the endpoint does not report usage for streamed responses.
    pub usage: Option<Usage>,
    /// When the first generated text arrived, answer or reasoning. A thinking model streams
    /// its reasoning before the answer and counts it in `completion_tokens`, so generation
    /// speed is measured from here; the reasoning itself is not kept (it is streamed to the
    /// caller as [`StreamDelta::Thinking`]).
    pub first_token: Option<Instant>,
    /// Why the reply ended, from the stream's last choice: `stop`, `tool_calls`, or `length`
    /// when it hit `max_tokens`. Absent when the endpoint does not say.
    pub finish_reason: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("request to the model endpoint failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("model endpoint returned HTTP {status}: {body}")]
    Status {
        status: u16,
        body: String,
        /// Seconds until the provider says to try again, from `Retry-After` or a
        /// rate-limit reset header.
        retry_after_s: Option<u64>,
    },
    #[error("could not decode the model's stream: {0}")]
    Decode(String),
    /// The Imperium Cloud gateway refused or failed the call in a way the client reports as it
    /// is, rather than as an HTTP status to retry.
    #[error("{}", .0.message)]
    Cloud(CloudFailure),
}

/// What kind of refusal or failure the Imperium Cloud gateway gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudFailureKind {
    /// `401`: the key was revoked or is unknown; sign in again. Never retried.
    KeyRevoked,
    /// `402`: the balance or a cloud cap is used up. A budget stop: never retried, never
    /// escalated to another paid model.
    BudgetStop,
    /// `403` (a weaker data policy than the account default) or `451` (no route meets the
    /// request's data policy or region). Reported, never retried with a weaker policy.
    PolicyRefused,
    /// A `409` for an id still in flight did not resolve within the allowed time: the result is
    /// lost and the charge, if any, is booked later by the usage reconciliation.
    ResultLost,
    /// The call was refused before anything was sent (no key, a malformed key, a changed host).
    NotSent,
    /// A `409` for an id the gateway had already run and charged: the first attempt's result was
    /// lost. The caller books the charge (known, or unknown when `charged` is `None`), checks its
    /// budgets again and may make the call once more, which gets a new id.
    ChargedConflict,
    /// The gateway failed after the stream began (or answered something unusable): charged.
    Failed,
}

/// A gateway answer the client reports as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudFailure {
    pub kind: CloudFailureKind,
    /// A sentence for the user.
    pub message: String,
    /// What the gateway charged for the calls that ended in this failure (a `request_charged`
    /// conflict, or a stream that failed after it began), to be booked.
    pub charged: Option<Charged>,
    /// The call was (or may have been) charged, but nothing here says by how much: it is booked
    /// as a call of unknown cost, and the usage reconciliation settles it.
    pub cost_unknown: bool,
}

impl ModelError {
    /// Whether the provider refused for now (rate or usage limit, overload) rather than for
    /// good, so waiting and retrying can succeed.
    pub fn is_usage_limit(&self) -> bool {
        matches!(
            self,
            ModelError::Status {
                status: 429 | 503 | 529,
                ..
            }
        )
    }

    /// Whether llama.cpp refused because the request does not fit its KV pool ("Context size
    /// has been exceeded"), so sending it again without the output cap is worth trying.
    pub fn is_context_overflow(&self) -> bool {
        self.to_string().contains("Context size has been exceeded")
    }

    /// What the gateway charged for a call that failed anyway (a charged `409`, a stream that
    /// failed after it began), which usage and budgets still count.
    pub fn charged(&self) -> Option<Charged> {
        match self {
            ModelError::Cloud(failure) => failure.charged,
            _ => None,
        }
    }

    /// Whether the gateway reported that it had already run and charged this call
    /// ([`CloudFailureKind::ChargedConflict`]).
    pub fn is_charged_conflict(&self) -> bool {
        matches!(
            self,
            ModelError::Cloud(CloudFailure {
                kind: CloudFailureKind::ChargedConflict,
                ..
            })
        )
    }

    /// Whether the call was charged by an amount that is not known.
    pub fn cost_unknown(&self) -> bool {
        matches!(
            self,
            ModelError::Cloud(CloudFailure {
                cost_unknown: true,
                ..
            })
        )
    }

    /// Whether the Imperium Cloud gateway stopped the call for a used-up balance or cap (`402`):
    /// a budget stop, never retried and never moved to another paid model.
    pub fn is_budget_stop(&self) -> bool {
        matches!(
            self,
            ModelError::Cloud(CloudFailure {
                kind: CloudFailureKind::BudgetStop,
                ..
            })
        )
    }

    /// When the provider says to retry, in seconds, if it said.
    pub fn retry_after_s(&self) -> Option<u64> {
        match self {
            ModelError::Status { retry_after_s, .. } => *retry_after_s,
            _ => None,
        }
    }
}

/// Seconds to wait from `Retry-After` (seconds) or common reset headers (seconds, or an RFC
/// 3339 time).
pub(crate) fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let names = [
        "retry-after",
        "x-ratelimit-reset-requests",
        "x-ratelimit-reset-tokens",
        "x-ratelimit-reset",
        "anthropic-ratelimit-requests-reset",
        "anthropic-ratelimit-tokens-reset",
    ];
    names
        .iter()
        .filter_map(|name| headers.get(*name)?.to_str().ok())
        .filter_map(parse_wait)
        .max()
}

fn parse_wait(value: &str) -> Option<u64> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<f64>() {
        return Some(seconds.ceil().max(0.0) as u64);
    }
    // Durations such as "6m0s" or "1.5s".
    if value.ends_with('s') && value.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        let mut total = 0.0;
        let mut number = String::new();
        for c in value.chars() {
            if c.is_ascii_digit() || c == '.' {
                number.push(c);
                continue;
            }
            let unit = match c {
                'h' => 3600.0,
                'm' => 60.0,
                's' => 1.0,
                _ => return None,
            };
            total += std::mem::take(&mut number).parse::<f64>().ok()? * unit;
        }
        return Some(total.ceil() as u64);
    }
    None
}

/// A fragment of a streamed completion as it arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamDelta<'a> {
    /// A fragment of the reply.
    Text(&'a str),
    /// A fragment of a thinking model's reasoning (`reasoning_content` or `reasoning`). It is
    /// for display only: it is not part of [`Completion::text`] and never goes back to a model.
    Thinking(&'a str),
}

/// Streams a chat completion, calling `on_text` with each text fragment as it arrives, and
/// returns the assembled text, tool calls, and usage.
pub async fn stream_chat(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: ChatRequest<'_>,
    on_text: impl FnMut(&str),
) -> Result<Completion, ModelError> {
    stream_chat_with(http, endpoint, request, None, on_text).await
}

/// [`stream_chat`] with the fields of the JSON object `extra_body` added to the request body
/// (replacing a field of the same name), for options a server takes that the request does not
/// model, such as `chat_template_kwargs`.
pub async fn stream_chat_with(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: ChatRequest<'_>,
    extra_body: Option<&serde_json::Value>,
    mut on_text: impl FnMut(&str),
) -> Result<Completion, ModelError> {
    stream_chat_deltas(http, endpoint, request, extra_body, |delta| {
        if let StreamDelta::Text(text) = delta {
            on_text(text);
        }
    })
    .await
}

/// [`stream_chat_with`] that also hands over the model's reasoning, as it arrives.
pub async fn stream_chat_deltas(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: ChatRequest<'_>,
    extra_body: Option<&serde_json::Value>,
    on_delta: impl FnMut(StreamDelta<'_>),
) -> Result<Completion, ModelError> {
    stream_chat_seam(http, endpoint, request, extra_body, None, on_delta)
        .await
        .map(|sent| sent.completion)
}

/// A raw completion's request: the text the model continues, as it reads it.
#[derive(Debug, Clone, Copy)]
pub struct RawRequest<'a> {
    pub model: &'a str,
    pub prompt: &'a str,
    pub max_tokens: Option<u32>,
    /// For a llama.cpp server: the slot to run the request on (`id_slot`), as for a chat
    /// request; see [`ChatRequest::slot`].
    pub slot: Option<u32>,
}

/// How a request's seam is sent to one endpoint: the form it takes a schema in, and whether it
/// takes log probabilities.
#[derive(Debug, Clone, Copy, Default)]
pub struct SeamWire<'a> {
    pub seam: Option<&'a RequestSeam>,
    pub support: SeamSupport,
}

/// [`stream_chat_deltas`] with the request's seam (`wire`): the schema, tool choice, log
/// probabilities and temperature it sets are written as the endpoint takes them, and what the
/// endpoint gave back (the log probabilities, the way the schema was enforced) is returned
/// with the completion.
pub async fn stream_chat_seam(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: ChatRequest<'_>,
    extra_body: Option<&serde_json::Value>,
    wire: Option<SeamWire<'_>>,
    mut on_delta: impl FnMut(StreamDelta<'_>),
) -> Result<SeamCompletion, ModelError> {
    let url = format!(
        "{}/chat/completions",
        endpoint.base_url.trim_end_matches('/')
    );
    let has_tools = !request.tools.is_empty();
    let model = request.model;
    let mut body = request_body(request, ReasoningStyle::for_base_url(&endpoint.base_url));
    let applied = match wire {
        Some(SeamWire {
            seam: Some(seam),
            support,
        }) => seam.apply(&mut body, support, model, has_tools),
        _ => Applied::default(),
    };
    // Claimed only when the schema was written.
    let enforced = applied.schema;
    let asked_logprobs = applied.logprobs;
    if let Some(extra) = extra_body {
        merge_extra(&mut body, extra);
    }
    if enforced.is_some() {
        require_parameters(&mut body, &endpoint.base_url);
    }
    let mut builder = http.post(url).json(&body);
    if let Some(key) = &endpoint.api_key {
        builder = builder.bearer_auth(key);
    }
    let response = builder.send().await?;
    let status = response.status();
    if !status.is_success() {
        let retry_after_s = retry_after(response.headers());
        let body = response.text().await.unwrap_or_default();
        return Err(ModelError::Status {
            status: status.as_u16(),
            body: imperium_api::mask_keys(&body).chars().take(2000).collect(),
            retry_after_s,
        });
    }

    let mut assembler = Assembler::default();
    let mut lines = DataLines::default();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        for payload in lines.push(&chunk?) {
            if payload == "[DONE]" {
                return Ok(assembler.finish_seam(enforced, asked_logprobs));
            }
            let chunk: StreamChunk = serde_json::from_str(&payload)
                .map_err(|error| ModelError::Decode(format!("{error} in {payload}")))?;
            let fragments = assembler.apply(chunk);
            if let Some(thinking) = &fragments.thinking {
                on_delta(StreamDelta::Thinking(thinking));
            }
            if let Some(text) = &fragments.text {
                on_delta(StreamDelta::Text(text));
            }
        }
    }
    Ok(assembler.finish_seam(enforced, asked_logprobs))
}

/// A raw completion (no chat template) on the endpoint's `/completions` route: `prompt` as the
/// model reads it, the reply streamed to `on_text`. The seam's temperature, other sampling
/// fields and log probabilities apply; its schema, tool choice and thinking cap have no meaning here and are
/// not sent.
pub async fn stream_completion(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: RawRequest<'_>,
    seam: &RequestSeam,
    support: SeamSupport,
    mut on_text: impl FnMut(&str),
) -> Result<SeamCompletion, ModelError> {
    let RawRequest {
        model,
        prompt,
        max_tokens,
        slot,
    } = request;
    let url = format!("{}/completions", endpoint.base_url.trim_end_matches('/'));
    let mut body = json!({
        "model": model,
        "prompt": imperium_api::mask_keys(prompt),
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if let Some(max_tokens) = max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(slot) = slot {
        // The same pin as a chat request's: the slot's cached prompt is reused.
        body["id_slot"] = json!(slot);
        body["cache_prompt"] = json!(true);
    }
    if support.temperature
        && takes_temperature(model)
        && let Some(temperature) = seam.temperature
    {
        body["temperature"] = json!(temperature);
    }
    seam.apply_sampling(&mut body, support, model);
    let asked_logprobs = support.logprobs && seam.logprobs.is_some();
    if asked_logprobs {
        // The completions route takes the alternatives' count as `logprobs` itself.
        body["logprobs"] = json!(seam.logprobs.unwrap_or(0).max(1));
    }
    let mut builder = http.post(url).json(&body);
    if let Some(key) = &endpoint.api_key {
        builder = builder.bearer_auth(key);
    }
    let response = builder.send().await?;
    let status = response.status();
    if !status.is_success() {
        let retry_after_s = retry_after(response.headers());
        let body = response.text().await.unwrap_or_default();
        return Err(ModelError::Status {
            status: status.as_u16(),
            body: imperium_api::mask_keys(&body).chars().take(2000).collect(),
            retry_after_s,
        });
    }
    let mut assembler = Assembler::default();
    let mut lines = DataLines::default();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        for payload in lines.push(&chunk?) {
            if payload == "[DONE]" {
                return Ok(assembler.finish_seam(None, asked_logprobs));
            }
            let chunk: CompletionChunk = serde_json::from_str(&payload)
                .map_err(|error| ModelError::Decode(format!("{error} in {payload}")))?;
            if let Some(text) = assembler.apply_completion(chunk) {
                on_text(&text);
            }
        }
    }
    Ok(assembler.finish_seam(None, asked_logprobs))
}

/// On OpenRouter, a request whose schema is enforced is routed only to a provider that takes
/// every parameter sent: one that would drop the schema is never chosen. Set after the
/// configured extra body, which cannot undo it.
fn require_parameters(body: &mut serde_json::Value, base_url: &str) {
    if on_host(base_url, "openrouter.ai") {
        if !body["provider"].is_object() {
            body["provider"] = json!({});
        }
        body["provider"]["require_parameters"] = json!(true);
    }
}

/// Whether `base_url` is served by `domain` or a subdomain of it.
pub(crate) fn on_host(base_url: &str, domain: &str) -> bool {
    let host = base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest)
        .split(['/', ':'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Adds the fields of the object `extra` to `body`, replacing a field of the same name, except
/// that `chat_template_kwargs` objects are merged: the engine's own keys (`enable_thinking`)
/// stay unless `extra` names them, so an explicit `--chat-template-kwargs` with other keys does
/// not drop the engine's switch.
pub(crate) fn merge_extra(body: &mut serde_json::Value, extra: &serde_json::Value) {
    let (Some(fields), Some(extra)) = (body.as_object_mut(), extra.as_object()) else {
        return;
    };
    for (key, value) in extra {
        if key == "chat_template_kwargs"
            && let (Some(Some(mine)), Some(theirs)) = (
                fields.get_mut(key).map(serde_json::Value::as_object_mut),
                value.as_object(),
            )
        {
            for (name, setting) in theirs {
                mine.insert(name.clone(), setting.clone());
            }
            continue;
        }
        fields.insert(key.clone(), value.clone());
    }
}

/// The JSON body of a streamed chat completion request.
/// The messages in their wire shape, with every Imperium key in any text masked: a key in a user
/// prompt, a hook's context, an instruction file or a tool's result never reaches a model, of
/// any provider. Masked once here, at the request, whatever put it there.
fn masked_messages(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
    fn mask(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(text) => {
                if let std::borrow::Cow::Owned(masked) = imperium_api::mask_keys(text) {
                    *text = masked;
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(mask),
            serde_json::Value::Object(fields) => fields.values_mut().for_each(mask),
            _ => {}
        }
    }
    messages
        .iter()
        .map(|message| {
            let mut wire = message.to_wire();
            mask(&mut wire);
            wire
        })
        .collect()
}

pub(crate) fn request_body(request: ChatRequest<'_>, style: ReasoningStyle) -> serde_json::Value {
    let mut body = json!({
        "model": request.model,
        "messages": masked_messages(request.messages),
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if !request.tools.is_empty() {
        body["tools"] = request.tools.iter().map(ToolSpec::to_wire).collect();
    }
    if let Some(slot) = request.slot {
        // llama.cpp's chat endpoint passes these on to its completion task. A pinned slot that
        // holds another prompt still has it saved to the host cache and the agent's own prompt
        // restored, but only under the server's default `--slot-prompt-similarity` (never 0);
        // see `LlamaCpp::launch_args`.
        body["id_slot"] = json!(slot);
        body["cache_prompt"] = json!(true);
    }
    if let Some(max_tokens) = request.max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(effort) = request.effort {
        style.apply(&mut body, effort);
        // llama.cpp has no per-request thinking budget, but its chat template switches
        // thinking with `enable_thinking`. Only `low` on a slot (a local llama.cpp model)
        // sends it, as false; every other effort sends nothing, so those request bodies are
        // as they were and the template's own default applies (also when adaptive effort
        // returns from `low`). An explicit `extra_body` is merged over it (`merge_extra`).
        if request.slot.is_some() && effort == Effort::Low {
            body["chat_template_kwargs"] = json!({ "enable_thinking": false });
        }
    }
    body
}

#[derive(Debug, Deserialize)]
pub(crate) struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Delta,
    #[serde(default)]
    finish_reason: Option<String>,
    #[serde(default)]
    logprobs: Option<WireLogprobs>,
}

/// A chunk's token log probabilities (`choices[].logprobs.content`).
#[derive(Debug, Default, Deserialize)]
struct WireLogprobs {
    #[serde(default)]
    content: Vec<WireTokenLogprob>,
}

#[derive(Debug, Deserialize)]
struct WireTokenLogprob {
    #[serde(default)]
    token: String,
    #[serde(default)]
    logprob: f64,
    #[serde(default)]
    top_logprobs: Vec<WireTopLogprob>,
}

#[derive(Debug, Deserialize)]
struct WireTopLogprob {
    #[serde(default)]
    token: String,
    #[serde(default)]
    logprob: f64,
}

/// A chunk of a raw completion's stream.
#[derive(Debug, Deserialize)]
pub(crate) struct CompletionChunk {
    #[serde(default)]
    choices: Vec<CompletionChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct CompletionChoice {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    finish_reason: Option<String>,
    #[serde(default)]
    logprobs: Option<CompletionLogprobs>,
}

/// The completions route's log probabilities: parallel arrays.
#[derive(Debug, Default, Deserialize)]
struct CompletionLogprobs {
    #[serde(default)]
    tokens: Vec<String>,
    #[serde(default)]
    token_logprobs: Vec<Option<f64>>,
    #[serde(default)]
    top_logprobs: Vec<Option<std::collections::BTreeMap<String, f64>>>,
}

#[derive(Debug, Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    /// A thinking model's reasoning: llama.cpp sends `reasoning_content` (b12180,
    /// `server_chat_msg_diff_to_json_oaicompat`); some OpenAI-compatible services `reasoning`.
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ToolCallDelta>,
}

#[derive(Debug, Deserialize)]
struct ToolCallDelta {
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<FunctionDelta>,
}

#[derive(Debug, Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    /// The Imperium Cloud gateway's addition: what the ledger charged, in micro-units of
    /// `currency`.
    #[serde(default)]
    cost_micro: Option<i64>,
    #[serde(default)]
    currency: Option<String>,
}

impl WireUsage {
    fn charge(&self) -> Option<Charged> {
        let currency = match self.currency.as_deref()? {
            "AUD" => BillingCurrency::Aud,
            "USD" => BillingCurrency::Usd,
            _ => return None,
        };
        Some(Charged {
            micro: self.cost_micro?,
            currency,
        })
    }
}

#[derive(Debug, Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: u64,
}

/// The `type` of every tool call the Chat Completions API returns.
fn function_kind() -> String {
    "function".to_string()
}

/// Accumulates streamed deltas; tool calls arrive in fragments keyed by index.
#[derive(Debug, Default)]
pub(crate) struct Assembler {
    /// Whether the endpoint's `usage.cost_micro` is the gateway's charge (only the Imperium Cloud
    /// client says so; any other endpoint's figure is ignored).
    pub(crate) trust_charge: bool,
    text: String,
    tool_calls: Vec<ToolCall>,
    usage: Option<Usage>,
    first_token: Option<Instant>,
    finish_reason: Option<String>,
    logprobs: Vec<TokenLogprob>,
}

/// What one chunk carried for display: reasoning and reply text.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Fragments {
    pub(crate) thinking: Option<String>,
    pub(crate) text: Option<String>,
}

impl Assembler {
    /// An assembler that takes the stream's `usage.cost_micro` as the gateway's charge.
    pub(crate) fn trusting_the_charge() -> Self {
        Assembler {
            trust_charge: true,
            ..Assembler::default()
        }
    }

    /// Applies one chunk and returns its reasoning and text fragments, if any.
    pub(crate) fn apply(&mut self, chunk: StreamChunk) -> Fragments {
        if let Some(usage) = chunk.usage {
            let charged = usage.charge().filter(|_| self.trust_charge);
            self.usage = Some(Usage {
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                cached_tokens: usage
                    .prompt_tokens_details
                    .map_or(0, |details| details.cached_tokens),
                charged,
                cost_unknown: false,
            });
        }
        let Some(choice) = chunk.choices.into_iter().next() else {
            return Fragments::default();
        };
        if choice.finish_reason.is_some() {
            self.finish_reason = choice.finish_reason;
        }
        if let Some(logprobs) = choice.logprobs {
            self.logprobs.extend(logprobs.content.into_iter().map(|t| {
                TokenLogprob {
                    token: t.token,
                    logprob: t.logprob,
                    top: t
                        .top_logprobs
                        .into_iter()
                        .map(|a| (a.token, a.logprob))
                        .collect(),
                }
            }));
        }
        let delta = choice.delta;
        let generated =
            |text: &Option<String>| text.as_deref().is_some_and(|text| !text.is_empty());
        if generated(&delta.content)
            || generated(&delta.reasoning_content)
            || generated(&delta.reasoning)
        {
            self.first_token.get_or_insert_with(Instant::now);
        }
        for fragment in delta.tool_calls {
            while self.tool_calls.len() <= fragment.index {
                self.tool_calls.push(ToolCall {
                    id: String::new(),
                    kind: function_kind(),
                    function: FunctionCall {
                        name: String::new(),
                        arguments: String::new(),
                    },
                });
            }
            let call = &mut self.tool_calls[fragment.index];
            if let Some(id) = fragment.id {
                call.id = id;
            }
            if let Some(function) = fragment.function {
                call.function
                    .name
                    .push_str(&function.name.unwrap_or_default());
                call.function
                    .arguments
                    .push_str(&function.arguments.unwrap_or_default());
            }
        }
        // A server that sends the same reasoning under both names must not show it twice:
        // `reasoning_content` wins when it has text, else `reasoning`.
        let thinking = delta
            .reasoning_content
            .filter(|text| !text.is_empty())
            .or(delta.reasoning.filter(|text| !text.is_empty()))
            .unwrap_or_default();
        let text = delta.content.filter(|text| !text.is_empty());
        if let Some(text) = &text {
            self.text.push_str(text);
        }
        Fragments {
            thinking: (!thinking.is_empty()).then_some(thinking),
            text,
        }
    }

    /// One chunk of a raw completion: its usage, finish reason, text (returned) and log
    /// probabilities.
    pub(crate) fn apply_completion(&mut self, chunk: CompletionChunk) -> Option<String> {
        if let Some(usage) = chunk.usage {
            self.usage = Some(Usage {
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                cached_tokens: usage
                    .prompt_tokens_details
                    .map_or(0, |details| details.cached_tokens),
                charged: None,
                cost_unknown: false,
            });
        }
        let choice = chunk.choices.into_iter().next()?;
        if choice.finish_reason.is_some() {
            self.finish_reason = choice.finish_reason;
        }
        if let Some(logprobs) = choice.logprobs {
            for (i, token) in logprobs.tokens.into_iter().enumerate() {
                let logprob = logprobs
                    .token_logprobs
                    .get(i)
                    .copied()
                    .flatten()
                    .unwrap_or(f64::NEG_INFINITY);
                let top = logprobs
                    .top_logprobs
                    .get(i)
                    .cloned()
                    .flatten()
                    .map(|m| m.into_iter().collect())
                    .unwrap_or_default();
                self.logprobs.push(TokenLogprob {
                    token,
                    logprob,
                    top,
                });
            }
        }
        let text = choice.text.filter(|text| !text.is_empty())?;
        self.first_token.get_or_insert_with(Instant::now);
        self.text.push_str(&text);
        Some(text)
    }

    pub(crate) fn finish(self) -> Completion {
        Completion {
            text: self.text,
            tool_calls: self.tool_calls,
            usage: self.usage,
            first_token: self.first_token,
            finish_reason: self.finish_reason,
        }
    }

    /// [`Assembler::finish`] with the seam's results: the log probabilities when they were
    /// asked for and arrived, and how the schema was enforced.
    pub(crate) fn finish_seam(
        mut self,
        enforced: Option<Enforced>,
        asked_logprobs: bool,
    ) -> SeamCompletion {
        let logprobs = std::mem::take(&mut self.logprobs);
        SeamCompletion {
            completion: self.finish(),
            logprobs: (asked_logprobs && !logprobs.is_empty()).then_some(logprobs),
            enforced,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn llama_cpp_context_overflow_is_told_from_other_refusals() {
        let status = |status: u16, body: &str| ModelError::Status {
            status,
            body: body.into(),
            retry_after_s: None,
        };
        assert!(status(400, "Context size has been exceeded.").is_context_overflow());
        assert!(
            status(500, "{\"error\":\"Context size has been exceeded\"}").is_context_overflow()
        );
        assert!(!status(400, "invalid request").is_context_overflow());
        assert!(!status(429, "slow down").is_context_overflow());
        assert!(!ModelError::Decode("bad frame".into()).is_context_overflow());
    }

    use super::*;
    use crate::seam::SamplingFields;
    use axum::Router;
    use axum::routing::post;

    async fn fake_endpoint(body: &'static str) -> Endpoint {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || async move { ([("content-type", "text/event-stream")], body) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Endpoint {
            base_url,
            api_key: Some("k".into()),
        }
    }

    /// An endpoint that keeps the last request body it was sent and answers `reply`.
    async fn recording_endpoint(
        route: &'static str,
        reply: &'static str,
    ) -> (
        Endpoint,
        std::sync::Arc<std::sync::Mutex<Option<serde_json::Value>>>,
    ) {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let kept = std::sync::Arc::clone(&seen);
        let app = Router::new().route(
            route,
            post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let kept = std::sync::Arc::clone(&kept);
                async move {
                    *kept.lock().unwrap() = Some(body);
                    ([("content-type", "text/event-stream")], reply)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (
            Endpoint {
                base_url,
                api_key: None,
            },
            seen,
        )
    }

    fn plain_request<'a>(messages: &'a [ChatMessage]) -> ChatRequest<'a> {
        ChatRequest {
            model: "m",
            messages,
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        }
    }

    #[tokio::test]
    async fn the_seam_is_sent_in_the_form_the_endpoint_takes_and_its_results_come_back() {
        let (endpoint, seen) = recording_endpoint(
            "/v1/chat/completions",
            concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"\\\"a\\\"\"},\"logprobs\":{\"content\":[{\"token\":\"a\",\"logprob\":-0.5,\"top_logprobs\":[{\"token\":\"a\",\"logprob\":-0.5},{\"token\":\"b\",\"logprob\":-1.5}]}]}}]}

",
                "data: [DONE]

",
            ),
        )
        .await;
        let seam = RequestSeam {
            schema: Some(r#"{"type":"string"}"#.into()),
            logprobs: Some(2),
            temperature: Some(0.25),
            top_p: Some(0.8),
            top_k: Some(20),
            thinking_cap: Some(999),
            ..RequestSeam::default()
        };
        let messages = [ChatMessage::user("hi")];
        let sent = stream_chat_seam(
            &reqwest::Client::new(),
            &endpoint,
            plain_request(&messages),
            None,
            Some(SeamWire {
                seam: Some(&seam),
                support: SeamSupport {
                    schema: Some(Enforced::Native),
                    logprobs: true,
                    raw: false,
                    temperature: true,
                    sampling: SamplingFields {
                        top_k: false,
                        ..SamplingFields::ALL
                    },
                },
            }),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(sent.enforced, Some(Enforced::Native));
        let tokens = sent.logprobs.expect("log probabilities came back");
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].top, vec![("a".into(), -0.5), ("b".into(), -1.5)]);
        let body = seen.lock().unwrap().clone().unwrap();
        assert_eq!(body["response_format"]["json_schema"]["strict"], true);
        assert_eq!(body["logprobs"], true);
        assert_eq!(body["top_logprobs"], 2);
        assert_eq!(body["temperature"], 0.25);
        assert_eq!(body["top_p"], 0.8);
        assert!(body.get("top_k").is_none(), "this endpoint sends no top_k");
        assert!(
            !body.to_string().contains("999"),
            "the thinking cap is reserved"
        );

        // A request with no seam is sent as it always was.
        stream_chat_seam(
            &reqwest::Client::new(),
            &endpoint,
            plain_request(&messages),
            None,
            None,
            |_| {},
        )
        .await
        .unwrap();
        let body = seen.lock().unwrap().clone().unwrap();
        for field in [
            "response_format",
            "json_schema",
            "logprobs",
            "temperature",
            "tool_choice",
        ] {
            assert!(body.get(field).is_none(), "{field}");
        }
    }

    #[test]
    fn openrouter_is_told_to_require_the_parameters_sent() {
        let mut body = json!({ "provider": { "order": ["a"], "require_parameters": false } });
        require_parameters(&mut body, "https://openrouter.ai/api/v1");
        assert_eq!(body["provider"]["require_parameters"], true);
        assert_eq!(
            body["provider"]["order"][0], "a",
            "the configured routing is kept"
        );
        let mut body = json!({});
        require_parameters(&mut body, "https://api.openai.com/v1");
        assert!(body.get("provider").is_none());
        assert!(on_host("https://eu.openrouter.ai/api/v1", "openrouter.ai"));
        assert!(!on_host("https://notopenrouter.ai/v1", "openrouter.ai"));
    }

    #[tokio::test]
    async fn a_raw_completion_goes_to_the_completions_route_without_a_template() {
        let (endpoint, seen) = recording_endpoint(
            "/v1/completions",
            concat!(
                "data: {\"choices\":[{\"text\":\"4\",\"logprobs\":{\"tokens\":[\"4\"],\"token_logprobs\":[-0.1],\"top_logprobs\":[{\"4\":-0.1}]}}]}

",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}

",
                "data: [DONE]

",
            ),
        )
        .await;
        let mut streamed = String::new();
        let sent = stream_completion(
            &reqwest::Client::new(),
            &endpoint,
            RawRequest {
                model: "m",
                prompt: "2+2=",
                max_tokens: Some(4),
                slot: Some(2),
            },
            &RequestSeam {
                logprobs: Some(1),
                temperature: Some(0.0),
                top_k: Some(5),
                schema: Some("{}".into()),
                ..RequestSeam::default()
            },
            SeamSupport {
                schema: None,
                logprobs: true,
                raw: true,
                temperature: true,
                sampling: SamplingFields::ALL,
            },
            |t| streamed.push_str(t),
        )
        .await
        .unwrap();
        assert_eq!(streamed, "4");
        assert_eq!(sent.completion.text, "4");
        assert_eq!(sent.completion.usage.map(|u| u.prompt_tokens), Some(3));
        assert_eq!(sent.logprobs.map(|t| t[0].logprob), Some(-0.1));
        let body = seen.lock().unwrap().clone().unwrap();
        assert_eq!(body["prompt"], "2+2=");
        assert!(body.get("messages").is_none() && body.get("response_format").is_none());
        assert_eq!(body["max_tokens"], 4);
        assert_eq!(body["top_k"], 5);
        assert_eq!(body["id_slot"], 2, "a raw completion pins its slot too");
    }

    #[tokio::test]
    async fn text_tool_calls_and_usage_are_assembled_from_the_stream() {
        let endpoint = fake_endpoint(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"pa\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"th\\\":\\\"a\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":5,\"prompt_tokens_details\":{\"cached_tokens\":4}}}\n\n",
            "data: [DONE]\n\n",
        ))
        .await;

        let mut streamed = String::new();
        let completion = stream_chat(
            &reqwest::Client::new(),
            &endpoint,
            ChatRequest {
                model: "m",
                messages: &[ChatMessage::user("hi")],
                tools: &[],
                slot: None,
                max_tokens: None,
                effort: None,
            },
            |text| streamed.push_str(text),
        )
        .await
        .unwrap();

        assert_eq!(streamed, "Hello");
        assert_eq!(completion.text, "Hello");
        assert_eq!(completion.tool_calls.len(), 1);
        assert_eq!(completion.tool_calls[0].id, "c1");
        assert_eq!(completion.tool_calls[0].function.name, "read_file");
        assert_eq!(
            completion.tool_calls[0].function.arguments,
            r#"{"path":"a"}"#
        );
        assert_eq!(
            completion.usage,
            Some(Usage {
                prompt_tokens: 12,
                completion_tokens: 5,
                cached_tokens: 4,
                charged: None,
                cost_unknown: false,
            })
        );
    }

    #[tokio::test]
    async fn reasoning_marks_the_first_token_without_becoming_reply_text() {
        let endpoint = fake_endpoint(concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me think\"}}]}

",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\" more\"}}]}

",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":40}}

",
            "data: [DONE]

",
        ))
        .await;

        let mut streamed = String::new();
        let before = Instant::now();
        let completion = stream_chat(
            &reqwest::Client::new(),
            &endpoint,
            ChatRequest {
                model: "m",
                messages: &[],
                tools: &[],
                slot: None,
                max_tokens: None,
                effort: None,
            },
            |text| streamed.push_str(text),
        )
        .await
        .unwrap();

        assert!(streamed.is_empty() && completion.text.is_empty());
        assert!(completion.first_token.is_some_and(|first| first >= before));
    }

    #[tokio::test]
    async fn reasoning_streams_as_thinking_deltas_in_order_with_the_reply() {
        let endpoint = fake_endpoint(concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\" think\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Done\"}}]}\n\n",
            "data: [DONE]\n\n",
        ))
        .await;
        let mut seen: Vec<(bool, String)> = Vec::new();
        let completion = stream_chat_deltas(
            &reqwest::Client::new(),
            &endpoint,
            ChatRequest {
                model: "m",
                messages: &[],
                tools: &[],
                slot: None,
                max_tokens: None,
                effort: None,
            },
            None,
            |delta| match delta {
                StreamDelta::Thinking(text) => seen.push((true, text.into())),
                StreamDelta::Text(text) => seen.push((false, text.into())),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            seen,
            vec![
                (true, "Let me".to_string()),
                (true, " think".to_string()),
                (false, "Done".to_string())
            ]
        );
        // The reasoning is display-only: the assembled reply holds none of it.
        assert_eq!(completion.text, "Done");
    }

    #[tokio::test]
    async fn a_chunk_carrying_both_reasoning_fields_shows_it_once() {
        let endpoint = fake_endpoint(concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Same\",\"reasoning\":\"Same\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"\",\"reasoning\":\" next\"}}]}\n\n",
            "data: [DONE]\n\n",
        ))
        .await;
        let mut thought = String::new();
        stream_chat_deltas(
            &reqwest::Client::new(),
            &endpoint,
            ChatRequest {
                model: "m",
                messages: &[],
                tools: &[],
                slot: None,
                max_tokens: None,
                effort: None,
            },
            None,
            |delta| {
                if let StreamDelta::Thinking(text) = delta {
                    thought.push_str(text);
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(thought, "Same next");
    }

    #[tokio::test]
    async fn http_errors_carry_the_status_and_body() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async { (axum::http::StatusCode::UNAUTHORIZED, "bad key") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let error = stream_chat(
            &reqwest::Client::new(),
            &Endpoint {
                base_url,
                api_key: None,
            },
            ChatRequest {
                model: "m",
                messages: &[],
                tools: &[],
                slot: None,
                max_tokens: None,
                effort: None,
            },
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, ModelError::Status { status: 401, ref body, .. } if body == "bad key"),
            "{error}"
        );
    }

    #[test]
    fn a_reply_cap_is_sent_only_when_set() {
        let request = |max_tokens| ChatRequest {
            model: "m",
            messages: &[],
            tools: &[],
            slot: None,
            max_tokens,
            effort: None,
        };
        let plain = ReasoningStyle::ReasoningEffort;
        assert!(
            request_body(request(None), plain)
                .get("max_tokens")
                .is_none()
        );
        assert_eq!(request_body(request(Some(512)), plain)["max_tokens"], 512);
    }

    #[test]
    fn llama_cpp_slots_are_requested_only_when_the_call_has_one() {
        let request = |slot| ChatRequest {
            model: "m",
            messages: &[],
            tools: &[],
            slot,
            max_tokens: None,
            effort: None,
        };
        let style = ReasoningStyle::ReasoningEffort;
        let plain = request_body(request(None), style);
        assert!(plain.get("id_slot").is_none() && plain.get("cache_prompt").is_none());
        let pinned = request_body(request(Some(1)), style);
        assert_eq!(pinned["id_slot"], 1);
        assert_eq!(pinned["cache_prompt"], true);
    }

    #[test]
    fn endpoints_get_the_reasoning_style_their_host_speaks() {
        let style = ReasoningStyle::for_base_url;
        assert_eq!(
            style("https://api.anthropic.com/v1/"),
            ReasoningStyle::AnthropicThinking
        );
        assert_eq!(
            style("https://openrouter.ai/api/v1"),
            ReasoningStyle::OpenRouter
        );
        assert_eq!(
            style("https://api.openai.com/v1"),
            ReasoningStyle::ReasoningEffort
        );
        assert_eq!(
            style("http://127.0.0.1:8080/v1"),
            ReasoningStyle::ReasoningEffort
        );
        assert_eq!(
            style("https://api.deepseek.com"),
            ReasoningStyle::Unsupported
        );
        assert_eq!(
            style("https://api.mistral.ai/v1"),
            ReasoningStyle::Unsupported
        );
        // A look-alike host is not the provider.
        assert_eq!(
            style("https://anthropic.com.example/v1"),
            ReasoningStyle::ReasoningEffort
        );
    }

    fn body_with(effort: Option<Effort>, max_tokens: Option<u32>, url: &str) -> serde_json::Value {
        request_body(
            ChatRequest {
                model: "m",
                messages: &[],
                tools: &[],
                slot: None,
                max_tokens,
                effort,
            },
            ReasoningStyle::for_base_url(url),
        )
    }

    #[test]
    fn models_that_cannot_reason_are_sent_no_reasoning_control() {
        for url in [
            "https://api.openai.com/v1",
            "https://openrouter.ai/api/v1",
            "https://api.anthropic.com/v1",
        ] {
            let body = body_with(None, None, url);
            for key in ["reasoning_effort", "reasoning", "thinking", "max_tokens"] {
                assert!(body.get(key).is_none(), "{url}: {key}");
            }
        }
        let body = body_with(Some(Effort::High), None, "https://api.deepseek.com");
        assert!(body.get("reasoning_effort").is_none() && body.get("thinking").is_none());
    }

    #[test]
    fn openai_style_servers_get_reasoning_effort_with_max_as_high() {
        for (effort, sent) in [
            (Effort::Low, "low"),
            (Effort::Medium, "medium"),
            (Effort::High, "high"),
            (Effort::Max, "high"),
        ] {
            for url in ["https://api.openai.com/v1", "http://127.0.0.1:8080/v1"] {
                let body = body_with(Some(effort), None, url);
                assert_eq!(body["reasoning_effort"], sent);
                assert!(body.get("reasoning").is_none() && body.get("thinking").is_none());
            }
        }
    }

    #[test]
    fn openrouter_gets_a_reasoning_object_with_every_level() {
        for effort in Effort::ALL {
            let body = body_with(Some(effort), None, "https://openrouter.ai/api/v1");
            assert_eq!(body["reasoning"], json!({ "effort": effort.as_str() }));
            assert!(body.get("reasoning_effort").is_none());
        }
    }

    #[test]
    fn anthropic_gets_a_thinking_budget_below_max_tokens() {
        let anthropic = "https://api.anthropic.com/v1/";
        let mut last = 0;
        for effort in Effort::ALL {
            let body = body_with(Some(effort), None, anthropic);
            let budget = body["thinking"]["budget_tokens"].as_u64().unwrap();
            let cap = body["max_tokens"].as_u64().unwrap();
            assert_eq!(body["thinking"]["type"], "enabled");
            assert!(budget >= 1024 && budget > last, "{effort}");
            assert!(cap > budget && cap <= 32_000, "{effort}");
            assert!(body.get("reasoning_effort").is_none());
            last = budget;
        }
        // A caller's cap is kept and the budget fits under it.
        let capped = body_with(Some(Effort::Max), Some(5000), anthropic);
        assert_eq!(capped["max_tokens"], 5000);
        assert_eq!(capped["thinking"]["budget_tokens"], 4999);
        // Too small a cap for any budget leaves thinking off.
        let tiny = body_with(Some(Effort::Low), Some(600), anthropic);
        assert!(tiny.get("thinking").is_none());
    }

    fn slot_body(effort: Option<Effort>, slot: Option<u32>, url: &str) -> serde_json::Value {
        request_body(
            ChatRequest {
                model: "m",
                messages: &[],
                tools: &[],
                slot,
                max_tokens: None,
                effort,
            },
            ReasoningStyle::for_base_url(url),
        )
    }

    #[test]
    fn only_low_effort_on_a_slot_switches_thinking_off() {
        let local = "http://127.0.0.1:8080/v1";
        let low = slot_body(Some(Effort::Low), Some(0), local);
        assert_eq!(
            low["chat_template_kwargs"],
            json!({ "enable_thinking": false })
        );
        // Above `low` the body is what it was before: no template kwargs at all.
        for effort in [Effort::Medium, Effort::High, Effort::Max] {
            let body = slot_body(Some(effort), Some(0), local);
            assert!(body.get("chat_template_kwargs").is_none(), "{effort}");
            assert!(body.get("reasoning_effort").is_some(), "{effort}");
        }
    }

    #[test]
    fn explicit_template_kwargs_merge_with_the_engines_switch() {
        let local = "http://127.0.0.1:8080/v1";
        let mut body = slot_body(Some(Effort::Low), Some(0), local);
        merge_extra(
            &mut body,
            &json!({"chat_template_kwargs": {"preserve_thinking": true}}),
        );
        assert_eq!(
            body["chat_template_kwargs"],
            json!({ "enable_thinking": false, "preserve_thinking": true })
        );
        // An explicit key wins over the engine's.
        merge_extra(
            &mut body,
            &json!({"chat_template_kwargs": {"enable_thinking": true}}),
        );
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);
        // Other fields are replaced, and a body without kwargs just takes them.
        let mut plain = slot_body(Some(Effort::High), Some(0), local);
        merge_extra(
            &mut plain,
            &json!({"chat_template_kwargs": {"enable_thinking": false}, "stream": false}),
        );
        assert_eq!(
            plain["chat_template_kwargs"],
            json!({ "enable_thinking": false })
        );
        assert_eq!(plain["stream"], false);
    }

    #[test]
    fn thinking_is_sent_only_to_a_slot_and_only_to_a_model_that_reasons() {
        let local = "http://127.0.0.1:8080/v1";
        // A model that cannot reason is sent no effort and no thinking switch.
        assert!(
            slot_body(None, Some(0), local)
                .get("chat_template_kwargs")
                .is_none()
        );
        // Hosted providers have no slot, and none gets the llama.cpp field.
        for url in [
            "https://api.openai.com/v1",
            "https://openrouter.ai/api/v1",
            "https://api.anthropic.com/v1",
        ] {
            let body = slot_body(Some(Effort::Low), None, url);
            assert!(body.get("chat_template_kwargs").is_none(), "{url}");
        }
    }

    #[test]
    fn reset_hints_are_read_in_their_common_forms() {
        assert_eq!(parse_wait("120"), Some(120));
        assert_eq!(parse_wait("1.2"), Some(2));
        assert_eq!(parse_wait("6m0s"), Some(360));
        assert_eq!(parse_wait("1h2m3s"), Some(3723));
        assert_eq!(parse_wait("Wed, 21 Oct 2026 07:28:00 GMT"), None);
        let limited = ModelError::Status {
            status: 429,
            body: String::new(),
            retry_after_s: Some(30),
        };
        assert!(limited.is_usage_limit());
        assert_eq!(limited.retry_after_s(), Some(30));
    }
}
