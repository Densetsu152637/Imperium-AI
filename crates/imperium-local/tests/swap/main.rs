//! Stage 2d: subagent-first model swapping on a GPU that holds one model at a time. An
//! orchestrator waiting for its subagents is swapped out with its slots saved, the subagents
//! run, and the orchestrator comes back with its slots restored. llama-server is replaced by
//! in-process fakes that record what they were asked to do; agents are played by the test
//! through the same calls the agent loop makes (attach for a turn, waiting in `await_tasks`, a
//! lease per model call).

mod basic;
mod cpu_lane;
mod helpers;
mod limits;
mod recovery;
