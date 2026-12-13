//! What the host tells the agent around it: the text of the main conversation's reply as it
//! streams, the model calls harness agents make, a conversation becoming labelled, and what
//! waits at a safe point.

use ::ratio::host::Usage;

/// Where the main conversation's reply text goes as it arrives (the session's `text_delta`).
pub trait TextSink: Send + Sync {
    fn delta(&self, text: &str);
}

/// A finished model call made by a frame other than the main conversation's own chat.
#[derive(Clone, Debug)]
pub struct CallDone {
    /// The frame's path: the harness agent's ephemeral record (never journalled as an agent).
    pub agent: String,
    pub harness: String,
    pub model: String,
    pub usage: Usage,
    /// `done`, `max_tokens`, `cancelled` or `failed`.
    pub finish: &'static str,
    pub duration_ms: u64,
}

/// Told of harness agents' calls and of labels; its events are the session's
/// `harness_call_started`, `harness_call_completed` and `conversation_labelled`.
pub trait Observer: Send + Sync {
    fn call_started(&self, agent: &str, harness: &str, model: &str);
    fn call_completed(&self, done: &CallDone);
    /// The conversation holds a labelled message for the first time; `message` is its index
    /// and `labels` the label bits it carries (never its text).
    fn conversation_labelled(&self, conv: i64, message: usize, labels: u32);
    /// A model call of the harness turn ended (every frame's, the main conversation's
    /// included, also a cancelled or failed one): the session's `model_call_completed`, so a
    /// harness turn reports each call as the native loop does, besides the turn's total.
    /// `model_id` is the id the call went to: an alias may name another model than the
    /// session's.
    fn model_call_completed(
        &self,
        _spec: &str,
        _model_id: &str,
        _usage: &Usage,
        _duration_ms: u64,
    ) {
    }
}

/// What the engine holds back until a model call on the main conversation: the native loop
/// takes it at the same point, before the call.
pub trait SafePoints: Send + Sync {
    /// Steering the user sent while the turn ran, taken in order.
    fn steering(&self) -> Vec<String>;
    /// Background notices (a command that ended), taken in order.
    fn notices(&self) -> Vec<String>;
}
