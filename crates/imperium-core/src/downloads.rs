//! Model downloads from Hugging Face: listing what a repository offers, download jobs running
//! in the background with `models.download_progress` notifications, and a rescan of the model
//! folders when one finishes so the model appears in `models.local`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use imperium_local::context::{CacheType, KvShape};
use imperium_local::hf::{
    Choice, HfError, Hub, RepoFile, Search, SearchSort, Weights, choose, default_variant,
    projectors,
};
use imperium_local::suggest::{Need, Ranked, Source};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    DownloadJob, HfCardParams, HfCardResult, HfFile, HfFilesParams, HfFilesResult, HfModelSummary,
    HfSearchParams, HfSearchResult, HfVariant, KvBytesPerToken, KvEstimate, LocalModelRow,
    MODEL_DOWNLOAD_PROGRESS, ModelDownloadParams, ModelRecommendParams, ModelRecommendResult,
    ModelRecommendation, ModelRemoveParams, ModelRemoveResult,
};
use serde::{Deserialize, Serialize};
use tokio::task::AbortHandle;

use crate::DaemonState;

mod catalog;
mod kv;
mod manifest;
mod remove;
mod transfer;
pub(crate) use catalog::{card, files, recommend, search};
pub(crate) use kv::Kv;
use kv::{Layout, kv_context, layout};
use manifest::Downloaded;
pub(crate) use remove::remove;
pub(crate) use transfer::start;
#[cfg(test)]
mod tests;

/// Progress notifications are sent at most this often per job, plus one as each file ends.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const DEFAULT_REVISION: &str = "main";

/// Free space kept on the download drive beyond what a download needs.
pub(crate) const DISK_MARGIN_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Search results a recommendation draws on, repositories whose files it lists in all, and
/// how many listings run at once.
const RECOMMEND_SEARCH: u32 = 30;
const RECOMMEND_LISTINGS: usize = 10;
const RECOMMEND_PARALLEL: usize = 3;
/// Curated repositories a recommendation lists before search results.
const RECOMMEND_CURATED: usize = 4;
/// The record of finished downloads in the data folder: what `models.remove` may delete.
const MANIFEST: &str = "model-downloads.json";
/// The KV layouts read from Hub GGUF headers, in the data folder, and the most kept.
const LAYOUTS: &str = "hub-kv-layouts.json";
const MAX_LAYOUTS: usize = 2000;

/// Download jobs since the daemon started.
#[derive(Debug, Default)]
pub struct Downloads {
    jobs: Mutex<Vec<Entry>>,
    next_id: AtomicU64,
    /// Serialises reads and writes of the manifest.
    manifest: Mutex<()>,
    /// The layouts read from Hub headers ([`LAYOUTS`]), loaded on first use.
    layouts: Mutex<Option<std::collections::BTreeMap<String, Layout>>>,
}

#[derive(Debug)]
struct Entry {
    job: DownloadJob,
    /// Stops the job's task; `None` once it has ended.
    abort: Option<AbortHandle>,
}

impl Downloads {
    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        // Every update is a single assignment, so the list stays consistent across a panic.
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every job, oldest first.
    pub fn list(&self) -> Vec<DownloadJob> {
        self.lock().iter().map(|entry| entry.job.clone()).collect()
    }

    /// Stops a running job, leaving its `.part` files to resume from. False when no running
    /// job has that id.
    pub fn cancel(&self, state: &DaemonState, job_id: &str) -> bool {
        let job = {
            let mut jobs = self.lock();
            let Some(entry) = jobs
                .iter_mut()
                .find(|entry| entry.job.job_id == job_id && entry.job.state == "running")
            else {
                return false;
            };
            if let Some(abort) = entry.abort.take() {
                abort.abort();
            }
            entry.job.state = "cancelled".into();
            entry.job.clone()
        };
        state.announce(MODEL_DOWNLOAD_PROGRESS, job);
        true
    }

    /// Runs `change` on a job; `None` when there is no such job.
    fn update<R>(&self, job_id: &str, change: impl FnOnce(&mut Entry) -> R) -> Option<R> {
        let mut jobs = self.lock();
        let entry = jobs.iter_mut().find(|entry| entry.job.job_id == job_id)?;
        Some(change(entry))
    }
}

/// An RPC error for a Hub failure: the request's fault (a missing token, an unknown repository
/// or quantisation) or the network's.
fn rpc_error(error: HfError) -> ErrorObject {
    let code = match error {
        HfError::Http { .. } | HfError::Listing { .. } | HfError::Io(..) => codes::INTERNAL_ERROR,
        _ => codes::INVALID_PARAMS,
    };
    ErrorObject::new(code, error.to_string())
}

/// `<download_dir>/<owner>/<name>` for a repository id already checked by the Hub.
pub(crate) fn destination(state: &DaemonState, repo: &str) -> std::path::PathBuf {
    let mut dir = state.settings().models.download_dir(state.data_dir());
    dir.extend(repo.split('/'));
    dir
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}
