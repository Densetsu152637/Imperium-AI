//! Models: Ratio's model names to Imperium's chat clients, a rendered request to chat messages,
//! and the stream every model call goes through.
//!
//! A rendered request is sent as it is: [`Rendered::system`] is the system message (its parts
//! joined with blank lines) and each message one chat message with the same role and text.
//! Imperium adds nothing: no system prompt of its own, no tools, no framing. The stream counts
//! deltas and bytes and fails a reply past [`MAX_STREAM_DELTAS`] or [`MAX_STREAM_BYTES`]; a
//! cancelled request is dropped (the HTTP stream closes) and ends with the usage it spent.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Instant;

use ::ratio::Labels;
use ::ratio::frame::{Card, Location};
use ::ratio::host::{
    EffectCtx, Finish, HostError, Labelled, MAX_STREAM_BYTES, MAX_STREAM_DELTAS, ModelStream,
    StreamEnd, StreamItem, Usage,
};
use ::ratio::interp::prompt::{Rendered, Role};
use imperium_api::{ChatMessage, ToolCall as ApiToolCall, ToolSpec};
use imperium_models::{
    ChatClient, ChatRequest, Enforced, RawRequest, RequestSeam, StreamDelta, TokenLogprob,
};
use tokio::sync::mpsc;

use super::observe::{CallDone, Observer};

/// A model a Ratio program may name.
#[derive(Clone)]
pub struct ModelEntry {
    /// The name programs use (`princeps`, a configured name).
    pub name: String,
    /// The model id the endpoint takes.
    pub model_id: String,
    /// The model's spec as the session's budgets know it (`eval:<id>`, `openai:<id>`): what
    /// [`crate::BudgetGate`] is asked about and usage is charged to.
    pub spec: String,
    pub client: Arc<dyn ChatClient>,
    pub location: Location,
    /// The card admission reads. `prices: None` on a hosted model is "no price configured",
    /// which Ratio refuses under any cost cap; a configured price of 0 is a price.
    pub card: Card,
}

impl std::fmt::Debug for ModelEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelEntry")
            .field("name", &self.name)
            .field("model_id", &self.model_id)
            .field("spec", &self.spec)
            .field("location", &self.location)
            .field("card", &self.card)
            .finish_non_exhaustive()
    }
}

/// Imperium's estimate where it has no tokenizer answer: four characters a token, as the
/// engine's context breakdowns estimate.
pub fn estimate_tokens(text: &str) -> u64 {
    u64::try_from(text.chars().count())
        .unwrap_or(u64::MAX)
        .div_ceil(4)
}

/// The text a rendered request holds, for counting: the system message and every message.
pub(super) fn rendered_text(rendered: &Rendered) -> String {
    let mut out = rendered.system_text();
    for m in &rendered.messages {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&m.text());
    }
    out
}

/// A rendered request as chat messages, sent as they are.
///
/// # Errors
///
/// A rendered `tool` message, which has no call to answer in a request Imperium did not make.
pub fn chat_messages(rendered: &Rendered) -> Result<Vec<ChatMessage>, HostError> {
    let mut messages = Vec::with_capacity(rendered.messages.len() + 1);
    let system = rendered.system_text();
    if !system.is_empty() {
        messages.push(ChatMessage::System { content: system });
    }
    for m in &rendered.messages {
        let text = m.text();
        messages.push(match m.role {
            Role::System => ChatMessage::System { content: text },
            Role::User => ChatMessage::user(text),
            Role::Assistant => ChatMessage::Assistant {
                content: Some(text),
                tool_calls: Vec::new(),
            },
            Role::Tool => {
                return Err(HostError::Invalid {
                    message: "a rendered tool message answers no call of this request".to_owned(),
                });
            }
        });
    }
    Ok(messages)
}

/// The cost of `input` and `output` tokens at the card's prices (micro-units per million
/// tokens), 0 for a local or unpriced model.
pub(super) fn cost_of(card: &Card, input: u64, output: u64) -> u64 {
    if card.local {
        return 0;
    }
    let Some(prices) = card.prices else {
        return 0;
    };
    let micros = u128::from(input) * u128::from(prices.input)
        + u128::from(output) * u128::from(prices.output);
    u64::try_from(micros / 1_000_000).unwrap_or(u64::MAX)
}

