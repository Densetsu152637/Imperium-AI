//! Starting a run and driving it through its models.

use imperium_protocol::methods::LocalModelRow;

use super::*;

/// `models.bench`: chooses the models, starts the run, and returns it.
pub(crate) fn start(
    state: Arc<DaemonState>,
    params: ModelBenchParams,
) -> Result<BenchRun, ErrorObject> {
    if state.local_runtime().is_none() {
        return Err(invalid(
            "No local models are set up; add a model folder first.",
        ));
    }
    let listing = state.local_models();
    let models = chosen_models(&listing.models, params.model.as_deref())?;
    let bench = state.bench();
    let run = begin_run(bench, &models)?;
    state.announce(MODEL_BENCH_PROGRESS, &run);
    let task = tokio::spawn(run_all(
        Arc::clone(&state),
        run.run_id.clone(),
        models,
        params.cold.unwrap_or(true),
    ));
    bench.update_entry(&run.run_id, |entry| match entry.run.state.as_str() {
        "running" => entry.abort = Some(task.abort_handle()),
        // Cancelled before the handle was stored.
        _ => task.abort(),
    });
    fail_if_panicked(Arc::clone(&state), run.run_id.clone(), task);
    Ok(run)
}

/// The models a run measures: the one named, which must exist, run here and be turned on, or
/// else every model that can run.
pub(super) fn chosen_models(
    rows: &[LocalModelRow],
    wanted: Option<&str>,
) -> Result<Vec<String>, ErrorObject> {
    let models: Vec<String> = match wanted.map(str::trim) {
        Some(wanted) if !wanted.is_empty() => {
            let id = wanted
                .strip_prefix("llamacpp:")
                .or_else(|| wanted.strip_prefix("vllm:"))
                .or_else(|| wanted.strip_prefix("ncm:"))
                .unwrap_or(wanted);
            let Some(row) = rows.iter().find(|row| row.id == id) else {
                return Err(invalid(format!(
                    "no local model {wanted:?} in the model folders; see models.local"
                )));
            };
            if let Some(problem) = &row.problem {
                return Err(invalid(format!("{} cannot run here: {problem}", row.id)));
            }
            if !row.enabled {
                return Err(invalid(format!(
                    "{} is turned off (\"Use this model\" in Settings → Models)",
                    row.id
                )));
            }
            vec![row.id.clone()]
        }
        _ => rows
            .iter()
            .filter(|row| row.problem.is_none() && row.enabled)
            .map(|row| row.id.clone())
            .collect(),
    };
    if models.is_empty() {
        return Err(invalid("There are no local models that can run here."));
    }
    Ok(models)
}

/// Records a new running run, refusing while another runs and dropping the oldest finished
/// runs past [`KEEP_RUNS`].
fn begin_run(bench: &Bench, models: &[String]) -> Result<BenchRun, ErrorObject> {
    let mut runs = bench.lock();
    if runs.iter().any(|entry| entry.run.state == "running") {
        return Err(invalid(
            "A benchmark is already running; wait for it or cancel it.",
        ));
    }
    // The list of runs is bounded: the oldest finished ones go.
    while runs.len() >= KEEP_RUNS {
        runs.remove(0);
    }
    let number = bench.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let run = BenchRun {
        run_id: format!("bench-{number}"),
        state: "running".into(),
        models: models.to_vec(),
        current: None,
        step: Some("starting".into()),
        models_done: 0,
        results: Vec::new(),
        message: None,
    };
    runs.push(Entry {
        run: run.clone(),
        abort: None,
    });
    Ok(run)
}

/// A run whose task panics must not stay `running` for ever.
fn fail_if_panicked(state: Arc<DaemonState>, run_id: String, task: JoinHandle<()>) {
    tokio::spawn(async move {
        if let Err(error) = task.await
            && error.is_panic()
        {
            tracing::error!(run = %run_id, "the benchmark task panicked");
            let bench = state.bench();
            bench.update_entry(&run_id, |entry| {
                if entry.run.state == "running" {
                    entry.abort = None;
                    entry.run.state = "failed".into();
                    entry.run.current = None;
                    entry.run.step = None;
                    entry.run.message = Some("The benchmark stopped unexpectedly.".into());
                    state.announce(MODEL_BENCH_PROGRESS, entry.run.clone());
                }
            });
        }
    });
}

