//! Setting up models from the app without editing files: model folders (`models.add_folder`,
//! `models.remove_folder`), the default model (`models.use`), a test prompt (`models.test`),
//! and the llama.cpp runtime (`runtime.status`, `runtime.set_server`, `runtime.install`; the
//! update check, `runtime.update` and package-manager updates are in [`crate::llama_runtime`]).
//! Nothing downloads without the user's yes: `runtime.status` only lists what is on offer.
//!
//! Each change is written to the user's `config.toml` through the settings table (as
//! `config.set` does) and applied to the running daemon at once: the live settings take the new
//! value, the configuration layers kept for later model-settings saves are read again (so such a
//! save does not bring the old value back), and the model folders are scanned again.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use imperium_api::{LocalModels, LocalRequest};
use imperium_config::{SetError, Settings};
use imperium_local::hardware::{Hardware, probe};
use imperium_local::runtime::{
    AutoInstall, GITHUB_API, Resolved, build_number, fetch_approved, llama_cpp_ref, pack_for,
    pinned_build, ref_build, resolve, smoke_test, valid_ref,
};
use imperium_local::runtime_check::{
    self, find_existing, find_unverified, has_cuda_backend, home_dir,
};
use imperium_local::runtime_release::{Checked, SOURCE, plan, read_cache, update_packs};
use imperium_local::runtime_shared::{ELEVATE_WITH_HELPER, install_for_machine};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    LocalModelListResult, ModelAddEndpointParams, ModelAddEndpointResult, ModelFolderParams,
    ModelRescanResult, ModelTestParams, ModelTestResult, ModelUseParams, ModelUseResult,
    RUNTIME_INSTALL_PROGRESS, RuntimeDevice, RuntimeDownloadOffer, RuntimeInstallJob,
    RuntimeSetServerParams, RuntimeStatusResult,
};
use serde_json::{Value, json};

use crate::DaemonState;

/// The prompt `models.test` sends when given none.
const TEST_PROMPT: &str = "Say hello in one short sentence.";
/// Most tokens a test reply may use.
const TEST_MAX_TOKENS: u32 = 96;
/// How long a test may take, loading included.
const TEST_TIMEOUT: Duration = Duration::from_secs(300);
/// Install progress is announced at most this often.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

fn internal(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, message.into())
}

/// The message for something that sets local models up (a download, a runtime install or
/// update) while they are off.
pub(crate) fn local_off_message(what: &str) -> String {
    format!(
        "{what} is refused while local models are off (the default): turn them on first with `imperium config set models.local.enabled true` or in Settings → Local models"
    )
}

/// Refuses `what` while local models are off.
pub(crate) fn require_local_on(state: &DaemonState, what: &str) -> Result<(), ErrorObject> {
    if state.settings().models.local.enabled {
        Ok(())
    } else {
        Err(invalid(local_off_message(what)))
    }
}

/// Writes `key` to the user's config file and applies the setting to the running daemon with
/// `apply`, which copies the new value from freshly loaded settings into the live ones.
fn save(
    state: &DaemonState,
    key: &str,
    value: &Value,
    apply: impl FnOnce(&mut Settings, &Settings),
) -> Result<(), ErrorObject> {
    refuse_disabled_default(state, key, value)?;
    imperium_config::set_user_setting(state.paths(), key, value, std::env::vars())
        .map_err(set_error)?;
    tracing::info!(%key, "the app changed a setting in the user config");
    apply_saved(state, apply)
}

/// Refuses writing a model that is switched off to `models.default` (by spec or table id).
pub(crate) fn refuse_disabled_default(
    state: &DaemonState,
    key: &str,
    value: &Value,
) -> Result<(), ErrorObject> {
    let (true, Some(named)) = (key == "models.default", value.as_str()) else {
        return Ok(());
    };
    let settings = state.settings();
    let spec = settings.models.spec_of(named);
    if settings.models.is_disabled(spec) {
        let why = if settings.models.local_off_for(spec) {
            "local models are off; turn them on (models.local.enabled, or Settings → Local models)"
        } else {
            "turn it on in Settings → Models"
        };
        return Err(invalid(format!(
            "{spec} is turned off; {why} before making it the default"
        )));
    }
    Ok(())
}

fn set_error(error: SetError) -> ErrorObject {
    match error {
        SetError::Write { .. } => internal(error.to_string()),
        _ => invalid(error.to_string()),
    }
}

/// Reads the configuration again after the user file changed and applies part of it to the
/// running daemon with `apply`.
pub(crate) fn apply_saved(
    state: &DaemonState,
    apply: impl FnOnce(&mut Settings, &Settings),
) -> Result<(), ErrorObject> {
    let config = imperium_config::load(state.paths(), None, std::env::vars())
        .map_err(|error| internal(error.to_string()))?;
    let fresh = config
        .settings()
        .map_err(|error| internal(error.to_string()))?;
    let _saving = state
        .config_saves
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    state.remember_config(&config);
    let mut next = (*state.settings()).clone();
    apply(&mut next, &fresh);
    state.replace_settings(next);
    Ok(())
}

/// Folders compare without trailing separators, and without regard to case on Windows.
fn same_folder(a: &Path, b: &Path) -> bool {
    let key = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        let text = text.trim_end_matches('/').to_string();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    key(a) == key(b)
}