/// Where a stream's usage is charged: the session's budgets (Imperium's ledger) besides the
/// frame's ledger, which Ratio charges itself.
pub trait UsageSink: Send + Sync {
    /// A model call to `spec` used `usage` (also a cancelled or failed one).
    fn charge(&self, spec: &str, usage: &Usage);
    /// The same, with how long the call took; told once per call, in place of
    /// [`charge`](Self::charge), which it calls unless a sink wants the time too.
    fn charge_call(&self, spec: &str, usage: &Usage, _duration: std::time::Duration) {
        self.charge(spec, usage);
    }
    /// [`charge_call`](Self::charge_call) that also names the model id the call went to, which
    /// it calls unless a sink wants the id too.
    fn charge_model_call(
        &self,
        spec: &str,
        _model_id: &str,
        usage: &Usage,
        duration: std::time::Duration,
    ) {
        self.charge_call(spec, usage, duration);
    }
}

/// Resolves at `at`, or never. Only polled inside a task on Imperium's runtime.
pub(super) async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending::<()>().await,
    }
}

/// A task on Imperium's runtime, awaited from whatever executor polls the host's future, and
/// aborted when dropped (when `abort_on_drop`).
pub(super) struct Task<T> {
    pub(super) handle: tokio::task::JoinHandle<T>,
    pub(super) abort_on_drop: bool,
}

impl<T> Future for Task<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.handle).poll(cx)
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        if self.abort_on_drop {
            self.handle.abort();
        }
    }
}

/// What a stream request needs.
pub(super) struct StreamRequest {
    pub(super) entry: ModelEntry,
    pub(super) messages: Vec<ChatMessage>,
    /// The tools the request offers the model (a `model.chat`'s; empty for every other).
    pub(super) tools: Vec<ToolSpec>,
    pub(super) max_tokens: Option<u64>,
    /// The request's input as Imperium counts it, for the usage of a reply whose provider
    /// reported none.
    pub(super) input_estimate: u64,
    pub(super) labels: Labels,
    pub(super) usage: Option<Arc<dyn UsageSink>>,
    /// The request's seam: schema, log probabilities, temperature, tool choice.
    pub(super) seam: RequestSeam,
    /// A raw completion: this text, sent on the completions route with no chat template.
    pub(super) raw: Option<String>,
    /// Where the reply's log probabilities and enforcement are left for the caller.
    pub(super) extras: Arc<Mutex<Extras>>,
    /// A harness agent's call, reported to the session as it starts and ends.
    pub(super) observe: Option<Observe>,
}

/// Who is told of one model call, and as whom.
pub(super) struct Observe {
    pub(super) observer: Arc<dyn Observer>,
    pub(super) agent: String,
    pub(super) harness: String,
    pub(super) model: String,
}

impl Observe {
    fn done(&self, item: &StreamItem, started: std::time::Instant) {
        let (usage, finish) = match item {
            StreamItem::End(end) => (end.usage, end.finish.name()),
            StreamItem::Failed(_, usage) => (usage.unwrap_or_default(), "failed"),
            StreamItem::Delta(_) => return,
        };
        self.observer.call_completed(&CallDone {
            agent: self.agent.clone(),
            harness: self.harness.clone(),
            model: self.model.clone(),
            usage,
            finish,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        });
    }
}

/// What a reply carried beyond its text, kept for whoever collects the stream.
#[derive(Debug, Default)]
pub(super) struct Extras {
    pub(super) tokens: Option<Vec<TokenLogprob>>,
    pub(super) enforced: Option<Enforced>,
    /// The tool calls the model made, in its order.
    pub(super) tool_calls: Vec<ApiToolCall>,
}

/// The stream [`super::RatioHost`] gives Ratio: the chat client's stream, run on Imperium's
/// runtime, read through a channel.
pub(super) struct HostStream {
    pub(super) extras: Arc<Mutex<Extras>>,
    rx: mpsc::UnboundedReceiver<StreamItem>,
    _task: Task<()>,
    done: bool,
}

