//! One turn of an agent: the native loop that calls the model and runs its tool calls until it
//! answers without tools, or the session's Ratio harness running the turn instead.
//!
//! - [`run`]: the loop and what a step does around its model call;
//! - [`model_call`]: one call's request, streaming and retries;
//! - [`tool_round`]: an answer's tool calls and the loop guard;
//! - [`steering`]: the safe point between calls (steering, pause, stop, background yield);
//! - [`access`]: clients, local slots, budgets and a call's accounting;
//! - [`prompt`]: the harness state and the swappable tail of the system prompt;
//! - [`dereference`]: the harness's rewrite step;
//! - [`ratio_run`], [`ratio_events`]: a turn driven by a Ratio harness;
//! - [`support`]: small helpers (wait reasons, usage and cost sums).

use super::*;

mod access;
mod dereference;
mod model_call;
mod prompt;
mod ratio_events;
mod ratio_run;
mod run;
mod steering;
mod support;
mod tool_round;

use model_call::Called;
pub(crate) use support::effective_window;
use support::thinking_finished;
pub(super) use support::{
    Streamed, TurnCost, add_cost, add_usage, currency_of, generation_speed, maybe_signalled,
    millis, signalled, slot_wait_in_use, token_usage, wait_reason,
};