fn folder_list(folders: &[PathBuf]) -> Value {
    Value::Array(
        folders
            .iter()
            .map(|folder| Value::String(folder.display().to_string()))
            .collect(),
    )
}

/// Scans the model folders again (starting the local runtime when this is the first folder)
/// and returns the listing.
async fn rescan(state: Arc<DaemonState>) -> Result<LocalModelListResult, ErrorObject> {
    let scanning = Arc::clone(&state);
    tokio::task::spawn_blocking(move || scanning.rescan_local_models())
        .await
        .map_err(|error| internal(format!("the rescan failed: {error}")))?;
    Ok(state.local_models())
}

/// `models.rescan`: scans the model folders again and reports what was found. It lists models
/// whatever `models.local.enabled` says and turns nothing on.
pub(crate) async fn rescan_models(
    state: Arc<DaemonState>,
) -> Result<ModelRescanResult, ErrorObject> {
    let before: std::collections::BTreeSet<String> = state
        .local_models()
        .models
        .into_iter()
        .map(|row| row.id)
        .collect();
    let listing = rescan(state).await?;
    let after: std::collections::BTreeSet<String> =
        listing.models.iter().map(|row| row.id.clone()).collect();
    Ok(ModelRescanResult {
        found: u32::try_from(after.len()).unwrap_or(u32::MAX),
        added: after.difference(&before).cloned().collect(),
        removed: before.difference(&after).cloned().collect(),
        listing,
    })
}

/// `models.add_folder`.
pub(crate) async fn add_folder(
    state: Arc<DaemonState>,
    params: ModelFolderParams,
) -> Result<LocalModelListResult, ErrorObject> {
    let folder = PathBuf::from(params.path.trim());
    if !folder.is_absolute() {
        return Err(invalid(format!(
            "{} is not an absolute path; choose a folder with the folder picker",
            folder.display()
        )));
    }
    if !folder.is_dir() {
        return Err(invalid(format!(
            "{} is not a folder on this machine",
            folder.display()
        )));
    }
    let mut folders = state.settings().models.folders.clone();
    if !folders.iter().any(|known| same_folder(known, &folder)) {
        folders.push(folder);
        save(
            &state,
            "models.folders",
            &folder_list(&folders),
            |next, fresh| {
                next.models.folders.clone_from(&fresh.models.folders);
                // Folders are local setup: with the switch unset, it follows them.
                next.models.local.enabled = fresh.models.local.enabled;
            },
        )?;
    }
    rescan(state).await
}

/// `models.remove_folder`.
pub(crate) async fn remove_folder(
    state: Arc<DaemonState>,
    params: ModelFolderParams,
) -> Result<LocalModelListResult, ErrorObject> {
    let folder = PathBuf::from(params.path.trim());
    let current = state.settings().models.folders.clone();
    let kept: Vec<PathBuf> = current
        .iter()
        .filter(|known| !same_folder(known, &folder))
        .cloned()
        .collect();
    if kept.len() == current.len() {
        return Err(invalid(format!(
            "{} is not one of your model folders (models.folders)",
            folder.display()
        )));
    }
    save(
        &state,
        "models.folders",
        &folder_list(&kept),
        |next, fresh| {
            next.models.folders.clone_from(&fresh.models.folders);
            next.models.local.enabled = fresh.models.local.enabled;
        },
    )?;
    rescan(state).await
}

/// The spec a model is used by: a spec as given, a model-table id's spec, or a local model's
/// `<runtime>:<id>`.
fn spec_of(state: &DaemonState, model: &str) -> Result<String, ErrorObject> {
    let model = model.trim();
    if model.is_empty() {
        return Err(invalid("name a model"));
    }
    let settings = state.settings();
    if let Some(row) = settings.models.catalog.iter().find(|row| row.id == model) {
        return Ok(row.spec.clone());
    }
    let local = state.local_models();
    if let Some(row) = local.models.iter().find(|row| row.id == model) {
        return Ok(format!("{}:{}", row.runtime, row.id));
    }
    let Some((endpoint, name)) = model.split_once(':') else {
        return Err(invalid(format!(
            "no local model or model-table row is called {model:?}; see models.local"
        )));
    };
    match endpoint {
        imperium_config::LLAMACPP_ENDPOINT | "vllm" => {
            if !local.models.iter().any(|row| row.id == name) {
                return Err(invalid(format!(
                    "no local model {name:?} in the model folders"
                )));
            }
        }
        _ if !settings.endpoints.contains_key(endpoint) => {
            return Err(invalid(format!(
                "endpoint {endpoint:?} is not configured under [endpoints]"
            )));
        }
        _ => {}
    }
    Ok(model.to_string())
}

/// `models.use`.
pub(crate) fn use_model(
    state: &DaemonState,
    params: ModelUseParams,
) -> Result<ModelUseResult, ErrorObject> {
    let spec = spec_of(state, &params.model)?;
    let settings = state.settings();
    if settings.models.is_disabled(&spec) {
        let why = if settings.models.local_off_for(&spec) {
            "local models are off; turn them on (models.local.enabled, or Settings → Local models)"
        } else {
            "turn it on in Settings → Models"
        };
        return Err(invalid(format!(
            "{spec} is turned off; {why} before making it the default"
        )));
    }
    save(
        state,
        "models.default",
        &Value::String(spec.clone()),
        |next, fresh| {
            next.models.default.clone_from(&fresh.models.default);
        },
    )?;
    Ok(ModelUseResult { default: spec })
}

