//! One model call of a turn: the request, its streamed answer and the cases that send it
//! again (a stopped session, a reply cut short by its reservation, a charged conflict, a
//! usage limit).

use std::ops::ControlFlow;
use std::time::Duration;

use imperium_models::{Completion, ModelError};

use super::run::TurnRun;
use super::*;
use crate::runtime::CallTicket;

/// What a model call returned.
pub(super) type ModelResult = Result<Completion, ModelError>;

/// A model call that finished, whatever its result: what its accounting needs.
pub(super) struct Called {
    pub(super) client: Arc<dyn ChatClient>,
    /// How long the call waited for a local model's slot.
    pub(super) queue_wait: Option<Duration>,
    pub(super) started: Instant,
    /// When the first reply text arrived.
    pub(super) first_text: Option<Instant>,
    /// What the reservation counted for the prompt, to compare with what it was.
    pub(super) estimate: u32,
    /// The reply room the call was sent with (`max_tokens`).
    pub(super) reserved_output: Option<u32>,
}

/// How often one step's call has been sent again, and why.
#[derive(Default)]
struct Retries {
    /// Usage-limit waits so far, and how long they took.
    waits: u32,
    waited: Duration,
    /// A charged conflict is retried once per call.
    charged_retried: bool,
    /// A reply cut short by its reservation is retried once without a cap.
    uncapped: bool,
    /// A local server's context-overflow refusal is answered by compaction once per call.
    compacted: bool,
}

/// A request that got an answer.
struct Sent {
    called: Called,
    result: ModelResult,
    /// Whether the request carried a reply cap.
    capped: bool,
}

/// How the request streamed, before the session's lease and thinking are settled.
struct Streaming {
    streamed: Streamed<ModelResult>,
    first_text: Option<Instant>,
    /// When the current run of reasoning fragments began; ends with the reply.
    thinking_since: Option<Instant>,
    started: Instant,
    capped: bool,
    reserved_output: Option<u32>,
}

impl Agent {
    /// Makes the step's model call, sending it again where the loop's rules say so. Breaks with
    /// the turn's outcome when a budget, a pause or a failed client ends the turn; otherwise
    /// gives the call and its result (an error that is not retried included).
    pub(super) async fn call_model(
        &mut self,
        run: &mut TurnRun,
        step: u32,
    ) -> ControlFlow<TurnOutcome, (Called, ModelResult)> {
        let mut retries = Retries::default();
        loop {
            let sent = match self.send_request(run, step, retries.uncapped).await? {
                Some(sent) => sent,
                None => continue,
            };
            if let Some(done) = self.after_reply(run, sent, &mut retries).await {
                return ControlFlow::Continue(done);
            }
        }
    }

    /// Sends the request once. `None` when the session was stopped meanwhile: the call is
    /// sent again on resume.
    async fn send_request(
        &mut self,
        run: &mut TurnRun,
        step: u32,
        uncapped: bool,
    ) -> ControlFlow<TurnOutcome, Option<Sent>> {
        // A used-up budget stops spend here, before each call, mid-turn included.
        if let Some(message) = self.budget_stop().await {
            return ControlFlow::Break(self.fail_turn(message, run.total));
        }
        // A local model's slot is held for this one request, not for the turn: tool
        // calls, `await_tasks`, and usage-limit pauses run without one. The model is
        // loaded here if needed.
        let prompt_tokens = self.prompt_estimate(&run.tool_texts);
        let mut stop = self.shared.controls.stop_signal();
        let opened = tokio::select! {
            biased;
            Ok(_) = stop.wait_for(|stopped| *stopped) => None,
            opened = self.client(&run.holder, prompt_tokens, uncapped) => Some(opened),
        };
        let ticket = match opened {
            Some(Ok(ticket)) => ticket,
            Some(Err(message)) => return ControlFlow::Break(self.fail_turn(message, run.total)),
            // Stopped while it waited for a slot (or for room in the KV pool): it leaves the
            // queue, nothing was sent, and it asks again on resume.
            None => {
                self.hold_while_stopped(&mut run.attached, &run.holder)
                    .await;
                return ControlFlow::Continue(None);
            }
        };
        let queue_wait = ticket.queue_wait();
        let streaming = self.stream_request(&ticket, &run.tools).await;
        let client = ticket.client.clone();
        drop(ticket);
        // Thinking that no reply text followed (the call went on to tool calls, failed
        // or was cut off) ends with the call.
        if let Some(since) = streaming.thinking_since {
            self.emit(thinking_finished(since));
        }
        let result = match streaming.streamed {
            Streamed::Done(result) => result,
            Streamed::Paused => {
                return ControlFlow::Break(self.pause_turn(run.total, step - 1, &run.reply));
            }
            Streamed::Stopped => {
                self.emit(SessionEvent::Notice {
                    message: "the model call was cancelled because the session was stopped; it is sent again on resume"
                        .into(),
                });
                self.hold_while_stopped(&mut run.attached, &run.holder)
                    .await;
                return ControlFlow::Continue(None);
            }
        };
        ControlFlow::Continue(Some(Sent {
            called: Called {
                client,
                queue_wait,
                started: streaming.started,
                first_text: streaming.first_text,
                estimate: prompt_tokens,
                reserved_output: streaming.reserved_output,
            },
            result,
            capped: streaming.capped,
        }))
    }

