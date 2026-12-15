//! Measuring one model from the real stream.

use imperium_api::LocalLease;
use imperium_local::residency::Move;
use imperium_local::supervisor::LoadedStatus;
use tokio::sync::broadcast::Receiver;

use super::memory::Peak;
use super::*;

pub(super) fn wait_text(wait: Option<LocalWait>, level: Load) -> &'static str {
    // A background call gives way to the user while the machine is saturated, which the runtime
    // reports as waiting for a slot: the machine is the reason worth giving.
    if level == Load::Saturated && matches!(wait, None | Some(LocalWait::Slot)) {
        return "waiting while the machine is saturated";
    }
    match wait {
        Some(LocalWait::Loading) => "loading the model",
        Some(LocalWait::GrowingPool) => "waiting for the model to restart with more memory",
        Some(LocalWait::KvRoom) => "waiting for room in the model's memory",
        Some(LocalWait::Slot) => "waiting for a free slot",
        Some(LocalWait::OtherModel) => "waiting for another model",
        Some(LocalWait::MakingRoom) => "waiting for memory to be freed",
        Some(LocalWait::SavingContext | LocalWait::RestoringContext) => "moving an agent's context",
        None => "starting the model",
    }
}

/// Measures one model: loads it through the residency path as a background call, sends the
/// usable prompts and returns what the stream showed, with the memory peak of the whole run.
pub(super) async fn measure_model(
    state: &Arc<DaemonState>,
    run_id: &str,
    id: &str,
    cold: bool,
) -> Result<BenchResult, String> {
    let local = state.local_runtime().ok_or("no local models are set up")?;
    let supervisor = Arc::clone(&local.supervisor);
    let row = state
        .local_models()
        .models
        .into_iter()
        .find(|row| row.id == id)
        .ok_or_else(|| format!("{id} is no longer in the model folders"))?;
    // Reading starts before anything loads, so the load's own memory is in the peak.
    let memory = MemoryWatch::start(Arc::clone(&supervisor), id.to_string());

    unload_idle_for_cold_start(state, &supervisor, run_id, id, cold).await;
    let loaded_before = supervisor
        .loaded()
        .iter()
        .any(|loaded| loaded.model_id == id);

    let usable = usable_prompts(supervisor.planned_context(id));
    if usable.is_empty() {
        return Err("the model's context is too small for any benchmark prompt".into());
    }
    let reserve = usable
        .iter()
        .map(|prompt| prompt.estimate())
        .max()
        .unwrap_or(64);

    let mut moves = supervisor.moves();
    let caller = holder("bench", run_id);
    let request = LocalRequest {
        priority: Priority::Background,
        prompt_tokens: Some(reserve),
        uncapped: false,
    };
    let lease = acquire_lease(state, &supervisor, run_id, id, &caller, request).await?;
    // The machine as the model's turn began (the worse of this and the level after the last
    // prompt is stored, since a busy machine spoils the numbers).
    let mut level = state.load_view().level();

    // The load the call made, from the runtime's own record of it; a model that was loaded
    // before the call had nothing timed.
    let load_s = seconds_loading(&mut moves, id).filter(|_| !loaded_before);
    let status = supervisor
        .loaded()
        .into_iter()
        .find(|loaded| loaded.model_id == id);
    let placement = placement(status.as_ref());

    let first_limit = match supervisor.launch(id).max_wait_s {
        0 => DEFAULT_FIRST_TOKEN_LIMIT,
        seconds => Duration::from_secs(seconds),
    };
    let measured =
        measure_prompts(state, run_id, id, &row.runtime, &lease, usable, first_limit).await?;
    level = level.max(state.load_view().level());
    drop(lease);
    let peak = memory.finish();
    if measured.is_empty() {
        return Err("no prompt was measured".into());
    }
    calibrate_memory(&supervisor, id, &peak);
    let (ttft_ms, prompt_tok_s, gen_tok_s) = summarise(&measured);
    let (fingerprint, hardware) = current_fingerprints(state, &row.runtime);
    Ok(BenchResult {
        model_id: id.to_string(),
        run_id: run_id.to_string(),
        date: now(),
        hardware_fingerprint: fingerprint,
        hardware,
        runtime: row.runtime,
        placement: placement.into(),
        machine: level.label().into(),
        load_s,
        ttft_ms,
        prompt_tok_s,
        gen_tok_s,
        peak_ram_bytes: peak.ram,
        peak_vram_bytes: peak.vram,
        prompts: measured,
        error: None,
    })
}