/// `models.add_endpoint`: saves `[endpoints.<id>]` (its API key to the keychain), and makes
/// `<id>:<model>` the default when asked.
pub(crate) fn add_endpoint(
    state: &DaemonState,
    params: ModelAddEndpointParams,
) -> Result<ModelAddEndpointResult, ErrorObject> {
    let id = params.id.trim().to_ascii_lowercase();
    if !imperium_config::valid_endpoint_id(&id) {
        return Err(invalid(
            "an endpoint name is 1-40 lowercase letters, digits, '_' or '-' (not llamacpp or vllm)",
        ));
    }
    let secret = match params.api_key.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(key) => {
            let name: imperium_config::SecretName = format!("{id}-api-key")
                .parse()
                .map_err(|error: imperium_config::SecretError| invalid(error.to_string()))?;
            state.secrets().store(&name, key).map_err(|error| {
                crate::rpc::errors::secret_failure(&error, "could not store the API key")
            })?;
            Some(name)
        }
    };
    imperium_config::save_endpoint(
        state.paths(),
        &id,
        &params.base_url,
        secret.as_ref(),
        std::env::vars(),
    )
    .map_err(set_error)?;
    tracing::info!(endpoint = %id, "the app added an endpoint to the user config");
    apply_saved(state, |next, fresh| {
        next.endpoints.clone_from(&fresh.endpoints);
    })?;
    let model = params.model.as_deref().map(str::trim).unwrap_or_default();
    let default = if params.make_default && !model.is_empty() {
        Some(
            use_model(
                state,
                ModelUseParams {
                    model: format!("{id}:{model}"),
                },
            )?
            .default,
        )
    } else {
        None
    };
    Ok(ModelAddEndpointResult { id, default })
}

/// What a chat completion said: the reply, completion tokens, and the server's own speed.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Answer {
    pub reply: String,
    pub completion_tokens: u32,
    pub tokens_per_s: Option<f64>,
}

/// Reads an OpenAI-compatible chat completion; a reasoning model's thinking stands in for an
/// empty reply. llama.cpp adds `timings.predicted_per_second`.
pub(crate) fn read_answer(body: &Value) -> Answer {
    let message = &body["choices"][0]["message"];
    let content = message["content"].as_str().unwrap_or_default().trim();
    let reply = if content.is_empty() {
        message["reasoning_content"]
            .as_str()
            .map(|thinking| format!("(thinking) {}", thinking.trim()))
            .unwrap_or_default()
    } else {
        content.to_string()
    };
    Answer {
        reply,
        completion_tokens: body["usage"]["completion_tokens"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or_default(),
        tokens_per_s: body["timings"]["predicted_per_second"]
            .as_f64()
            .filter(|rate| rate.is_finite() && *rate > 0.0),
    }
}

/// `models.test`.
pub(crate) async fn test_model(
    state: Arc<DaemonState>,
    params: ModelTestParams,
) -> Result<ModelTestResult, ErrorObject> {
    let spec = spec_of(&state, &params.model)?;
    // A test loads the model: with local models off nothing local starts, not even for a test.
    if state.settings().models.local_off_for(&spec) {
        return Err(invalid(format!(
            "{spec} is a local model and local models are off; turn them on first (models.local.enabled, or Settings → Local models)"
        )));
    }
    let resolved = state
        .resolve_model(Some(&spec))
        .map_err(|error| invalid(error.to_string()))?;
    let prompt = params
        .prompt
        .filter(|prompt| !prompt.trim().is_empty())
        .unwrap_or_else(|| TEST_PROMPT.to_string());
    if resolved.kind == imperium_config::IMPERIUM_KIND {
        // A test call would bypass the client that numbers and settles its calls, and it is a
        // charged call: an Imperium Cloud model is tried by using it.
        return Ok(ModelTestResult {
            model: spec,
            ok: false,
            reply: String::new(),
            message: Some(
                "Imperium Cloud models are not test-called here, since every call is charged; start a session on the model instead"
                    .into(),
            ),
            load_seconds: 0.0,
            seconds: 0.0,
            completion_tokens: 0,
            tokens_per_s: None,
        });
    }
    let mut result = ModelTestResult {
        model: spec.clone(),
        ok: false,
        reply: String::new(),
        message: None,
        load_seconds: 0.0,
        seconds: 0.0,
        completion_tokens: 0,
        tokens_per_s: None,
    };
    let started = Instant::now();
    let mut body = json!({
        "model": resolved.model,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": TEST_MAX_TOKENS,
        "stream": false,
    });
    let mut lease = None;
    let (base_url, api_key) = if resolved.local {
        let Some(local) = state.local_runtime() else {
            result.message = Some("no local models are set up; add a model folder first".into());
            return Ok(result);
        };
        let supervisor = Arc::clone(&local.supervisor);
        let request = LocalRequest {
            prompt_tokens: Some(64),
            ..LocalRequest::default()
        };
        let acquired = tokio::time::timeout(
            TEST_TIMEOUT,
            supervisor.acquire_with(&resolved.model, "models.test", request),
        )
        .await;
        let held = match acquired {
            Err(_) => {
                result.message = Some(format!(
                    "the model did not load within {} s",
                    TEST_TIMEOUT.as_secs()
                ));
                return Ok(result);
            }
            Ok(Err(error)) => {
                result.message = Some(format!("the model could not be loaded: {error}"));
                return Ok(result);
            }
            Ok(Ok(held)) => held,
        };
        if let Some(cap) = held.max_tokens {
            body["max_tokens"] = json!(cap.clamp(1, TEST_MAX_TOKENS));
        }
        if resolved.kind == "llamacpp" {
            if let Some(slot) = held.slot {
                body["id_slot"] = json!(slot);
            }
            // A thinking model answers at once instead of spending the test's tokens on
            // reasoning (templates without the switch ignore it).
            body["chat_template_kwargs"] = json!({"enable_thinking": false});
        }
        let base = held.base_url.clone();
        lease = Some((supervisor, held));
        (base, None)
    } else {
        (
            resolved.endpoint.base_url.clone(),
            resolved.endpoint.api_key.clone(),
        )
    };
    result.load_seconds = started.elapsed().as_secs_f64();
    let sent = Instant::now();
    let http = reqwest::Client::new();
    let mut request = http
        .post(format!(
            "{}/chat/completions",
            base_url.trim_end_matches('/')
        ))
        .json(&body)
        .timeout(TEST_TIMEOUT);
    if let Some(key) = api_key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await;
    result.seconds = sent.elapsed().as_secs_f64();
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            result.message = Some(format!("the request failed: {error}"));
            return Ok(result);
        }
    };
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail: String = text.chars().take(300).collect();
        result.message = Some(format!("the server answered {status}: {detail}"));
        return Ok(result);
    }
    let answer = match serde_json::from_str::<Value>(&text) {
        Ok(body) => read_answer(&body),
        Err(error) => {
            result.message = Some(format!("the reply was not JSON: {error}"));
            return Ok(result);
        }
    };
    result.tokens_per_s = answer.tokens_per_s.or_else(|| {
        (answer.completion_tokens > 0 && result.seconds > 0.0)
            .then(|| f64::from(answer.completion_tokens) / result.seconds)
    });
    if let Some((supervisor, held)) = lease {
        supervisor.record_throughput(
            &resolved.model,
            u64::from(answer.completion_tokens),
            sent.elapsed(),
        );
        drop(held);
    }
    result.ok = !answer.reply.is_empty();
    if !result.ok {
        result.message = Some("the model answered with an empty reply".into());
    }
    result.reply = answer.reply;
    result.completion_tokens = answer.completion_tokens;
    Ok(result)
}

