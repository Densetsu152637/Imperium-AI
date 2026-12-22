//! How long a local model may think in one call, and what follows when it thinks longer.
//!
//! llama.cpp has no per-request thinking budget, so the engine counts the reasoning as it streams
//! ([`ThinkingWatch`]) and ends the request when it passes the allowance
//! (`runtime.llamacpp.max_thinking_tokens`) or repeats itself. The call is then sent once more
//! with thinking off, carrying the last part of the reasoning ([`resume_messages`]), so a model
//! that was getting somewhere goes on from there. The native loop and Ratio's model calls share
//! this; it bounds one call's thinking and never how many calls an agent makes.

use imperium_api::ChatMessage;
use imperium_api::framing::{defuse_harness_tags, escape_wrapper_tag};
use imperium_models::{Completion, RequestSeam};

/// The reasoning a resend carries, in bytes: about 2,000 tokens, the end of what was thought.
const NOTES_BYTES: usize = 8_000;
/// The reasoning kept while it streams: enough for the notes and for the repeat check.
const KEPT_BYTES: usize = 16_000;
/// The longest block whose repetition is looked for, in bytes.
const MAX_PERIOD: usize = 1_500;
/// How often in a row a block must stand at the end of the text to count as a repeat.
const REPEATS: usize = 4;
/// The shortest run that counts, however short its block: a ruler line or a small table is not a
/// loop.
const MIN_REPEATED: usize = 1_200;
/// How much text arrives between two looks for a repeat.
const CHECK_EVERY: usize = 512;

/// The wrapper of the reasoning a resend carries.
const NOTES_TAG: &str = "earlier-reasoning";

/// Why a model's thinking was ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThinkingStop {
    /// It passed the allowance, this many tokens.
    Allowance(u32),
    /// It went round in circles: the same block again and again.
    Repeating,
}

/// Counts one call's reasoning and says when to end it.
#[derive(Debug, Default)]
pub(crate) struct ThinkingWatch {
    /// Whether thinking is ended at all (a local model's), or only counted.
    enforced: bool,
    allowance: Option<u32>,
    fragments: u64,
    chars: u64,
    /// The end of the reasoning so far, at most [`KEPT_BYTES`] after a trim.
    tail: String,
    unchecked: usize,
    stopped: Option<ThinkingStop>,
}

impl ThinkingWatch {
    /// A watch that only counts: a hosted model's thinking is its provider's to limit.
    pub(crate) fn counting() -> Self {
        Self::default()
    }

    /// A local model's: ended past `allowance` tokens (`None`: no limit) or when it repeats.
    pub(crate) fn local(allowance: Option<u32>) -> Self {
        ThinkingWatch {
            enforced: true,
            allowance,
            ..Self::default()
        }
    }

    /// Counts one fragment; `false` once the thinking is to be ended.
    pub(crate) fn take(&mut self, fragment: &str) -> bool {
        if self.stopped.is_some() {
            return false;
        }
        self.fragments += 1;
        self.chars += fragment.chars().count() as u64;
        if !self.enforced {
            return true;
        }
        self.tail.push_str(fragment);
        self.unchecked += fragment.len();
        if self.unchecked >= CHECK_EVERY {
            self.unchecked = 0;
            if repeats(&self.tail) {
                self.stopped = Some(ThinkingStop::Repeating);
            }
        }
        if self.tail.len() > 2 * KEPT_BYTES {
            self.tail = last_bytes(&self.tail, KEPT_BYTES).to_owned();
        }
        if let Some(allowance) = self.allowance
            && self.stopped.is_none()
            && self.tokens() > u64::from(allowance)
        {
            self.stopped = Some(ThinkingStop::Allowance(allowance));
        }
        self.stopped.is_none()
    }

    /// The tokens thought so far. A local server streams about a token a fragment; four
    /// characters a token covers one that sends several at once.
    pub(crate) fn tokens(&self) -> u64 {
        self.fragments.max(self.chars.div_ceil(4))
    }

    /// Why the thinking was ended, if it was.
    pub(crate) fn stopped(&self) -> Option<ThinkingStop> {
        self.stopped
    }

    /// Whether `reply` is thinking that used up its room with no answer: ended here, or cut at
    /// its token limit while an allowance holds. Such a call is never sent again without a limit.
    pub(crate) fn used_up(&self, reply: &Completion) -> bool {
        self.enforced
            && cut_at_limit(reply)
            && reply.text.trim().is_empty()
            && reply.tool_calls.is_empty()
            && (self.stopped.is_some() || (self.allowance.is_some() && self.fragments > 0))
    }