impl ModelStream for HostStream {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<StreamItem> {
        if self.done {
            // Nothing after an end or a failure.
            return Poll::Pending;
        }
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(item)) => {
                if !matches!(item, StreamItem::Delta(_)) {
                    self.done = true;
                }
                Poll::Ready(item)
            }
            Poll::Ready(None) => {
                self.done = true;
                Poll::Ready(StreamItem::Failed(
                    HostError::ModelFailed {
                        message: Labelled::plain("the model stream ended without an end".into()),
                    },
                    None,
                ))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// How the request's future ended.
enum Ended<T> {
    Done(T),
    Over,
    Cancelled,
    Deadline,
}

/// What the stream delivered so far.
#[derive(Default)]
struct Counts {
    deltas: AtomicU64,
    bytes: AtomicU64,
    chars: AtomicU64,
    over: AtomicBool,
}

impl Counts {
    /// Counts one delta; `false` once it passes a bound (and it is not delivered).
    fn take(&self, text: &str) -> bool {
        if self.over.load(Ordering::SeqCst) {
            return false;
        }
        let deltas = self.deltas.fetch_add(1, Ordering::SeqCst) + 1;
        let bytes = self.bytes.fetch_add(text.len() as u64, Ordering::SeqCst) + text.len() as u64;
        if deltas > MAX_STREAM_DELTAS as u64 || bytes > MAX_STREAM_BYTES as u64 {
            self.over.store(true, Ordering::SeqCst);
            return false;
        }
        self.chars
            .fetch_add(text.chars().count() as u64, Ordering::SeqCst);
        true
    }

    fn output_estimate(&self) -> u64 {
        self.chars.load(Ordering::SeqCst).div_ceil(4)
    }
}

/// Starts `req` on `runtime` and returns the stream that reads it. Every delta carries the
/// request's labels.
pub(super) fn start(
    runtime: &tokio::runtime::Handle,
    cx: EffectCtx,
    req: StreamRequest,
) -> HostStream {
    let (tx, rx) = mpsc::unbounded_channel();
    let extras = Arc::clone(&req.extras);
    let handle = runtime.spawn(run(cx, req, tx));
    HostStream {
        extras,
        rx,
        _task: Task {
            handle,
            abort_on_drop: true,
        },
        done: false,
    }
}

/// Charges a request's usage once: what the stream reported, or, when the request ends without
/// a report (its future dropped, its task aborted), Imperium's estimate of the input and of the
/// text received.
struct Charge {
    sink: Option<Arc<dyn UsageSink>>,
    spec: String,
    model_id: String,
    card: Card,
    input: u64,
    counts: Arc<Counts>,
    started: std::time::Instant,
    done: bool,
}

impl Charge {
    /// The estimate: the input as counted at the start, the text received so far.
    fn estimate(&self) -> Usage {
        let output = self.counts.output_estimate();
        Usage {
            input_tokens: self.input,
            output_tokens: output,
            cost: cost_of(&self.card, self.input, output),
        }
    }

    fn charge(&mut self, usage: &Usage) {
        if self.done {
            return;
        }
        self.done = true;
        if let Some(sink) = &self.sink {
            sink.charge_model_call(&self.spec, &self.model_id, usage, self.started.elapsed());
        }
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if !self.done {
            let usage = self.estimate();
            self.charge(&usage);
        }
    }
}

async fn run(cx: EffectCtx, req: StreamRequest, tx: mpsc::UnboundedSender<StreamItem>) {
    let started = std::time::Instant::now();
    if let Some(o) = &req.observe {
        o.observer.call_started(&o.agent, &o.harness, &o.model);
    }
    let tell = |item: &StreamItem| {
        if let Some(o) = &req.observe {
            o.done(item, started);
        }
    };
    let counts = Arc::new(Counts::default());
    // Charged once whatever happens next, a dropped request included.
    let mut charged = Charge {
        sink: req.usage.clone(),
        spec: req.entry.spec.clone(),
        model_id: req.entry.model_id.clone(),
        card: req.entry.card,
        input: req.input_estimate,
        counts: Arc::clone(&counts),
        started,
        done: false,
    };
    let over = Arc::new(tokio::sync::Notify::new());
    let labels = req.labels;
    let max_tokens = req.max_tokens.map(|m| u32::try_from(m).unwrap_or(u32::MAX));
    let ended = {
        let request = ChatRequest {
            model: &req.entry.model_id,
            messages: &req.messages,
            tools: &req.tools,
            slot: None,
            max_tokens,
            effort: None,
        };
        let seam = req.seam.clone();
        let deliver = tx.clone();
        let seen = Arc::clone(&counts);
        let stop = Arc::clone(&over);
        let on_text = move |text: &str| {
            if text.is_empty() {
                return;
            }
            if seen.take(text) {
                let _ = deliver.send(StreamItem::Delta(Labelled::new(text.to_owned(), labels)));
            } else {
                stop.notify_one();
            }
        };
        let mut on_delta = |d: StreamDelta<'_>| {
            if let StreamDelta::Text(text) = d {
                on_text(text);
            }
        };
        let mut on_raw = |text: &str| on_text(text);
        let client = Arc::clone(&req.entry.client);
        let mut work = match &req.raw {
            Some(prompt) => client.stream_raw(
                RawRequest {
                    model: &req.entry.model_id,
                    prompt,
                    max_tokens,
                },
                &seam,
                &mut on_raw,
            ),
            None => client.stream_seam(request, &seam, &mut on_delta),
        };
        tokio::select! {
            r = &mut work => Ended::Done(r),
            () = over.notified() => Ended::Over,
            () = cx.cancel.cancelled() => Ended::Cancelled,
            () = sleep_until(cx.deadline) => Ended::Deadline,
        }
        // `work` is dropped here: a stopped request's HTTP stream closes.
    };
    let item = match ended {
        Ended::Done(Ok(sent)) => {
            {
                let mut extras = req.extras.lock().unwrap_or_else(PoisonError::into_inner);
                extras.tokens = sent.logprobs;
                extras.enforced = sent.enforced;
                extras.tool_calls.clone_from(&sent.completion.tool_calls);
            }
            let completion = sent.completion;
            // A client that does not stream gives the whole reply at the end.
            if counts.deltas.load(Ordering::SeqCst) == 0 && !completion.text.is_empty() {
                if counts.take(&completion.text) {
                    let _ = tx.send(StreamItem::Delta(Labelled::new(
                        completion.text.clone(),
                        labels,
                    )));
                } else {
                    let usage = charged.estimate();
                    charged.charge(&usage);
                    let item = over_bound(usage);
                    tell(&item);
                    let _ = tx.send(item);
                    return;
                }
            }
            if counts.over.load(Ordering::SeqCst) {
                let usage = charged.estimate();
                charged.charge(&usage);
                let item = over_bound(usage);
                tell(&item);
                let _ = tx.send(item);
                return;
            }
            let usage = match completion.usage {
                Some(u) => Usage {
                    input_tokens: u.prompt_tokens,
                    output_tokens: u.completion_tokens,
                    cost: cost_of(&req.entry.card, u.prompt_tokens, u.completion_tokens),
                },
                None => charged.estimate(),
            };
            charged.charge(&usage);
            let finish = if !completion.tool_calls.is_empty() {
                Finish::ToolCalls
            } else if completion.finish_reason.as_deref() == Some("length") {
                Finish::MaxTokens
            } else {
                Finish::Done
            };
            StreamItem::End(StreamEnd { usage, finish })
        }
        Ended::Done(Err(e)) => {
            let usage = charged.estimate();
            charged.charge(&usage);
            let error = if e.is_usage_limit() {
                HostError::RateLimited {
                    message: e.to_string(),
                }
            } else {
                HostError::ModelFailed {
                    message: Labelled::plain(e.to_string()),
                }
            };
            StreamItem::Failed(error, Some(usage))
        }
        Ended::Over => {
            let usage = charged.estimate();
            charged.charge(&usage);
            over_bound(usage)
        }
        Ended::Cancelled => {
            let usage = charged.estimate();
            charged.charge(&usage);
            StreamItem::End(StreamEnd {
                usage,
                finish: Finish::Cancelled,
            })
        }
        Ended::Deadline => {
            let usage = charged.estimate();
            charged.charge(&usage);
            StreamItem::Failed(
                HostError::Timeout {
                    message: "the model call passed its deadline".to_owned(),
                },
                Some(usage),
            )
        }
    };
    tell(&item);
    let _ = tx.send(item);
}

fn over_bound(usage: Usage) -> StreamItem {
    StreamItem::Failed(
        HostError::ModelFailed {
            message: Labelled::plain(format!(
                "the model's reply passed {MAX_STREAM_DELTAS} deltas or {MAX_STREAM_BYTES} bytes"
            )),
        },
        Some(usage),
    )
}

/// The latest usage a stream reported, kept for a caller that reads it after the end (tests).
#[derive(Debug, Default)]
pub struct LastUsage(Mutex<Vec<(String, Usage)>>);

impl LastUsage {
    /// Every charge so far, in order.
    pub fn charges(&self) -> Vec<(String, Usage)> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl UsageSink for LastUsage {
    fn charge(&self, spec: &str, usage: &Usage) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((spec.to_owned(), *usage));
    }
}