    /// Streams the request, emitting the model's reasoning and reply as they arrive. The
    /// request is cancelled when the user stops the session (it is sent again on resume) or,
    /// for a pausable subagent, steers the root.
    async fn stream_request(&mut self, ticket: &CallTicket, tools: &[ToolSpec]) -> Streaming {
        // A variant's edits of the root's tools: what the model reads is renamed and
        // redescribed; the engine's own messages and list keep the engine's names.
        let shown_tools = self.shown_tools(tools);
        let shown_messages = self.shown_messages();
        let request = ChatRequest {
            model: &self.model.model,
            messages: shown_messages.as_deref().unwrap_or(&self.messages),
            tools: shown_tools.as_deref().unwrap_or(tools),
            slot: ticket.slot(),
            max_tokens: ticket.max_tokens(),
            effort: self.call_effort(),
        };
        let capped = request.max_tokens.is_some();
        let reserved_output = request.max_tokens;
        let started = Instant::now();
        let mut first_text = None;
        let mut thinking_since: Option<Instant> = None;
        let emitter = &self.shared.emitter;
        let id = &self.id;
        let mut on_delta = |delta: StreamDelta<'_>| match delta {
            StreamDelta::Thinking(text) => {
                thinking_since.get_or_insert_with(Instant::now);
                emitter.emit(
                    id,
                    SessionEvent::ThinkingDelta {
                        text: text.to_string(),
                        at_ms: Some(imperium_api::time::unix_ms()),
                    },
                );
            }
            StreamDelta::Text(text) => {
                if let Some(since) = thinking_since.take() {
                    emitter.emit(id, thinking_finished(since));
                }
                first_text.get_or_insert_with(Instant::now);
                emitter.emit(
                    id,
                    SessionEvent::TextDelta {
                        text: text.to_string(),
                    },
                );
            }
        };
        let mut stop = self.shared.controls.stop_signal();
        let streamed = tokio::select! {
            result = ticket.client.stream_deltas(request, &mut on_delta) => Streamed::Done(result),
            () = maybe_signalled(self.pause.as_mut()) => Streamed::Paused,
            Ok(_) = stop.wait_for(|stopped| *stopped) => Streamed::Stopped,
        };
        Streaming {
            streamed,
            first_text,
            thinking_since,
            started,
            capped,
            reserved_output,
        }
    }

    /// Decides what a request's answer leads to: the call, finished (`Some`), or sent again
    /// (`None`) after a reply cut short by its reservation, a charged conflict or a usage
    /// limit waited out.
    async fn after_reply(
        &mut self,
        run: &mut TurnRun,
        sent: Sent,
        retries: &mut Retries,
    ) -> Option<(Called, ModelResult)> {
        let Sent {
            called,
            result,
            capped,
        } = sent;
        // A capped local reply that hit its reservation (or overflowed the KV pool) starts
        // again with the whole context; one sent uncapped would only fail the same way.
        if self.model.local && !retries.uncapped && capped {
            let cut = match &result {
                Ok(completion) => completion.finish_reason.as_deref() == Some("length"),
                // A prompt the server refused as too large fails the same way uncapped; it
                // goes to the compaction below instead.
                Err(error) => error.is_context_overflow() && !error.is_prompt_too_large(),
            };
            if cut {
                retries.uncapped = true;
                self.emit(SessionEvent::Notice {
                    message: "the local reply was cut off by its token reservation (or the KV pool was full); it starts again below".into(),
                });
                return None;
            }
        }
        // Usage ran out: wait as the session's resume policy says, then try again.
        let Err(error) = &result else {
            return Some((called, result));
        };
        // The server refused the prompt as larger than its context: learn the size it
        // reports, compact the conversation to it, and send the call again once.
        if self.model.local && !retries.compacted && error.is_context_overflow() {
            retries.compacted = true;
            if self.shrink_to_server(run, error).await {
                return None;
            }
            return Some((called, result));
        }
        // The gateway had already run and charged this call and its result was lost:
        // the charge is booked, the budgets are checked again at the top of this loop
        // (a used-up one stops the turn there), and the call is made once more, as a
        // new call with a new id.
        if error.is_charged_conflict() && !retries.charged_retried {
            retries.charged_retried = true;
            self.book_charged_conflict(error, &mut run.total);
            return None;
        }
        if !error.is_usage_limit() {
            return Some((called, result));
        }
        let now = chrono::Local::now();
        let policy = self.shared.controls.policy();
        let Some(until) = crate::next_attempt(
            &policy,
            error.retry_after_s(),
            retries.waits,
            retries.waited,
            now,
        ) else {
            return Some((called, result));
        };
        self.wait_out_usage_limit(error, until, &run.holder, retries)
            .await;
        None
    }

    /// Answers a local server's context-overflow refusal: takes the `n_ctx` it reported as this
    /// model's window (when it is smaller than what was planned) and the prompt size it counted
    /// as the conversation's, then compacts or trims the conversation against them. True when the conversation got smaller, so the call is worth
    /// sending again.
    async fn shrink_to_server(&mut self, run: &TurnRun, error: &ModelError) -> bool {
        if let Some(limit) = error.context_limit() {
            // The runtime keeps it too, so the next agent on this model starts with it.
            if let Some(local) = self.shared.local.as_deref().filter(|_| self.model.local) {
                local.note_context_limit(&self.model.model, limit);
            }
            let current = self.learned_for(&self.model);
            if current.is_none_or(|current| limit < current) {
                self.learned_window = Some((
                    self.model.model.clone(),
                    limit,
                    self.planned_for(&self.model),
                ));
            }
        }
        // The server counted the refused prompt: size the conversation by that, not by the
        // estimate, which may be too low to make compaction or trimming act.
        if let Some(prompt) = error.refused_prompt_tokens() {
            self.last_reported = Some((self.messages.len(), prompt));
        }
        let before = self.context_tokens(&run.tool_texts);
        // The refusal is new information: compaction may be tried again.
        self.compact_mark = None;
        self.compact_stalled = false;
        self.compact_near_limit(&run.tool_texts).await;
        let mut after = self.context_tokens(&run.tool_texts);
        if after >= before
            && let Some(window) = self.known_window(&self.model)
        {
            self.trim_to(after, window * 80 / 100);
            after = self.context_tokens(&run.tool_texts);
        }
        let smaller = after < before;
        if smaller {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "the local server refused the request as larger than its context{}; the conversation was shrunk from about {before} to about {after} tokens and the call starts again",
                    error
                        .context_limit()
                        .map_or(String::new(), |limit| format!(" ({limit} tokens)")),
                ),
            });
        }
        smaller
    }

    /// Books a call whose result was lost to a conflict after the gateway charged it.
    fn book_charged_conflict(&mut self, error: &ModelError, total: &mut Usage) {
        // Booked through the gate itself, so the check at the top of this loop sees
        // it, and only there: the ledger holds it, and the turn shows a notice. A
        // gate that keeps no accounts books it through the event stream instead.
        let charged = error.charged();
        let booked = self.shared.budget_gate.as_ref().is_some_and(|gate| {
            gate.record_charge(
                &self.model.spec,
                charged.map(|charged| charged.amount()),
                charged.map(|charged| charged.currency.code()),
            )
        });
        if booked {
            self.emit(SessionEvent::Notice {
                message: match charged {
                    Some(charged) => format!(
                        "{} charged {} for a call whose result was lost; the call is \
                         made again",
                        self.model.spec,
                        charged.display()
                    ),
                    None => format!(
                        "{} charged a call whose result was lost, by an amount not \
                         known yet; the call is made again",
                        self.model.spec
                    ),
                },
            });
        } else {
            self.book_failed_call(error, &self.model.spec);
        }
        self.turn_cost.add_charged(charged);
        total.add(&Usage {
            charged,
            ..Usage::default()
        });
    }

    /// Pauses until a provider's usage limit lifts, asleep to the local runtime meanwhile.
    async fn wait_out_usage_limit(
        &self,
        error: &ModelError,
        until: chrono::DateTime<chrono::Local>,
        holder: &str,
        retries: &mut Retries,
    ) {
        self.emit(SessionEvent::Paused {
            until_unix_ms: u64::try_from(until.timestamp_millis()).unwrap_or(0),
            reason: error.to_string(),
            cause: PauseCause::UsageLimit,
        });
        let pause = Instant::now();
        // Asleep until the limit lifts: the model may be swapped out meanwhile.
        let sleeping = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, holder));
        self.shared.controls.pause_until(until).await;
        drop(sleeping);
        retries.waited += pause.elapsed();
        retries.waits += 1;
        self.emit(SessionEvent::Resumed {});
    }
}