/// A cold start is wanted to time the load: a model that has sat idle past the interactive
/// hold is unloaded first, by the residency controller, which also refuses while anything
/// uses it. A model used more recently, or any model while the machine is saturated, is
/// left loaded and its load is not timed.
async fn unload_idle_for_cold_start(
    state: &Arc<DaemonState>,
    supervisor: &Supervisor,
    run_id: &str,
    id: &str,
    cold: bool,
) {
    let hold = Duration::from_secs(state.settings().load.interactive_hold_min * 60);
    let idle_long_enough = supervisor
        .loaded()
        .iter()
        .find(|loaded| loaded.model_id == id)
        .is_some_and(|loaded| loaded.idle_for.is_some_and(|idle| idle > hold));
    if cold && idle_long_enough && state.load_view().level() != Load::Saturated {
        state.bench().update(state, run_id, |run| {
            run.step = Some("unloading the idle model to time its load".into());
        });
        let _ = state.unload_local_model(id).await;
    }
}

/// The prompts a model's planned context can hold, a prompt and its reply twice over; all of
/// them while no context is planned.
pub(super) fn usable_prompts(context: Option<u64>) -> Vec<&'static Prompt> {
    PROMPTS
        .iter()
        .filter(|prompt| {
            context.is_none_or(|context| {
                u64::from(prompt.estimate() + prompt.max_tokens) * 2 <= context
            })
        })
        .collect()
}

/// Waits for the call's lease on the model, telling the run what it waits for while it does.
async fn acquire_lease(
    state: &Arc<DaemonState>,
    supervisor: &Supervisor,
    run_id: &str,
    id: &str,
    caller: &str,
    request: LocalRequest,
) -> Result<LocalLease, String> {
    let acquiring = supervisor.acquire_with(id, caller, request);
    tokio::pin!(acquiring);
    loop {
        tokio::select! {
            acquired = &mut acquiring => break acquired.map_err(|error| {
                format!("could not load {id}: {error}")
            }),
            () = tokio::time::sleep(STEP_INTERVAL) => {
                let text = wait_text(supervisor.wait_reason(caller), state.load_view().level());
                state.bench().update(state, run_id, |run| {
                    if run.step.as_deref() != Some(text) {
                        run.step = Some(text.into());
                    }
                });
            }
        }
    }
}