/// The hardware the local runtime planned against, or a fresh probe when it is not running.
pub(crate) async fn hardware(state: &DaemonState) -> Hardware {
    if let Some(local) = state.local_runtime() {
        return local.hardware().clone();
    }
    let settings = state.settings().hardware.clone();
    tokio::task::spawn_blocking(move || probe(&settings))
        .await
        .unwrap_or_else(|_| probe(&imperium_config::HardwareSettings::default()))
}

/// `runtime.status`.
pub(crate) async fn runtime_status(state: Arc<DaemonState>) -> RuntimeStatusResult {
    let settings = state.settings();
    let llamacpp = &settings.runtime.llamacpp;
    let hardware = hardware(&state).await;
    let suggested = pack_for(&llamacpp.backend, &hardware);
    let home = home_dir();
    let resolved = resolve(llamacpp, &state.runtime_roots(), &hardware, home.as_deref()).await;
    // A runtime installed or found since the local runtime chose its server is used from now
    // on, such as one `imperium runtime install` put in place.
    if let Some(local) = state.local_runtime()
        && local.server() != (resolved.label(), resolved.server.clone())
    {
        local.set_server(resolved.label(), resolved.server.clone());
    }
    let server = resolved.server.clone();
    let check = match resolved.check.clone() {
        Some(check) => check,
        None => {
            let outcome = runtime_check::probe(&server).await;
            runtime_check::explain(
                &server,
                &outcome,
                &hardware,
                has_cuda_backend(&server),
                &suggested,
            )
        }
    };
    let flags_ok = if resolved.source == "custom" && check.runs {
        runtime_check::missing_flags(&server)
            .await
            .is_none_or(|missing| missing.is_empty())
    } else {
        true
    };
    let (kind, _, update) =
        crate::llama_runtime::offer(&state, &resolved, check.version.as_deref(), flags_ok);
    let device_ids: Vec<(String, bool)> = check
        .devices
        .iter()
        .map(|device| (device.id.clone(), device.is_gpu()))
        .collect();
    let backend = crate::llama_runtime::backend_label(&resolved, &device_ids);
    let build = build_number(check.version.as_deref());
    // While local models are off nothing about the runtime is checked, offered or installed.
    let local_on = settings.models.local.enabled;
    let cached = if local_on {
        read_cache(state.data_dir())
    } else {
        None
    };
    let current = build.or_else(|| {
        state
            .runtime_roots()
            .installed_ref(&server)
            .as_deref()
            .and_then(ref_build)
    });
    let update_check = local_on.then(|| {
        crate::llama_runtime::describe(
            &state,
            &resolved,
            current,
            &hardware,
            cached.as_ref(),
            llamacpp.check_updates,
        )
    });
    let offers = if local_on {
        download_offers(&state, &resolved, &hardware, cached.as_ref())
    } else {
        Vec::new()
    };
    // Unverified downloads are listed last and only run once the user picks one.
    let candidates = find_existing(home.as_deref())
        .into_iter()
        .chain(find_unverified(home.as_deref()))
        .filter(|candidate| candidate != &server)
        .map(|candidate| candidate.display().to_string())
        .collect();
    RuntimeStatusResult {
        source: resolved.source.into(),
        pack: resolved.pack,
        suggested_pack: suggested,
        server_path: server.display().to_string(),
        installed: server.is_file(),
        runs: check.runs,
        version: check.version,
        devices: check
            .devices
            .iter()
            .map(|device| RuntimeDevice {
                id: device.id.clone(),
                description: device.description.clone(),
                gpu: device.is_gpu(),
            })
            .collect(),
        gpu_visible: check.gpu_visible,
        problem: check.problem,
        summary: check.summary,
        llama_cpp_ref: llama_cpp_ref().into(),
        candidates,
        install: state
            .runtime_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
        backend,
        auto_install: llamacpp.auto_install,
        build,
        pinned_build: pinned_build(),
        install_kind: kind.name().into(),
        update,
        update_job: state
            .runtime_update
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
        update_check,
        offers,
    }
}

