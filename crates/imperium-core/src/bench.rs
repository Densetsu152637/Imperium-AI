//! The local model benchmark: `models.bench` loads each chosen model through the same launch and
//! residency path every call uses (a background call, so it waits while the machine is saturated and
//! never evicts a model in use), sends a small fixed prompt set, and measures load time, time to first
//! token, prompt-processing speed and generation speed from the real stream. Results are saved
//! per model, hardware fingerprint and date in `local-benchmarks.json` in the data folder and
//! listed by `models.bench_results`. A run is a background task that `models.bench_cancel`
//! aborts: dropping it releases the slot at once. Nothing here runs unless a client asks.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use imperium_api::{Load, LocalModels, LocalRequest, LocalWait, Priority, holder};
use imperium_local::hardware::Hardware;
use imperium_local::monitor::{Probe, ProcessSample, SystemProbe};
use imperium_local::residency::Action;
use imperium_local::runtime::llama_cpp_ref;
use imperium_local::supervisor::Supervisor;
use imperium_models::DataLines;
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    BenchPrompt, BenchResult, BenchRun, MODEL_BENCH_PROGRESS, ModelBenchParams,
    ModelBenchResultsParams, ModelBenchResultsResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast::error::TryRecvError;
use tokio::task::{AbortHandle, JoinHandle};

use crate::DaemonState;

mod fingerprint;
mod measure;
mod memory;
mod prompts;
mod run;
mod store;
use fingerprint::current_fingerprints;
pub(crate) use fingerprint::fingerprint;
use prompts::{PROMPTS, Prompt};
use run::now;
pub(crate) use run::start;
pub(crate) use store::results;
use store::save;

use measure::measure_model;

use memory::MemoryWatch;
#[cfg(test)]
mod tests;

/// Where results are kept, in the data folder.
const STORE_FILE: &str = "local-benchmarks.json";
/// Results kept; the oldest are dropped past this.
const KEEP_RESULTS: usize = 200;
/// Runs kept in memory for `models.bench_results`; the oldest finished ones are dropped.
const KEEP_RUNS: usize = 20;
/// How often the run's step is refreshed from the runtime while a model loads or waits.
const STEP_INTERVAL: Duration = Duration::from_millis(400);
/// How often the server process's memory is read.
const MEMORY_INTERVAL: Duration = Duration::from_secs(1);
/// Longest a model may take to begin answering when its `max_wait_s` is not set.
const DEFAULT_FIRST_TOKEN_LIMIT: Duration = Duration::from_secs(600);
/// Longest a started answer may go without a token.
const IDLE_LIMIT: Duration = Duration::from_secs(120);
/// Characters counted as a token when a prompt's size is estimated for the reservation.
const CHARS_PER_TOKEN: usize = 4;

/// Benchmark runs since the daemon started.
#[derive(Debug, Default)]
pub struct Bench {
    runs: Mutex<Vec<Entry>>,
    next_id: AtomicU64,
    /// Serialises reads and writes of the results file.
    store: Mutex<()>,
    /// Test hook: the next run's task panics when it starts.
    #[cfg(any(test, feature = "testing"))]
    panic_next: std::sync::atomic::AtomicBool,
}

#[derive(Debug)]
struct Entry {
    run: BenchRun,
    /// Stops the run's task; `None` once it has ended.
    abort: Option<AbortHandle>,
}

impl Bench {
    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        // Every update is a single assignment, so the list stays consistent across a panic.
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every run, oldest first.
    pub fn runs(&self) -> Vec<BenchRun> {
        self.lock().iter().map(|entry| entry.run.clone()).collect()
    }

    /// Stops a running benchmark: its task is aborted, which drops the slot it holds. False when
    /// no running benchmark has that id.
    pub fn cancel(&self, state: &DaemonState, run_id: &str) -> bool {
        let run = {
            let mut runs = self.lock();
            let Some(entry) = runs
                .iter_mut()
                .find(|entry| entry.run.run_id == run_id && entry.run.state == "running")
            else {
                return false;
            };
            // The state changes first, under the lock the task takes before it saves anything,
            // so a result that finishes now is not saved after the run was cancelled.
            entry.run.state = "cancelled".into();
            entry.run.step = None;
            entry.run.message = Some("Stopped before it finished.".into());
            if let Some(abort) = entry.abort.take() {
                abort.abort();
            }
            entry.run.clone()
        };
        state.announce(MODEL_BENCH_PROGRESS, run);
        true
    }

    /// Runs `change` on a run, announcing the result when it returns true.
    fn update(&self, state: &DaemonState, run_id: &str, change: impl FnOnce(&mut BenchRun)) {
        let run = {
            let mut runs = self.lock();
            let Some(entry) = runs
                .iter_mut()
                .find(|entry| entry.run.run_id == run_id && entry.run.state == "running")
            else {
                return;
            };
            change(&mut entry.run);
            entry.run.clone()
        };
        state.announce(MODEL_BENCH_PROGRESS, run);
    }
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}