/// The seconds the successful loads of `id` took among the moves received so far; `None` when
/// there were none.
pub(super) fn seconds_loading(moves: &mut Receiver<Move>, id: &str) -> Option<f64> {
    let mut load_s = None;
    loop {
        match moves.try_recv() {
            Ok(done) => {
                if done.ok && matches!(&done.action, Action::Load { model } if model == id) {
                    load_s = Some(load_s.unwrap_or(0.0) + done.seconds);
                }
            }
            Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
    load_s
}

/// Where the model's layers are: all on the GPU, some of them, or none.
pub(super) fn placement(status: Option<&LoadedStatus>) -> &'static str {
    match status {
        Some(loaded) if loaded.all_layers_on_gpu => "gpu",
        Some(loaded) if loaded.gpu_layers > 0 => "partial",
        _ => "cpu",
    }
}

/// Sends each prompt through the lease and measures its stream, telling the run which prompt
/// it is on.
async fn measure_prompts(
    state: &Arc<DaemonState>,
    run_id: &str,
    id: &str,
    runtime: &str,
    lease: &LocalLease,
    usable: Vec<&Prompt>,
    first_limit: Duration,
) -> Result<Vec<BenchPrompt>, String> {
    let http = reqwest::Client::new();
    let url = format!("{}/chat/completions", lease.base_url.trim_end_matches('/'));
    let mut measured = Vec::new();
    let count = usable.len();
    for (index, prompt) in usable.into_iter().enumerate() {
        state.bench().update(state, run_id, |run| {
            run.step = Some(format!("prompt {} of {count} ({})", index + 1, prompt.name));
        });
        let body = request_body(id, runtime, prompt, lease);
        let streamed = stream_once(&http, &url, &body, first_limit, IDLE_LIMIT)
            .await
            .map_err(|error| format!("the {} prompt failed: {error}", prompt.name))?;
        measured.push(prompt_result(prompt, &streamed));
    }
    Ok(measured)
}

/// The chat request for one prompt: a fixed seed and no sampling, so runs compare.
pub(super) fn request_body(id: &str, runtime: &str, prompt: &Prompt, lease: &LocalLease) -> Value {
    let mut body = json!({
        "model": id,
        "messages": [{"role": "user", "content": prompt.text()}],
        "max_tokens": lease
            .max_tokens
            .map_or(prompt.max_tokens, |cap| cap.min(prompt.max_tokens)),
        "temperature": 0,
        "seed": 1,
        "stream": true,
        "stream_options": {"include_usage": true},
        "cache_prompt": false,
    });
    if runtime == "llamacpp" {
        if let Some(slot) = lease.slot {
            body["id_slot"] = json!(slot);
        }
        // A thinking model answers at once, so the numbers are of the same kind for all.
        body["chat_template_kwargs"] = json!({"enable_thinking": false});
    }
    body
}

/// Only a run that answered its prompts refines the planner's memory estimate for this model on
/// this machine.
fn calibrate_memory(supervisor: &Supervisor, id: &str, peak: &Peak) {
    if let Some(factor) = supervisor.record_measured_memory(id, peak.ram, peak.vram) {
        tracing::info!(
            model = id,
            factor_permille = factor,
            "memory estimate calibrated"
        );
    }
}

/// One prompt's numbers from its stream. Without a usage report the prompt's size is only an
/// estimate, so no prompt speed is claimed for it; the streamed chunks stand in for the reply
/// tokens, which llama.cpp sends one at a time.
pub(super) fn prompt_result(prompt: &Prompt, streamed: &Streamed) -> BenchPrompt {
    let prompt_tokens = streamed.prompt_tokens.unwrap_or_else(|| prompt.estimate());
    let completion_tokens = streamed.completion_tokens.unwrap_or(streamed.chunks);
    BenchPrompt {
        name: prompt.name.into(),
        prompt_tokens,
        completion_tokens,
        ttft_ms: streamed.ttft.as_secs_f64() * 1000.0,
        prompt_tok_s: streamed
            .prompt_tokens
            .and_then(|tokens| rate(u64::from(tokens), streamed.ttft)),
        gen_tok_s: rate(
            u64::from(completion_tokens.saturating_sub(1)),
            streamed.generating,
        ),
        prompt_tokens_estimated: streamed.prompt_tokens.is_none(),
    }
}

/// What one streamed answer showed.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Streamed {
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    /// Chunks that carried text, which stands in for the token count when the server reports
    /// no usage (llama.cpp sends one token per chunk).
    pub chunks: u32,
    /// From sending the request to the first generated text.
    pub ttft: Duration,
    /// From the first generated text to the last.
    pub generating: Duration,
}