/// The downloads on offer, none started: llama.cpp when local models are on and no usable
/// runtime is there (the size comes from the last check of the latest release, when there is
/// one), and vLLM when a vLLM model folder is listed and no vLLM is set up. Each waits for the
/// user's yes.
fn download_offers(
    state: &DaemonState,
    resolved: &Resolved,
    hardware: &Hardware,
    checked: Option<&Checked>,
) -> Vec<RuntimeDownloadOffer> {
    let mut offers = Vec::new();
    let packs = install_packs(state, hardware);
    let why = match crate::llama_runtime::decide(state, resolved, hardware) {
        AutoInstall::Keep => None,
        AutoInstall::Missing => Some("No llama.cpp runtime is installed.".to_string()),
        AutoInstall::CpuOnly => Some(
            "The llama-server found here runs on the CPU only, and this computer has a GPU."
                .to_string(),
        ),
        AutoInstall::Outdated => Some(format!(
            "Imperium's llama.cpp build is older than {}.",
            llama_cpp_ref()
        )),
    };
    if let Some(why) = why {
        let bytes = checked
            .and_then(|checked| plan(&checked.release, &packs, GITHUB_API).ok())
            .map(|planned| planned.bytes);
        offers.push(RuntimeDownloadOffer {
            runtime: "llamacpp".into(),
            source: SOURCE.into(),
            message: format!(
                "{why} Imperium can download llama.cpp's latest release for this computer ({}) \
                 from {SOURCE}, verified against its SHA-256 checksums, and use it. Nothing is \
                 downloaded until you approve it.",
                packs[0]
            ),
            bytes,
            command: "imperium runtime install".into(),
        });
    }
    offers.extend(vllm_offer(state));
    offers
}

/// vLLM is on offer when a Hugging Face model folder (`vllm:<id>`) is listed and neither a
/// `runtime.vllm.command` nor the managed environment is there. Setting it up is
/// `imperium runtime vllm setup`, which shows what it needs and asks first.
fn vllm_offer(state: &DaemonState) -> Option<RuntimeDownloadOffer> {
    if !state.settings().runtime.vllm.command.trim().is_empty()
        || imperium_local::vllm_env::managed(state.data_dir()).is_some()
    {
        return None;
    }
    let needed = state
        .local_models()
        .models
        .iter()
        .any(|row| row.runtime == "vllm");
    needed.then(|| RuntimeDownloadOffer {
        runtime: "vllm".into(),
        source: "pypi.org (vLLM, installed with uv) or Docker Hub".into(),
        message:
            "A model folder needs vLLM, which is not set up. Imperium can create its own vLLM \
                  environment (about 10 to 15 GiB, on Linux or WSL2 with an NVIDIA GPU); the \
                  command shows the requirements and asks before downloading anything. Nothing is \
                  downloaded until you approve it."
                .into(),
        bytes: None,
        command: if cfg!(windows) {
            "imperium runtime vllm setup --wsl".into()
        } else {
            "imperium runtime vllm setup".into()
        },
    })
}

/// Applies a setting `config.set` just saved, for the settings this module applies live
/// (`models.default`, `models.folders`, `runtime.llamacpp.custom_path`, `policy.personality`); others are left for
/// a restart. New folders are scanned in the background.
pub(crate) fn apply_setting(state: &DaemonState, key: &str) {
    let applied = match key {
        "models.default" => apply_saved(state, |next, fresh| {
            next.models.default.clone_from(&fresh.models.default);
        }),
        "models.folders" => apply_saved(state, |next, fresh| {
            next.models.folders.clone_from(&fresh.models.folders);
            next.models.local.enabled = fresh.models.local.enabled;
        }),
        // Routing, selection and the listings read it at once; models are not started or
        // stopped here (turning it off stops new use; a loaded model is unloaded when idle).
        "models.local.enabled" => apply_saved(state, |next, fresh| {
            next.models.local.enabled = fresh.models.local.enabled;
        }),
        // Read when a session starts, so new sessions use it at once.
        "policy.personality" => apply_saved(state, |next, fresh| {
            next.policy.clone_from(&fresh.policy);
        }),
        "runtime.llamacpp.custom_path" => apply_saved(state, |next, fresh| {
            next.runtime
                .llamacpp
                .custom_path
                .clone_from(&fresh.runtime.llamacpp.custom_path);
        })
        .map(|()| apply_server(state)),
        key if crate::openai::is_api_setting(key) => {
            apply_saved(state, |next, fresh| next.api.clone_from(&fresh.api))
                .map(|()| crate::openai::reconcile_later(state))
        }
        _ => return,
    };
    if let Err(error) = applied {
        tracing::warn!(%key, error = %error.message, "the saved setting could not be applied");
        return;
    }
    if key == "models.folders"
        && let Some(state) = state.this()
        && tokio::runtime::Handle::try_current().is_ok()
    {
        tokio::task::spawn_blocking(move || state.rescan_local_models());
    }
}

