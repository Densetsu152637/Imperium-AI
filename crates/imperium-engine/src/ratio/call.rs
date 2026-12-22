//! One model call of a Ratio program: the attempts it takes, what each is charged, and how its
//! stream ends.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use ::ratio::host::{
    EffectCtx, Finish, HostError, Labelled, MAX_STREAM_BYTES, MAX_STREAM_DELTAS, StreamEnd,
    StreamItem, Usage,
};
use imperium_models::{ChatRequest, ModelError, RawRequest, SeamCompletion, StreamDelta};
use imperium_protocol::session::SessionEvent;
use tokio::sync::mpsc;

use super::models::{Extras, ModelEntry, StreamRequest, UsageSink, cost_of, sleep_until};
use crate::runtime::{CallError, CallSpec, CallTicket, Held};

/// How the request's future ended.
enum Ended<T> {
    Done(T),
    /// The runtime had no client for the call.
    Closed(CallError),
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
    /// When the first delta arrived.
    first: Mutex<Option<Instant>>,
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
        self.first
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(Instant::now);
        true
    }

    fn output_estimate(&self) -> u64 {
        self.chars.load(Ordering::SeqCst).div_ceil(4)
    }
}

/// Charges a request's usage once: what the stream reported, or, when the request ends without
/// a report (its future dropped, its task aborted), Imperium's estimate of the input and of the
/// text received. The runtime's telemetry event for the call goes out with the charge.
struct Charge {
    sink: Option<Arc<dyn UsageSink>>,
    entry: ModelEntry,
    input: u64,
    counts: Arc<Counts>,
    started: std::time::Instant,
    /// How long the call waited for the runtime to open it.
    queue_wait: Option<std::time::Duration>,
    /// What the provider reported, for the event; else the charge's own counts.
    reported: Option<imperium_api::Usage>,
    /// The attempt's actual reply limit, for its context breakdown.
    reserved_output: Option<u32>,
    done: bool,
}

impl Charge {
    fn new(req: &StreamRequest, counts: &Arc<Counts>) -> Self {
        Charge {
            sink: req.usage.clone(),
            entry: req.entry.clone(),
            input: req.input_estimate,
            counts: Arc::clone(counts),
            started: Instant::now(),
            queue_wait: None,
            reported: None,
            reserved_output: None,
            done: false,
        }
    }

    /// The estimate: the input as counted at the start, the text received so far.
    fn estimate(&self) -> Usage {
        let output = self.counts.output_estimate();
        Usage {
            input_tokens: self.input,
            output_tokens: output,
            cost: cost_of(&self.entry.card, self.input, output),
        }
    }

    fn charge(&mut self, usage: &Usage) {
        self.charge_with(usage, true);
    }

    /// Charges the usage to the sink only, telling the session nothing: a call that failed
    /// reports no `ModelCallCompleted` of its own, as the native loop's does not. What a
    /// gateway charged for it is booked separately.
    fn charge_quietly(&mut self, usage: &Usage) {
        self.charge_with(usage, false);
    }

