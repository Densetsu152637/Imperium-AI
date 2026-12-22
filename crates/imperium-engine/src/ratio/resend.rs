//! When a local model's call is sent again, and what the next request carries: thinking that used
//! up its room is answered with thinking off, a long answer goes on where it was cut, and a tool
//! call cut in the middle is made again with the whole context. What the program already read is
//! never repeated to it.

use imperium_api::ChatMessage;
use imperium_models::{Completion, SeamCompletion};

use super::call::{Attempted, Counts, Ended};
use super::models::StreamRequest;
use crate::runtime::{message_tokens, whole};
use crate::thinking::{cut_at_limit, no_answer, repeats, resume_messages};

/// How often one long answer goes on after its length limit cut it. Each part has the model's
/// whole reply limit, so four parts of 8,192 tokens by default.
const MAX_CONTINUATIONS: u32 = 3;
/// The least room worth going on in, in tokens of the model's window.
const MIN_ROOM: u64 = 1_024;

/// What a call remembers across its attempts.
#[derive(Default)]
pub(super) struct CallState {
    /// The lease was opened uncapped once already; it is never done twice.
    pub(super) reopened: bool,
    /// The call is made on a lease with no reservation of its reply's size.
    pub(super) uncapped: bool,
    /// The attempt was sent with the lease's reservation as its only cap, which may cut the
    /// reply short.
    pub(super) cut: bool,
    /// The request carries no `max_tokens`: the attempt before was cut inside a tool call.
    pub(super) whole: bool,
    /// Thinking is off from here on: the model used up what it may think, or goes on with an
    /// answer it had begun.
    pub(super) quiet: bool,
    /// The attempt's text is not given to the program, which has the text of the attempt before.
    pub(super) muted: bool,
    /// The messages of the next attempt, in place of the request's.
    pub(super) messages: Option<Vec<ChatMessage>>,
    /// What they add to the prompt's estimate.
    pub(super) extra_prompt: u32,
    notes: Option<String>,
    continued: u32,
}

/// Whether the request's cap is the model's own reply limit, which Ratio fills in when the
/// program sets none (or a higher one): being cut there is for Imperium to make good.
pub(super) fn at_reply_limit(req: &StreamRequest) -> bool {
    !req.own_cap && req.max_tokens.is_some() && req.max_tokens == req.entry.card.max_output
}

/// Whether a reply that was cut holds a tool call cut in its arguments, or before them: with none
/// yet it would run as a call with no arguments.
fn broken_call(reply: &Completion) -> bool {
    for c in &reply.tool_calls {
        if serde_json::from_str::<serde_json::Value>(&c.function.arguments).is_err() {
            return true;
        }
    }
    false
}

impl CallState {
    /// The tokens the next lease reserves beyond the model's reply limit: what the thinking needs
    /// beside the answer, for a call that thinks and that its program does not cap.
    pub(super) fn extra_reply(&self, req: &StreamRequest) -> u32 {
        if self.quiet || req.thinking.off || !at_reply_limit(req) {
            return 0;
        }
        (req.thinking.allowance).map_or(0, |allowance| allowance.extra_reply())
    }

    /// Whether the last attempt was cut by a limit the program did not set.
    pub(super) fn cut_here(&self, req: &StreamRequest) -> bool {
        self.cut || at_reply_limit(req)
    }

    /// Decides whether a local call goes on after `ended`: sets up the next attempt and gives
    /// the notice that says so. `None` when the attempt is the call's last.
    pub(super) fn go_on(
        &mut self,
        ended: &Attempted,
        req: &StreamRequest,
        counts: &Counts,
    ) -> Option<String> {
        if !req.entry.model.local || req.raw.is_some() {
            return None;
        }
        let name = &req.entry.name;
        let reply = match ended {
            Ended::Done(Ok(sent)) => Some(&sent.completion),
            Ended::Thought => None,
            _ => return None,
        };
        let thinking = counts.thinking();
        if reply.is_none_or(|reply| self.cut_here(req) && thinking.used_up(reply)) {
            // Once: a model that thinks on although it was asked not to is not asked again.
            if self.quiet {
                return None;
            }
            self.notes = thinking.notes();
            let messages = self.resumed(req, &counts.said());
            self.next(req, messages);
            return Some(thinking.notice(name));
        }
        let reply = reply.filter(|reply| cut_at_limit(reply) && at_reply_limit(req))?;
        let broken = broken_call(reply);
        // With no limit the user lets the thinking go on, past the reply limit too.
        let unanswered =
            reply.text.is_empty() && reply.tool_calls.is_empty() && thinking.tokens() > 0;
        if broken || unanswered {
            if self.whole {
                return None;
            }
            self.whole = true;
            self.reopened = true;
            self.uncapped = true;
            self.muted = broken && counts.delivered();
            return Some(format!(
                "the reply of the local model {name} was cut at its limit before it was usable; the call is sent once more with the whole context"
            ));
        }
        self.continuation(req, counts, reply)
    }

    /// A cut answer in plain text goes on in another request. One with a schema or log
    /// probabilities is one unit and does not; nor does one that repeats itself, or that has no
    /// room left.
    fn continuation(
        &mut self,
        req: &StreamRequest,
        counts: &Counts,
        reply: &Completion,
    ) -> Option<String> {
        let said = counts.said();
        if self.continued >= MAX_CONTINUATIONS
            || self.muted
            || reply.text.is_empty()
            || !reply.tool_calls.is_empty()
            || req.seam.schema.is_some()
            || req.seam.logprobs.is_some()
            || repeats(&said)
        {
            return None;
        }
        let messages = self.resumed(req, &said);
        let prompt = u64::from(req.prompt_tokens.unwrap_or(0))
            + u64::from(extra_tokens(&req.messages, &messages));
        if (req.entry.card.window).is_some_and(|window| prompt + MIN_ROOM > window) {
            return None;
        }
        self.continued += 1;
        self.next(req, messages);
        Some(format!(
            "the answer of the local model {} reached the most one reply may hold (runtime.llamacpp.max_output_tokens); it goes on in another call",
            req.entry.name
        ))
    }

    fn resumed(&self, req: &StreamRequest, said: &str) -> Vec<ChatMessage> {
        resume_messages(&req.messages, said, self.notes.as_deref())
    }

    /// The next attempt sends `messages` with thinking off, on a lease of its own size: never
    /// uncapped, whatever the attempt before was, and always with a cap of its own.
    fn next(&mut self, req: &StreamRequest, messages: Vec<ChatMessage>) {
        self.quiet = true;
        self.uncapped = false;
        self.whole = false;
        // They hold what the program already read, so what follows is new to it.
        self.muted = false;
        self.extra_prompt = extra_tokens(&req.messages, &messages);
        self.messages = Some(messages);
    }

    /// The end of a call whose answer was going on: a continuation that failed leaves the part
    /// the program has, cut at its limit, instead of failing the call.
    pub(super) fn keep_answer(&self, ended: Attempted) -> Attempted {
        match ended {
            Ended::Done(Err(_)) | Ended::Closed(_) | Ended::Thought if self.continued > 0 => {
                Ended::Done(Ok(SeamCompletion {
                    completion: no_answer(),
                    ..SeamCompletion::default()
                }))
            }
            ended => ended,
        }
    }
}

/// What `messages` add to the estimate of a prompt of `base`.
fn extra_tokens(base: &[ChatMessage], messages: &[ChatMessage]) -> u32 {
    let tokens = |messages: &[ChatMessage]| whole(messages.iter().map(message_tokens).sum());
    tokens(messages).saturating_sub(tokens(base))
}