/// Points the running local runtime at the `llama-server` the live settings name.
pub(crate) fn apply_server(state: &DaemonState) {
    if let Some(local) = state.local_runtime() {
        local.use_server(state.paths(), &state.settings());
    }
}

/// `runtime.set_server`.
pub(crate) async fn set_server(
    state: Arc<DaemonState>,
    params: RuntimeSetServerParams,
) -> Result<RuntimeStatusResult, ErrorObject> {
    if let Some(build) = params.build.as_deref() {
        if params
            .path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty())
        {
            return Err(invalid(
                "name a llama-server path or an installed build, not both",
            ));
        }
        // A rollback (or going forward again) to a build already installed: nothing is
        // downloaded. The daemon switches `active.json` itself, after the caller was found to be
        // the user's own, and goes back to the installed runtime so that build is the one used.
        // Only the user's own builds switch here; the machine-wide install needs an
        // administrator and, while it is installed, is the one used unless the user prefers
        // their own builds (`runtime.llamacpp.prefer_user_build`).
        let roots = state.runtime_roots();
        if let Some(shared) = roots.readable_shared()
            && !imperium_local::runtime::installed_refs(shared).is_empty()
            && !state.settings().runtime.llamacpp.prefer_user_build
        {
            return Err(invalid(format!(
                "llama.cpp is installed machine-wide in {} and is the build used; switching \
                 builds changes only this user's own installs, so turn on \
                 runtime.llamacpp.prefer_user_build first, or install the build you want",
                imperium_local::runtime::releases_root(shared).display()
            )));
        }
        let data_dir = state.data_dir().to_path_buf();
        let build = build.to_string();
        tokio::task::spawn_blocking(move || imperium_local::runtime::use_build(&data_dir, &build))
            .await
            .map_err(|error| invalid(error.to_string()))?
            .map_err(invalid)?;
    }
    let value = match params.path.as_deref().map(str::trim) {
        None | Some("") => Value::Null,
        // Checked as `config.set` checks it (`imperium_config::check_llama_server`), when
        // `save` writes it.
        Some(path) => {
            let path = PathBuf::from(path);
            Value::String(path.display().to_string())
        }
    };
    save(
        &state,
        "runtime.llamacpp.custom_path",
        &value,
        |next, fresh| {
            next.runtime
                .llamacpp
                .custom_path
                .clone_from(&fresh.runtime.llamacpp.custom_path);
        },
    )?;
    apply_server(&state);
    Ok(runtime_status(state).await)
}

/// Points `runtime.llamacpp.custom_path` at `server`, a build an update installed beside the
/// user's own folder, and applies it to the running daemon.
pub(crate) fn use_custom_server(state: &DaemonState, server: &Path) -> Result<(), ErrorObject> {
    let value = Value::String(server.display().to_string());
    save(
        state,
        "runtime.llamacpp.custom_path",
        &value,
        |next, fresh| {
            next.runtime
                .llamacpp
                .custom_path
                .clone_from(&fresh.runtime.llamacpp.custom_path);
        },
    )?;
    apply_server(state);
    Ok(())
}

/// Starts a job in the install slot (`runtime.install` and `runtime.update` share it): the new
/// job, or the one already running.
pub(crate) fn begin_job(
    state: &DaemonState,
    pack: &str,
) -> Result<RuntimeInstallJob, RuntimeInstallJob> {
    let job = {
        let mut slot = state
            .runtime_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = slot.as_ref().filter(|job| job.state == "running") {
            return Err(running.clone());
        }
        let job = RuntimeInstallJob {
            pack: pack.to_string(),
            state: "running".into(),
            done_bytes: 0,
            total_bytes: 0,
            message: None,
        };
        *slot = Some(job.clone());
        job
    };
    state.announce(RUNTIME_INSTALL_PROGRESS, &job);
    Ok(job)
}

/// A progress callback for an installation: it announces the job's bytes at most every
/// [`PROGRESS_INTERVAL`].
pub(crate) fn job_progress(state: Arc<DaemonState>) -> impl Fn(&str, u64, u64) + Send + Sync {
    let last = std::sync::Mutex::new(
        Instant::now()
            .checked_sub(PROGRESS_INTERVAL)
            .unwrap_or_else(Instant::now),
    );
    move |installing: &str, done: u64, total: u64| {
        let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
        if last.elapsed() < PROGRESS_INTERVAL && done != 0 {
            return;
        }
        *last = Instant::now();
        update_install(&state, |job| {
            installing.clone_into(&mut job.pack);
            job.done_bytes = done;
            job.total_bytes = total;
        });
    }
}

/// Ends the running job: done with `message` (where the server is), or failed with the reason.
pub(crate) fn finish_job(state: &DaemonState, ok: bool, message: String) {
    update_install(state, |job| {
        job.state = if ok { "done" } else { "failed" }.into();
        if ok {
            job.done_bytes = job.total_bytes.max(job.done_bytes);
        }
        job.message = Some(message);
    });
}