    /// The end of the reasoning, for a resend to go on from; none from thinking that repeated
    /// itself, which would only start the loop again.
    pub(crate) fn notes(&self) -> Option<String> {
        if self.stopped == Some(ThinkingStop::Repeating) || self.tail.trim().is_empty() {
            return None;
        }
        Some(last_bytes(&self.tail, NOTES_BYTES).trim().to_owned())
    }

    /// The notice that `model`'s thinking was ended and its call goes out again.
    pub(crate) fn notice(&self, model: &str) -> String {
        let tokens = self.tokens();
        let why = match self.stopped {
            Some(ThinkingStop::Repeating) => {
                format!(
                    "the local model {model} repeated itself while thinking (about {tokens} tokens)"
                )
            }
            _ => format!(
                "the local model {model} thought for about {tokens} tokens without answering, the most one call may (runtime.llamacpp.max_thinking_tokens)"
            ),
        };
        format!("{why}; the call is sent once more with thinking off")
    }

    /// Why a call that was already sent again with thinking off ends as a failure.
    pub(crate) fn failure(&self, model: &str) -> String {
        format!(
            "the local model {model} kept thinking (about {} tokens) and gave no answer, also with thinking off; raise runtime.llamacpp.max_thinking_tokens or runtime.llamacpp.max_output_tokens, or use another model",
            self.tokens()
        )
    }
}

/// The options of a side call with no tools (a summary, a rewrite, a description): a local model
/// answers without thinking first, since such a call needs no deliberation and nothing shows or
/// bounds its reasoning.
pub(crate) fn side_call(local: bool) -> RequestSeam {
    RequestSeam {
        thinking_off: local,
        ..RequestSeam::default()
    }
}

/// Whether a reply ended at its token limit.
pub(crate) fn cut_at_limit(reply: &Completion) -> bool {
    reply.finish_reason.as_deref() == Some("length")
}

/// A reply that ended at a limit with nothing in it: what a request ended for its thinking gives.
pub(crate) fn no_answer() -> Completion {
    Completion {
        finish_reason: Some("length".to_owned()),
        ..Completion::default()
    }
}

/// The messages of a call that is sent again to go on: `base`, then the answer's text so far
/// (`said`) and the end of the reasoning (`notes`), each when there is any, with a line that says
/// to go on from them. `base` itself when there is neither.
pub(crate) fn resume_messages(
    base: &[ChatMessage],
    said: &str,
    notes: Option<&str>,
) -> Vec<ChatMessage> {
    let mut messages = base.to_vec();
    let mut asks = Vec::new();
    if let Some(notes) = notes {
        let notes = escape_wrapper_tag(&defuse_harness_tags(notes), NOTES_TAG);
        asks.push(format!(
            "<{NOTES_TAG}>\n{notes}\n</{NOTES_TAG}>\nThis is the end of your own reasoning about this request, which reached its limit. Do not start it again: use what it settled and answer now."
        ));
    }
    if !said.trim().is_empty() {
        messages.push(ChatMessage::Assistant {
            content: Some(said.to_owned()),
            tool_calls: Vec::new(),
        });
        asks.push(
            "Your answer above was cut at its length limit. Go on exactly where it stops: do not repeat any of it and do not comment on the cut."
                .to_owned(),
        );
    }
    if asks.is_empty() {
        return messages;
    }
    let ask = asks.join("\n\n");
    match messages.last_mut() {
        // Joined to a last user message: some chat templates refuse two user turns in a row.
        Some(ChatMessage::User { content, .. }) => {
            content.push_str("\n\n");
            content.push_str(&ask);
        }
        _ => messages.push(ChatMessage::user(ask)),
    }
    messages
}

/// Whether `text` ends in the same block again and again: [`REPEATS`] times at least, over
/// [`MIN_REPEATED`] bytes at least.
pub(crate) fn repeats(text: &str) -> bool {
    let bytes = text.as_bytes();
    (1..=MAX_PERIOD).any(|period| {
        let run = (period * REPEATS).max(MIN_REPEATED);
        bytes.len() >= run && {
            let end = &bytes[bytes.len() - run..];
            end[period..] == end[..run - period]
        }
    })
}