impl Bench {
    /// Test hook: makes the next run's task panic, to see that the run is then `failed`.
    #[cfg(any(test, feature = "testing"))]
    pub fn inject_panic(&self) {
        self.panic_next.store(true, Ordering::SeqCst);
    }

    pub(super) fn update_entry(&self, run_id: &str, change: impl FnOnce(&mut Entry)) {
        let mut runs = self.lock();
        if let Some(entry) = runs.iter_mut().find(|entry| entry.run.run_id == run_id) {
            change(entry);
        }
    }
}

/// Measures each model in turn, one failing without stopping the others.
pub(super) async fn run_all(
    state: Arc<DaemonState>,
    run_id: String,
    models: Vec<String>,
    cold: bool,
) {
    let bench = state.bench();
    #[cfg(any(test, feature = "testing"))]
    {
        if bench.panic_next.swap(false, Ordering::SeqCst) {
            panic!("injected benchmark panic");
        }
    }
    for id in &models {
        bench.update(&state, &run_id, |run| {
            run.current = Some(id.clone());
            run.step = Some("starting".into());
        });
        let result = match measure_model(&state, &run_id, id, cold).await {
            Ok(result) => result,
            Err(error) => {
                tracing::warn!(model = %id, %error, "local model benchmark failed");
                failed_result(&state, &run_id, id, error)
            }
        };
        if !bench.finish_model(&state, &run_id, result) {
            // Cancelled meanwhile: nothing more is saved or measured.
            return;
        }
    }
    bench.update_entry(&run_id, |entry| {
        if entry.run.state != "running" {
            return;
        }
        let failed = entry
            .run
            .results
            .iter()
            .filter(|result| result.error.is_some())
            .count();
        entry.abort = None;
        entry.run.current = None;
        entry.run.step = None;
        if failed == entry.run.results.len() {
            entry.run.state = "failed".into();
            entry.run.message = Some("No model could be measured.".into());
        } else {
            entry.run.state = "done".into();
            if failed > 0 {
                entry.run.message = Some(format!(
                    "{failed} of {} models could not be measured.",
                    entry.run.results.len()
                ));
            }
        }
        state.announce(MODEL_BENCH_PROGRESS, entry.run.clone());
    });
}

impl Bench {
    /// Records a model's result in its run and, when it measured something, saves it. Both
    /// happen under the lock that cancelling takes, so a result is never saved after the run was
    /// cancelled. False when the run is no longer running.
    pub(super) fn finish_model(
        &self,
        state: &DaemonState,
        run_id: &str,
        result: BenchResult,
    ) -> bool {
        let run = {
            let mut runs = self.lock();
            let Some(entry) = runs
                .iter_mut()
                .find(|entry| entry.run.run_id == run_id && entry.run.state == "running")
            else {
                return false;
            };
            if result.error.is_none()
                && let Err(error) = save(state, &result)
            {
                tracing::warn!(%error, "benchmark result could not be saved");
            }
            entry.run.results.push(result);
            entry.run.models_done += 1;
            entry.run.clone()
        };
        state.announce(MODEL_BENCH_PROGRESS, run);
        true
    }
}

pub(super) fn failed_result(
    state: &DaemonState,
    run_id: &str,
    model: &str,
    error: String,
) -> BenchResult {
    let (fingerprint, hardware) = current_fingerprints(state, "llamacpp");
    BenchResult {
        model_id: model.to_string(),
        run_id: run_id.to_string(),
        date: now(),
        hardware_fingerprint: fingerprint,
        hardware,
        runtime: String::new(),
        placement: String::new(),
        machine: state.load_view().level().label().into(),
        load_s: None,
        ttft_ms: None,
        prompt_tok_s: None,
        gen_tok_s: None,
        peak_ram_bytes: None,
        peak_vram_bytes: None,
        prompts: Vec::new(),
        error: Some(error),
    }
}

pub(super) fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