fn update_install(state: &DaemonState, change: impl FnOnce(&mut RuntimeInstallJob)) {
    let job = {
        let mut slot = state
            .runtime_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(job) = slot.as_mut() else {
            return;
        };
        change(job);
        job.clone()
    };
    state.announce(RUNTIME_INSTALL_PROGRESS, job);
}

/// `runtime.install`: starts installing llama.cpp's build for this machine (or for
/// `runtime.llamacpp.backend`) from the GitHub release the user approved (`approved`, a tag),
/// falling back to the next build when one does not run here, unless an installation is
/// running. When the latest release is no longer the one approved, nothing is downloaded.
pub(crate) async fn install_runtime(
    state: Arc<DaemonState>,
    approved: String,
    pack: Option<String>,
    rollback: bool,
) -> Result<RuntimeInstallJob, ErrorObject> {
    require_local_on(&state, "installing the llama.cpp runtime")?;
    if !valid_ref(&approved) {
        return Err(invalid(
            "name the release you approved, such as b12900 (runtime.check_update shows it)",
        ));
    }
    // A build is a folder name under `<data>/runtimes`: only `[a-z0-9-]`, never a path.
    if let Some(pack) = &pack
        && !valid_pack(pack)
    {
        return Err(invalid(format!(
            "{pack} is not a llama.cpp build such as windows-x64-vulkan"
        )));
    }
    let hardware = hardware(&state).await;
    let packs = match pack {
        Some(pack) => vec![pack],
        None => install_packs(&state, &hardware),
    };
    let pack = packs[0].clone();
    let job = {
        let mut slot = state
            .runtime_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = slot.as_ref().filter(|job| job.state == "running") {
            return Ok(running.clone());
        }
        let job = RuntimeInstallJob {
            pack: pack.clone(),
            state: "running".into(),
            done_bytes: 0,
            total_bytes: 0,
            message: None,
        };
        *slot = Some(job.clone());
        job
    };
    state.announce(RUNTIME_INSTALL_PROGRESS, &job);
    let installing = Arc::clone(&state);
    tokio::spawn(async move {
        let state = installing;
        let last = std::sync::Mutex::new(
            Instant::now()
                .checked_sub(PROGRESS_INTERVAL)
                .unwrap_or_else(Instant::now),
        );
        let progress = |installing: &str, done: u64, total: u64| {
            let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
            if last.elapsed() < PROGRESS_INTERVAL && done != 0 {
                return;
            }
            *last = Instant::now();
            update_install(&state, |job| {
                installing.clone_into(&mut job.pack);
                job.done_bytes = done;
                job.total_bytes = total;
            });
        };
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        let result = match fetch_approved(&http, GITHUB_API, &approved).await {
            Ok(release) => {
                // Machine-wide after one administrator prompt, else for this user only; a
                // release older than the machine-wide build only when the user asked to roll
                // it back.
                install_for_machine(
                    &http,
                    &release,
                    &state.runtime_roots(),
                    &packs,
                    &smoke_test(&hardware, false),
                    &progress,
                    ELEVATE_WITH_HELPER,
                    rollback,
                )
                .await
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(placed) => {
                let installed = &placed.installed;
                tracing::info!(
                    pack = %installed.pack,
                    release = %installed.release,
                    server = %installed.server.display(),
                    machine_wide = placed.shared,
                    skipped = ?installed.skipped,
                    "llama.cpp runtime installed"
                );
                // New loads use it from now on (switched to where it was installed); the
                // build used before stays for rollback and no more than two are kept.
                apply_server(&state);
                update_install(&state, |job| {
                    job.state = "done".into();
                    job.pack.clone_from(&installed.pack);
                    job.done_bytes = job.total_bytes.max(job.done_bytes);
                    job.message = Some(format!("{}; {}", installed.server.display(), placed.note));
                });
            }
            Err(error) => {
                tracing::warn!(%pack, %error, "runtime pack installation failed");
                let hint = if packs.iter().all(|pack| !pack.ends_with("-cpu")) {
                    "; on a machine with a GPU only GPU builds are installed (what the                      approval showed): set runtime.llamacpp.backend to cpu to install the CPU                      build instead"
                } else {
                    ""
                };
                update_install(&state, |job| {
                    job.state = "failed".into();
                    job.message = Some(format!("{error}{hint}"));
                });
            }
        }
    });
    Ok(job)
}

/// Whether `pack` can name a build (`linux-x64-cuda12`): lowercase letters, digits and inner
/// dashes, so nothing else is ever joined onto a path.
fn valid_pack(pack: &str) -> bool {
    !pack.is_empty()
        && pack.len() <= 64
        && !pack.starts_with('-')
        && !pack.ends_with('-')
        && pack
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// The builds `runtime.install` tries, and the plan the app shows before it asks, the same
/// list as an update's: best first, and without the CPU build on a machine with a GPU, so what
/// downloads is what was shown (the CPU build is installed there only by choosing
/// `runtime.llamacpp.backend = "cpu"`).
pub(crate) fn install_packs(state: &DaemonState, hardware: &Hardware) -> Vec<String> {
    update_packs(&state.settings().runtime.llamacpp.backend, hardware)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_state(home: &std::path::Path) -> Arc<DaemonState> {
        DaemonState::new(
            imperium_config::Paths::under(home),
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap(),
            None,
        )
    }

    /// `runtime.set_server` and `config.set` of `runtime.llamacpp.custom_path` refuse the same
    /// values with the same message: there is one check, made when the value is written.
    #[tokio::test]
    async fn the_server_path_is_checked_the_same_through_both_routes() {
        let home = tempfile::tempdir().unwrap();
        let state = plain_state(home.path());
        let not_a_server = home
            .path()
            .join(format!("notes{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&not_a_server, b"x").unwrap();
        for path in [home.path().join("missing-llama-server"), not_a_server] {
            let path = path.display().to_string();
            let through_method = set_server(
                Arc::clone(&state),
                RuntimeSetServerParams {
                    path: Some(path.clone()),
                    build: None,
                },
            )
            .await
            .unwrap_err();
            let through_set = crate::config::set(
                &state,
                imperium_protocol::methods::ConfigSetParams {
                    key: "runtime.llamacpp.custom_path".into(),
                    value: Value::String(path.clone()),
                },
            )
            .unwrap_err();
            assert_eq!(through_method.message, through_set.message, "{path}");
            assert_eq!(through_method.code, through_set.code, "{path}");
            assert!(
                through_set.message.contains(&path),
                "{}",
                through_set.message
            );
        }
        assert!(
            !state.paths().user_config_file().exists()
                || !std::fs::read_to_string(state.paths().user_config_file())
                    .unwrap()
                    .contains("custom_path")
        );
    }

    /// The file check runs only when the path is written: once the chosen server is gone, the
    /// daemon still loads and every other setting can still be changed.
    #[test]
    fn a_missing_server_file_blocks_no_other_write() {
        let home = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let gone = home
            .path()
            .join(format!("llama-server{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(
            paths.user_config_file(),
            format!(
                "[runtime.llamacpp]
custom_path = '{}'
",
                gone.display()
            ),
        )
        .unwrap();
        imperium_config::load(&paths, None, std::iter::empty())
            .unwrap()
            .settings()
            .unwrap();
        imperium_config::set_user_setting(
            &paths,
            "daemon.port",
            &Value::from(7001),
            std::iter::empty(),
        )
        .unwrap();
    }

    #[test]
    fn a_build_name_is_never_a_path() {
        for pack in [
            "windows-x64-vulkan",
            "linux-x64-cuda12",
            "macos-arm64-metal",
        ] {
            assert!(valid_pack(pack), "{pack}");
        }
        for pack in [
            "",
            "../x",
            "a/b",
            "a\\b",
            "-x",
            "x-",
            "Windows-x64",
            "x y",
            "x.y",
        ] {
            assert!(!valid_pack(pack), "{pack}");
        }
    }

    #[test]
    fn an_install_tries_exactly_the_builds_the_plan_shows() {
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(
            imperium_config::Paths::under(home.path()),
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap(),
            None,
        );
        let machine = Hardware {
            gpus: vec![imperium_local::hardware::Gpu {
                name: "RTX".into(),
                vendor: "nvidia".into(),
                vram_total_bytes: 12 << 30,
                vram_free_bytes: 12 << 30,
                driver: Some("581.57".into()),
            }],
            ram_total_bytes: 16 << 30,
            ram_available_bytes: 8 << 30,
            cpu_cores: 8,
            unified_memory: false,
            overridden: false,
            vram_overridden: false,
        };
        let packs = install_packs(&state, &machine);
        // The plan the panel shows is made from the same list.
        let shown = imperium_local::runtime_release::update_packs(
            &state.settings().runtime.llamacpp.backend,
            &machine,
        );
        assert_eq!(packs, shown);
        if !cfg!(target_os = "macos") {
            assert!(!packs.is_empty());
            assert!(
                packs.iter().all(|pack| !pack.ends_with("-cpu")),
                "no CPU build is downloaded unshown on a GPU machine: {packs:?}"
            );
        }
        // Without a GPU the CPU build is the plan and the install.
        let cpu = Hardware {
            gpus: Vec::new(),
            ..machine
        };
        assert!(install_packs(&state, &cpu)[0].ends_with("-cpu"));
    }

    #[test]
    fn answers_are_read_with_the_servers_speed_and_thinking_as_a_fallback() {
        let llama = json!({
            "choices": [{"message": {"role": "assistant", "content": " Hello there! "}}],
            "usage": {"prompt_tokens": 12, "completion_tokens": 4},
            "timings": {"predicted_per_second": 87.5}
        });
        assert_eq!(
            read_answer(&llama),
            Answer {
                reply: "Hello there!".into(),
                completion_tokens: 4,
                tokens_per_s: Some(87.5)
            }
        );
        let thinking = json!({
            "choices": [{"message": {"content": "", "reasoning_content": "The user wants"}}],
            "usage": {"completion_tokens": 96}
        });
        let answer = read_answer(&thinking);
        assert_eq!(answer.reply, "(thinking) The user wants");
        assert_eq!(answer.tokens_per_s, None);
        assert_eq!(read_answer(&json!({})), Answer::default());
    }

    #[test]
    fn folders_compare_without_trailing_separators() {
        assert!(same_folder(Path::new("/m/models/"), Path::new("/m/models")));
        assert!(!same_folder(Path::new("/m/models"), Path::new("/m/other")));
        if cfg!(windows) {
            assert!(same_folder(
                Path::new("D:\\AI-Models"),
                Path::new("d:/ai-models")
            ));
        }
    }
}