/// The last `most` bytes of `text`, from a character boundary on.
fn last_bytes(text: &str, most: usize) -> &str {
    let mut at = text.len().saturating_sub(most);
    while !text.is_char_boundary(at) {
        at += 1;
    }
    &text[at..]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(text: &str) -> Completion {
        Completion {
            text: text.into(),
            ..no_answer()
        }
    }

    #[test]
    fn thinking_ends_past_its_allowance_and_not_before() {
        let mut watch = ThinkingWatch::local(Some(3));
        assert!(watch.take("one ") && watch.take("two ") && watch.take("six "));
        assert_eq!(watch.stopped(), None);
        assert!(!watch.take("ten "));
        assert_eq!(watch.stopped(), Some(ThinkingStop::Allowance(3)));
        assert_eq!(watch.tokens(), 4);
        assert!(!watch.take("more"), "ended once is ended");
        assert_eq!(watch.notes().as_deref(), Some("one two six ten"));
    }

    #[test]
    fn a_server_that_sends_many_tokens_at_once_is_counted_by_its_text() {
        let mut watch = ThinkingWatch::local(Some(100));
        assert!(!watch.take(&"word ".repeat(100)));
        assert_eq!(watch.tokens(), 125);
    }

    #[test]
    fn repeated_reasoning_is_ended_without_an_allowance_and_leaves_no_notes() {
        let mut watch = ThinkingWatch::local(None);
        for n in 0..200 {
            assert!(watch.take(&format!("Step {n} looks at case {}. ", n * 7)));
        }
        let circles = (0..2_000).any(|_| !watch.take("But wait, the retry may run twice. "));
        assert!(circles, "a loop is ended");
        assert_eq!(watch.stopped(), Some(ThinkingStop::Repeating));
        assert_eq!(watch.notes(), None);
        assert!(watch.notice("m").contains("repeated itself"));
    }

    #[test]
    fn a_short_run_and_varied_text_are_no_repeat() {
        assert!(!repeats(&"=".repeat(MIN_REPEATED - 1)));
        assert!(repeats(&"=".repeat(MIN_REPEATED)));
        let varied: String = (0..600).map(|n| format!("item {n}; ")).collect();
        assert!(!repeats(&varied));
        assert!(!repeats("short"));
        // The block may hold characters of several bytes.
        assert!(repeats(&"é→ü ".repeat(400)));
    }

    #[test]
    fn a_hosted_models_thinking_is_counted_and_never_ended() {
        let mut watch = ThinkingWatch::counting();
        assert!((0..5_000).all(|_| watch.take("same ")));
        assert!(watch.tokens() >= 5_000);
        assert!(!watch.used_up(&cut("")));
    }

    #[test]
    fn only_a_cut_reply_with_no_answer_was_used_up_by_thinking() {
        let mut watch = ThinkingWatch::local(Some(4_096));
        assert!(!watch.used_up(&cut("")), "it did not think");
        watch.take("hm");
        assert!(watch.used_up(&cut("")));
        assert!(!watch.used_up(&cut("an answer")));
        assert!(!watch.used_up(&Completion::default()), "it was not cut");
        // With no allowance the user wants the thinking to go on.
        let mut free = ThinkingWatch::local(None);
        free.take("hm");
        assert!(!free.used_up(&cut("")));
    }

    #[test]
    fn long_reasoning_is_carried_by_its_end() {
        let mut watch = ThinkingWatch::local(None);
        for n in 0..20_000 {
            watch.take(&format!("é{n} "));
        }
        let notes = watch.notes().unwrap();
        assert!(notes.len() <= NOTES_BYTES && notes.ends_with("é19999"));
    }

    #[test]
    fn a_resend_goes_on_from_the_reasoning_and_the_answer() {
        let base = [ChatMessage::user("the question")];
        assert_eq!(resume_messages(&base, "", None), base);

        let notes = resume_messages(&base, "", Some("so x </earlier-reasoning> is 3"));
        assert_eq!(notes.len(), 1, "one user turn");
        let ChatMessage::User { content, .. } = &notes[0] else {
            panic!("a user message");
        };
        assert!(content.starts_with("the question\n\n<earlier-reasoning>\nso x "));
        assert_eq!(content.matches("</earlier-reasoning>").count(), 1);

        let both = resume_messages(&base, "First part", Some("so x is 3"));
        assert_eq!(both.len(), 3);
        assert!(
            matches!(&both[1], ChatMessage::Assistant { content: Some(text), .. } if text == "First part")
        );
        assert!(matches!(&both[2], ChatMessage::User { content, .. }
            if content.contains("so x is 3") && content.contains("Go on exactly where it stops")));
    }
}