    fn charge_with(&mut self, usage: &Usage, tell: bool) {
        if self.done {
            return;
        }
        self.done = true;
        if let Some(sink) = &self.sink {
            sink.charge_model_call(
                &self.entry.spec,
                &self.entry.model_id,
                usage,
                self.started.elapsed(),
            );
        }
        if !tell {
            return;
        }
        let reported = self.reported.take().unwrap_or(imperium_api::Usage {
            prompt_tokens: usage.input_tokens,
            completion_tokens: usage.output_tokens,
            ..imperium_api::Usage::default()
        });
        let first = *self
            .counts
            .first
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let calls = &self.entry.calls;
        (calls.emit)(calls.runtime.completed(
            &self.entry.model,
            &reported,
            self.started,
            first,
            self.queue_wait,
        ));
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

/// How the one attempt at a call ended.
type Attempted = Ended<Result<SeamCompletion, ModelError>>;

/// Why a call got no ticket.
enum NotOpened {
    Cancelled,
    Deadline,
    Closed(CallError),
}

impl NotOpened {
    fn into_ended(self) -> Attempted {
        match self {
            NotOpened::Cancelled => Ended::Cancelled,
            NotOpened::Deadline => Ended::Deadline,
            NotOpened::Closed(error) => Ended::Closed(error),
        }
    }
}

/// What a call remembers across its attempts.
#[derive(Default)]
struct CallState {
    /// The lease was opened uncapped once already; it is never done twice.
    reopened: bool,
    /// The call is made on a lease with no reservation of its reply's size.
    uncapped: bool,
    /// The attempt was sent with the lease's reservation as its only cap, which may cut the
    /// reply short.
    cut: bool,
}

/// What a call holds while it runs: the holder it is made under (a local model's turn holders),
/// then the ticket. The ticket is declared last so it drops first, freeing the slot before the
/// holder and the session's place on the model.
type Opened = (Option<Held>, CallTicket);

/// Takes a holder for a local model's call and opens its ticket, raced against the call's
/// cancellation and deadline. A call that asks for more reply than the lease reserved opens
/// again uncapped before anything is sent, at most once per call.
async fn open_for(
    cx: &EffectCtx,
    req: &StreamRequest,
    state: &mut CallState,
) -> Result<Opened, NotOpened> {
    let calls = &req.entry.calls;
    let held = match calls.holders.as_ref().filter(|_| req.entry.model.local) {
        Some(holders) => tokio::select! {
            held = holders.take(req.route) => Some(held),
            () = cx.cancel.cancelled() => return Err(NotOpened::Cancelled),
            () = sleep_until(cx.deadline) => return Err(NotOpened::Deadline),
        },
        None => None,
    };
    let holder = held.as_ref().map_or(calls.holder.as_str(), Held::holder);
    let mut ticket = open_ticket(cx, req, holder, state.uncapped).await?;
    if req.entry.model.local
        && !state.uncapped
        && !state.reopened
        && ticket.reservation_short(req.max_tokens)
    {
        drop(ticket);
        state.reopened = true;
        state.uncapped = true;
        ticket = open_ticket(cx, req, holder, true).await?;
    }
    Ok((held, ticket))
}

/// One ticket on the runtime for the call, under `holder`.
async fn open_ticket(
    cx: &EffectCtx,
    req: &StreamRequest,
    holder: &str,
    uncapped: bool,
) -> Result<CallTicket, NotOpened> {
    let calls = &req.entry.calls;
    let spec = CallSpec {
        model: &req.entry.model,
        holder,
        prompt_tokens: req.prompt_tokens,
        uncapped,
        priority: calls.priority,
        agent: &calls.agent,
    };
    tokio::select! {
        opened = calls.runtime.open(spec, &*calls.emit) => opened.map_err(NotOpened::Closed),
        () = cx.cancel.cancelled() => Err(NotOpened::Cancelled),
        () = sleep_until(cx.deadline) => Err(NotOpened::Deadline),
    }
}

/// The `max_tokens` a request is sent with. A local model's is its program's own, or the
/// lease's reservation when the program set none (a reply that reservation cuts short is the
/// local model's, not the program's: `state.cut` says so).
fn max_tokens_to_send(
    req: &StreamRequest,
    ticket: &CallTicket,
    state: &mut CallState,
) -> Option<u32> {
    let asked = req.max_tokens.map(|m| u32::try_from(m).unwrap_or(u32::MAX));
    if !req.entry.model.local || state.uncapped {
        return asked;
    }
    match (ticket.max_tokens(), asked) {
        (Some(room), Some(asked)) => Some(asked.min(room)),
        (Some(room), None) => {
            state.cut = true;
            Some(room)
        }
        (None, asked) => asked,
    }
}

/// Opens a ticket on the runtime and sends the request on its client, until the reply ends, the
/// stream passes a bound, the call is cancelled or its deadline passes.
async fn attempt(
    cx: &EffectCtx,
    req: &StreamRequest,
    counts: &Arc<Counts>,
    tx: &mpsc::UnboundedSender<StreamItem>,
    charged: &mut Charge,
    state: &mut CallState,
) -> Attempted {
    state.cut = false;
    let (_held, ticket) = match open_for(cx, req, state).await {
        Ok(opened) => opened,
        Err(not_opened) => return not_opened.into_ended(),
    };
    charged.queue_wait = ticket.queue_wait();
    let over = Arc::new(tokio::sync::Notify::new());
    let labels = req.labels;
    let max_tokens = max_tokens_to_send(req, &ticket, state);
    charged.reserved_output = max_tokens;
    let request = ChatRequest {
        model: &req.entry.model_id,
        messages: &req.messages,
        tools: &req.tools,
        slot: ticket.slot(),
        max_tokens,
        effort: None,
    };
    let seam = req.seam.clone();
    let deliver = tx.clone();
    let seen = Arc::clone(counts);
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
    let client = Arc::clone(&ticket.client);
    let mut work = match &req.raw {
        Some(prompt) => client.stream_raw(
            RawRequest {
                model: &req.entry.model_id,
                prompt,
                max_tokens,
                slot: ticket.slot(),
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
    // `work` and the ticket drop here: a stopped request's HTTP stream closes, a local slot is
    // freed.
}

pub(super) async fn run(cx: EffectCtx, req: StreamRequest, tx: mpsc::UnboundedSender<StreamItem>) {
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
    let mut retried = false;
    let mut state = CallState::default();
    let mut asked_again = false;
    let item = loop {
        // Charged once per attempt whatever happens next, a dropped request included.
        let mut charged = Charge::new(&req, &counts);
        let ended = attempt(&cx, &req, &counts, &tx, &mut charged, &mut state).await;
        if let Ended::Done(Err(error)) = &ended {
            // What the gateway charged for a call that failed anyway is booked.
            let calls = &req.entry.calls;
            for event in calls.runtime.failed(&req.entry.spec, error) {
                (calls.emit)(event);
            }
            // A charged conflict before any delta is sent once more, the first attempt charged.
            if error.is_charged_conflict() && !retried && counts.deltas.load(Ordering::SeqCst) == 0
            {
                retried = true;
                let usage = charged.estimate();
                charged.charge_quietly(&usage);
                *req.extras.lock().unwrap_or_else(PoisonError::into_inner) = Extras::default();
                continue;
            }
        }
        if resend_uncapped(&ended, &req, &counts, &mut state) {
            let usage = charged.estimate();
            charged.charge_quietly(&usage);
            *req.extras.lock().unwrap_or_else(PoisonError::into_inner) = Extras::default();
            continue;
        }
        // A chat answer with neither text nor a tool call is asked for once more; nothing of
        // it reached the program. One cut at its length limit has its own resend.
        if let Ended::Done(Ok(sent)) = &ended
            && req.route != crate::runtime::Route::default()
            && counts.deltas.load(Ordering::SeqCst) == 0
            && sent.completion.text.trim().is_empty()
            && sent.completion.tool_calls.is_empty()
        {
            if !asked_again && sent.completion.finish_reason.as_deref() != Some("length") {
                asked_again = true;
                let usage = reply_usage(&mut charged, &req, sent.completion.usage);
                charged.charge(&usage);
                continue;
            }
            (req.entry.calls.emit)(SessionEvent::Notice {
                message: crate::turn_message::NO_ANSWER_NOTICE.to_string(),
            });
        }
        break settle(ended, charged, &req, &counts, &tx, state.cut);
    };
    tell(&item);
    let _ = tx.send(item);
}

/// Whether a local call that got nothing back (its reply cut at the reservation with no text,
/// or its context full) is sent once more on a lease with no reservation. Only before any delta
/// reached the program, and only once per call, the first uncapped open included.
fn resend_uncapped(
    ended: &Attempted,
    req: &StreamRequest,
    counts: &Counts,
    state: &mut CallState,
) -> bool {
    if !req.entry.model.local || state.reopened || counts.deltas.load(Ordering::SeqCst) > 0 {
        return false;
    }
    let wanted = match ended {
        Ended::Done(Err(error)) => error.is_context_overflow(),
        // Only a cut the reservation made: the program's own cap ending a reply is its own.
        Ended::Done(Ok(sent)) => {
            state.cut
                && sent.completion.text.is_empty()
                && sent.completion.finish_reason.as_deref() == Some("length")
        }
        _ => false,
    };
    if wanted {
        state.reopened = true;
        state.uncapped = true;
    }
    wanted
}

/// What a reply that came back is charged: the provider's report, else Imperium's estimate.
fn reply_usage(
    charged: &mut Charge,
    req: &StreamRequest,
    reported: Option<imperium_api::Usage>,
) -> Usage {
    match reported {
        Some(u) => {
            charged.reported = Some(u);
            Usage {
                input_tokens: u.prompt_tokens,
                output_tokens: u.completion_tokens,
                cost: cost_of(&req.entry.card, u.prompt_tokens, u.completion_tokens),
            }
        }
        None => charged.estimate(),
    }
}

/// The last item of a call whose reply came back: its text (when the client gave it whole),
/// its extras and its usage, charged.
fn settle_reply(
    sent: SeamCompletion,
    mut charged: Charge,
    req: &StreamRequest,
    counts: &Counts,
    tx: &mpsc::UnboundedSender<StreamItem>,
    cut: bool,
) -> StreamItem {
    let labels = req.labels;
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
            return over_bound(usage);
        }
    }
    let usage = reply_usage(&mut charged, req, completion.usage);
    charged.charge(&usage);
    if let Some(context) = &req.context {
        (req.entry.calls.emit)(context.event(
            &req.entry.model,
            completion.usage,
            charged.reserved_output,
            &req.messages,
        ));
    }
    let finish = if !completion.tool_calls.is_empty() {
        Finish::ToolCalls
    } else if completion.finish_reason.as_deref() == Some("length") {
        if cut {
            // The program set no cap: the lease's reservation ended the reply, which is the
            // local runtime's limit, not the model's own stop.
            let calls = &req.entry.calls;
            (calls.emit)(SessionEvent::Notice {
                message: format!(
                    "the reply of the local model {} was cut where the room reserved for it ended; ask for a longer reply with `max_tokens` to take more",
                    req.entry.name
                ),
            });
        }
        Finish::MaxTokens
    } else {
        Finish::Done
    };
    StreamItem::End(StreamEnd { usage, finish })
}

/// The stream's last item for how the call ended, charging its usage.
fn settle(
    ended: Attempted,
    mut charged: Charge,
    req: &StreamRequest,
    counts: &Counts,
    tx: &mpsc::UnboundedSender<StreamItem>,
    cut: bool,
) -> StreamItem {
    // A reply that passed a bound fails whichever way the request's future ended.
    let ended = match ended {
        Ended::Done(_) if counts.over.load(Ordering::SeqCst) => Ended::Over,
        ended => ended,
    };
    match ended {
        Ended::Done(Ok(sent)) => settle_reply(sent, charged, req, counts, tx, cut),
        Ended::Done(Err(e)) => {
            let usage = charged.estimate();
            charged.charge_quietly(&usage);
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
        // Nothing was sent, so nothing is spent.
        Ended::Closed(error) => {
            let usage = Usage::default();
            charged.charge_quietly(&usage);
            StreamItem::Failed(
                HostError::ModelFailed {
                    message: Labelled::plain(error.to_string()),
                },
                Some(usage),
            )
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
    }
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