/// Sends one streamed chat completion and times it: the time to the first text, and the time
/// from the first text to the last. `first_limit` bounds the wait for the first text, `idle`
/// the gap between later chunks.
pub(crate) async fn stream_once(
    http: &reqwest::Client,
    url: &str,
    body: &Value,
    first_limit: Duration,
    idle: Duration,
) -> Result<Streamed, String> {
    let sent = Instant::now();
    let response = tokio::time::timeout(first_limit, http.post(url).json(body).send())
        .await
        .map_err(|_| format!("no answer within {} s", first_limit.as_secs()))?
        .map_err(|error| error.without_url().to_string())?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        let detail: String = text.chars().take(300).collect();
        return Err(format!("the server answered {status}: {detail}"));
    }
    let mut chunks = Box::pin(response.bytes_stream());
    let mut lines = DataLines::default();
    let mut streamed = Streamed::default();
    let mut first: Option<Instant> = None;
    let mut last: Option<Instant> = None;
    'read: loop {
        let limit = if first.is_none() {
            first_limit.saturating_sub(sent.elapsed())
        } else {
            idle
        };
        let chunk = match tokio::time::timeout(limit, chunks.next()).await {
            Err(_) => return Err("the model stopped answering".into()),
            Ok(None) => break,
            Ok(Some(Err(error))) => return Err(error.without_url().to_string()),
            Ok(Some(Ok(chunk))) => chunk,
        };
        let arrived = Instant::now();
        for payload in lines.push(&chunk) {
            if payload == "[DONE]" {
                break 'read;
            }
            let Ok(value) = serde_json::from_str::<Value>(&payload) else {
                continue;
            };
            if let Some(tokens) = value["usage"]["prompt_tokens"].as_u64() {
                streamed.prompt_tokens = u32::try_from(tokens).ok();
            }
            if let Some(tokens) = value["usage"]["completion_tokens"].as_u64() {
                streamed.completion_tokens = u32::try_from(tokens).ok();
            }
            let wrote = value["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|choice| {
                    ["content", "reasoning_content", "reasoning"]
                        .iter()
                        .any(|key| {
                            choice["delta"][key]
                                .as_str()
                                .is_some_and(|text| !text.is_empty())
                        })
                });
            if wrote {
                streamed.chunks += 1;
                first.get_or_insert(arrived);
                last = Some(arrived);
            }
        }
    }
    let (Some(first), Some(last)) = (first, last) else {
        return Err("the model produced no text".into());
    };
    streamed.ttft = first.duration_since(sent);
    streamed.generating = last.duration_since(first);
    Ok(streamed)
}

/// `count` per second over `time`, when both are positive.
pub(super) fn rate(count: u64, time: Duration) -> Option<f64> {
    (count > 0 && !time.is_zero()).then(|| count as f64 / time.as_secs_f64())
}

/// The summary of a model's prompts: median time to first token; prompt tokens over the time
/// spent before the first token; generated tokens (after the first) over the time spent
/// generating them.
pub(crate) fn summarise(prompts: &[BenchPrompt]) -> (Option<f64>, Option<f64>, Option<f64>) {
    let mut ttfts: Vec<f64> = prompts.iter().map(|prompt| prompt.ttft_ms).collect();
    ttfts.sort_by(f64::total_cmp);
    let median = match ttfts.len() {
        0 => None,
        n if n % 2 == 1 => Some(ttfts[n / 2]),
        n => Some((ttfts[n / 2 - 1] + ttfts[n / 2]) / 2.0),
    };
    // Prompts whose server reported no usage have only an estimated size: left out.
    let counted = || prompts.iter().filter(|p| p.prompt_tok_s.is_some());
    let prompt_tokens: f64 = counted().map(|p| f64::from(p.prompt_tokens)).sum();
    let prompt_seconds: f64 = counted().map(|p| p.ttft_ms / 1000.0).sum();
    let (mut generated, mut generating) = (0.0, 0.0);
    for prompt in prompts {
        if let Some(speed) = prompt.gen_tok_s.filter(|speed| *speed > 0.0) {
            let tokens = f64::from(prompt.completion_tokens.saturating_sub(1));
            generated += tokens;
            generating += tokens / speed;
        }
    }
    (
        median,
        (prompt_seconds > 0.0 && prompt_tokens > 0.0).then_some(prompt_tokens / prompt_seconds),
        (generating > 0.0).then_some(generated / generating),
    )
}
