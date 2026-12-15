//! The saved results in the data folder, and `models.bench_results`.

use super::*;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Saved {
    pub(super) results: Vec<BenchResult>,
}

pub(super) fn store_path(state: &DaemonState) -> PathBuf {
    state.data_dir().join(STORE_FILE)
}

/// Reads the saved results. A missing file is an empty store; one that cannot be parsed is set
/// aside as `*.bad` (like the environments file) so it is not overwritten, and the store starts
/// again; one that cannot be read at all is an error, so nothing is written over it.
pub(super) fn read_saved(path: &Path) -> std::io::Result<Vec<BenchResult>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    match serde_json::from_slice::<Saved>(&bytes) {
        Ok(saved) => Ok(saved.results),
        Err(error) => {
            let aside = path.with_extension("json.bad");
            tracing::warn!(path = %path.display(), %error, "benchmark results could not be parsed; setting the file aside");
            std::fs::rename(path, aside)?;
            Ok(Vec::new())
        }
    }
}

/// Appends `result` to the results file, keeping the newest [`KEEP_RESULTS`].
pub(super) fn save(state: &DaemonState, result: &BenchResult) -> std::io::Result<()> {
    let bench = state.bench();
    let _guard = bench.store.lock().unwrap_or_else(PoisonError::into_inner);
    let path = store_path(state);
    let mut results = read_saved(&path)?;
    results.push(result.clone());
    let excess = results.len().saturating_sub(KEEP_RESULTS);
    results.drain(..excess);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(&Saved { results }).map_err(std::io::Error::other)?;
    imperium_api::fs::replace_file(&path, &temporary, bytes)
}

/// `models.bench_results`.
pub(crate) fn results(
    state: &DaemonState,
    params: ModelBenchResultsParams,
) -> ModelBenchResultsResult {
    let saved = {
        let _guard = state
            .bench()
            .store
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        read_saved(&store_path(state)).unwrap_or_else(|error| {
            tracing::warn!(%error, "benchmark results could not be read");
            Vec::new()
        })
    };
    let mut results: Vec<BenchResult> = saved
        .into_iter()
        .filter(|result| {
            params
                .model
                .as_ref()
                .is_none_or(|id| &result.model_id == id)
        })
        .collect();
    results.reverse();
    ModelBenchResultsResult {
        hardware_fingerprint: current_fingerprints(state, "llamacpp").0,
        hardware_fingerprints: ["llamacpp", "vllm"]
            .iter()
            .map(|runtime| current_fingerprints(state, runtime).0)
            .collect(),
        results,
        runs: state.bench().runs(),
    }
}
