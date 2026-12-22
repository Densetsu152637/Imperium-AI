//! Loop detection for a Ratio harness's turn (`agents.loop_detection`): the native loop's guard,
//! fed by the calls the harness sends back through [`Agent::serve_dispatch`] and told of a round
//! at each safe point before a model call on the main conversation.

use std::task::{Wake, Waker};

use ::ratio::CancelToken;

use super::*;
use crate::loop_guard::{Detection, LoopGuard, LoopGuardConfig, nudge_body, stop_message};

/// One harness turn's loop watch. A first detection reaches the model as a background notice at
/// the next safe point; a second cancels the turn, which then ends with [`Self::stopped`].
pub(crate) struct RatioLoopWatch {
    state: Mutex<State>,
    cancel: CancelToken,
}

struct State {
    guard: LoopGuard,
    /// A call was recorded since the last round ended.
    pending: bool,
    stopped: Option<String>,
}

/// The token a harness turn runs under: cancelled when `outer` is (a cancelled subagent), and
/// by the loop watch, which ends only this turn and so must not cancel `outer`, whose lifetime
/// is the subagent's whole run.
///
/// The cancellation is passed on inside `outer.cancel()`, not by a task: a task would see a stop
/// only once it was scheduled, and a model call started in between would not be cancelled.
pub(crate) fn turn_token(outer: &CancelToken) -> CancelToken {
    let turn = CancelToken::new();
    outer.register(&Waker::from(Arc::new(Forward(turn.clone()))));
    turn
}

/// Woken by the outer token's cancellation, and cancels the turn's token.
struct Forward(CancelToken);

impl Wake for Forward {
    fn wake(self: Arc<Self>) {
        self.0.cancel();
    }
}

impl RatioLoopWatch {
    pub(crate) fn new(config: LoopGuardConfig, cancel: CancelToken) -> Self {
        Self {
            state: Mutex::new(State {
                guard: LoopGuard::new(config),
                pending: false,
                stopped: None,
            }),
            cancel,
        }
    }

    /// Notes a finished tool call.
    pub(crate) fn record(&self, name: &str, arguments: &str, result: &str) {
        let mut state = lock(&self.state);
        state.guard.record_call(name, arguments, result);
        state.pending = true;
    }

    /// Notes a call the permission system refused.
    pub(crate) fn record_refused(&self, name: &str, arguments: &str) {
        let mut state = lock(&self.state);
        state.guard.record_refused(name, arguments);
        state.pending = true;
    }

    /// Why the watch ended the turn, as the turn's failure message.
    pub(crate) fn stopped(&self) -> Option<String> {
        lock(&self.state).stopped.clone()
    }

    /// Ends the turn, as the user's bare No does: `why` is the turn's failure message.
    pub(crate) fn stop(&self, why: &str) {
        lock(&self.state)
            .stopped
            .get_or_insert_with(|| why.to_owned());
        self.cancel.cancel();
    }

    /// Ends the round the calls recorded since the last one made, and returns the notice for
    /// the model when it was a first detection.
    fn end_round(&self) -> Option<String> {
        let mut state = lock(&self.state);
        if state.stopped.is_some() || !std::mem::take(&mut state.pending) {
            return None;
        }
        match state.guard.end_round("")? {
            Detection::Nudge(what) => Some(nudge_body(&what)),
            Detection::Stop(what) => {
                state.stopped = Some(stop_message(&what));
                self.cancel.cancel();
                None
            }
        }
    }
}

impl crate::ratio::SafePoints for RatioLoopWatch {
    fn steering(&self) -> Vec<String> {
        Vec::new()
    }

    fn notices(&self) -> Vec<String> {
        self.end_round().into_iter().collect()
    }

    fn refused(&self, tool: &str) {
        let mut state = lock(&self.state);
        state.guard.record_unlisted(tool);
        state.pending = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_stop_ends_the_turn_token_and_not_the_runs() {
        let outer = CancelToken::new();
        let turn = turn_token(&outer);
        let watch = RatioLoopWatch::new(LoopGuardConfig::default(), turn.clone());
        for _ in 0..2 {
            for _ in 0..3 {
                watch.record("read_file", "{}", "x");
            }
            watch.end_round();
        }
        assert!(watch.stopped().is_some());
        assert!(turn.is_cancelled());
        assert!(!outer.is_cancelled(), "the run's token stays live");
    }

    #[test]
    fn the_runs_cancellation_reaches_the_turn_token_at_once() {
        let outer = CancelToken::new();
        let turn = turn_token(&outer);
        outer.cancel();
        assert!(turn.is_cancelled());
        assert!(
            turn_token(&outer).is_cancelled(),
            "a turn started after the cancellation"
        );
    }
}
