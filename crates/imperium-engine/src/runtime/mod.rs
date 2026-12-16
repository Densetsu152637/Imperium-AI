//! The model runtime: how one model call reaches its model, whoever makes it.
//!
//! [`ModelRuntime`] picks a backend from the [`ResolvedModel`] and hands back a [`CallTicket`]:
//!
//! - local (`ResolvedModel::local`): a lease on the supervised llama.cpp runtime
//!   ([`LocalModels::acquire_with`]), taken per call, which queues, loads or swaps the model as
//!   needed and reserves its KV room; the client is built on the lease's URL;
//! - endpoint: the configured endpoint and client kind, with no lease.
//!
//! The native loop makes its calls through it; it also owns what comes after a call (the
//! telemetry event and measured speed, the booking of a charged failure) and the lease-free
//! questions about a model (its seam support, window and token counts).

mod endpoint;
mod local;
mod telemetry;

use std::sync::Arc;
use std::time::{Duration, Instant};

use imperium_api::{LocalLease, LocalModels, Priority, Usage};
use imperium_models::{ChatClient, ChatClients, ModelError, SeamSupport};
use imperium_protocol::session::SessionEvent;

use crate::ResolvedModel;

#[cfg(test)]
use telemetry::generation_speed;
pub(crate) use telemetry::{currency_of, millis, token_usage};

/// What one model call asks of the runtime.
pub(crate) struct CallSpec<'a> {
    /// The model to call.
    pub model: &'a ResolvedModel,
    /// The caller's name to a local model; the runtime keys slots and cached prompts by it.
    pub holder: &'a str,
    /// The call's estimated prompt, for a local model's reservation; `None` reserves the whole
    /// context (a summary or a measurement outside the turn loop).
    pub prompt_tokens: Option<u32>,
    /// Reserve the whole context and send no `max_tokens`: the retry of a reply that a
    /// reservation cut short.
    pub uncapped: bool,
    /// Where the call ranks in a local model's queue.
    pub priority: Priority,
    /// The agent id events about the call carry.
    pub agent: &'a str,
}

/// Why a call could not get its client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallError(pub(crate) String);

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<CallError> for String {
    fn from(error: CallError) -> String {
        error.0
    }
}

/// The right to make one model call: its client, and for a local model the slot it holds.
/// Dropping the ticket frees the slot, so a caller holds it for the one request and no longer.
pub(crate) struct CallTicket {
    /// The client that makes the call.
    pub client: Arc<dyn ChatClient>,
    lease: Option<LocalLease>,
}

impl CallTicket {
    /// The server slot the call is pinned to, for a local model that addresses slots.
    pub(crate) fn slot(&self) -> Option<u32> {
        self.lease.as_ref().and_then(|lease| lease.slot)
    }

    /// The reply room the reservation left (`max_tokens` to send), `None` when uncapped.
    pub(crate) fn max_tokens(&self) -> Option<u32> {
        self.lease.as_ref().and_then(|lease| lease.max_tokens)
    }

    /// How long the call waited for a slot or room; `None` for an endpoint, which has no queue.
    pub(crate) fn queue_wait(&self) -> Option<Duration> {
        self.lease.as_ref().map(|lease| lease.waited)
    }
}

/// Makes the session's model calls: local ones through the supervised runtime, the rest to their
/// endpoints.
pub(crate) struct ModelRuntime {
    clients: ChatClients,
    http: reqwest::Client,
    local: Option<Arc<dyn LocalModels>>,
}

impl ModelRuntime {
    /// A runtime that builds clients with `clients` over `http`, and runs local models on
    /// `local` (none: a local model's call fails).
    pub(crate) fn new(
        clients: ChatClients,
        http: reqwest::Client,
        local: Option<Arc<dyn LocalModels>>,
    ) -> Self {
        ModelRuntime {
            clients,
            http,
            local,
        }
    }

    /// Where to send one call and the slot to hold while it runs. For a local model it waits for
    /// a slot when every one is busy, and loads the model first if it is not loaded; `emit`
    /// hears why it waits. Dropping the future withdraws the request.
    pub(crate) async fn open(
        &self,
        spec: CallSpec<'_>,
        emit: &(dyn Fn(SessionEvent) + Send + Sync),
    ) -> Result<CallTicket, CallError> {
        let model = spec.model;
        if !model.local {
            let client = endpoint::client(
                &self.clients,
                &self.http,
                &model.kind,
                model.endpoint.clone(),
            )?;
            return Ok(CallTicket {
                client,
                lease: None,
            });
        }
        let local = self.local.as_deref().ok_or_else(|| {
            CallError("local models are not available: no llama.cpp runtime is configured".into())
        })?;
        let lease = local::acquire(local, &spec, emit).await?;
        let endpoint = imperium_models::Endpoint {
            base_url: lease.base_url.clone(),
            api_key: None,
        };
        let client = endpoint::client(&self.clients, &self.http, &model.kind, endpoint)?;
        Ok(CallTicket {
            client,
            lease: Some(lease),
        })
    }

    /// The `ModelCallCompleted` event for a finished call to `model`, with the measured speed
    /// recorded for a local model.
    pub(crate) fn completed(
        &self,
        model: &ResolvedModel,
        usage: &Usage,
        started: Instant,
        first_token: Option<Instant>,
        queue_wait: Option<Duration>,
    ) -> SessionEvent {
        telemetry::completed(
            self.local.as_deref(),
            model,
            usage,
            started,
            first_token,
            queue_wait,
        )
    }

    /// The events that book what the gateway charged for a call to `spec` that failed anyway.
    /// Empty for a failure that carried no charge.
    pub(crate) fn failed(&self, spec: &str, error: &ModelError) -> Vec<SessionEvent> {
        telemetry::failed(spec, error)
    }

    /// What the model's client does with a request seam, known from its kind alone: no lease is
    /// taken and nothing is loaded.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "RatioHost reads it from RH-LOCAL/2")
    )]
    pub(crate) fn seam_support(&self, model: &ResolvedModel) -> SeamSupport {
        endpoint::client(
            &self.clients,
            &self.http,
            &model.kind,
            model.endpoint.clone(),
        )
        .map(|client| client.seam_support())
        .unwrap_or_default()
    }

    /// The window to plan `model`'s calls with. A hosted model's is the table's; a local
    /// model's is the one its launch settings plan (nothing is loaded and no slot is taken);
    /// `hosted_reported` is what a hosted endpoint's server said, for a model with no table
    /// value; the default when none is known.
    pub(crate) fn window(&self, model: &ResolvedModel, hosted_reported: Option<u64>) -> u64 {
        let reported = if model.local {
            self.local
                .as_deref()
                .and_then(|local| local.planned_context(&model.model))
        } else {
            hosted_reported
        };
        effective_window(model.context_window, model.local, reported)
    }

    /// The tokens an endpoint model's own tokenizer counts in `text`; `None` for a local model
    /// (counting would take a slot, so callers estimate) and for an endpoint with no tokenizer.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "RatioHost counts with it from RH-LOCAL/2")
    )]
    pub(crate) async fn count_tokens(&self, model: &ResolvedModel, text: &str) -> Option<u64> {
        if model.local {
            return None;
        }
        let client = endpoint::client(
            &self.clients,
            &self.http,
            &model.kind,
            model.endpoint.clone(),
        )
        .ok()?;
        client.tokenizer()?.count_tokens(text).await.ok()
    }

    /// A client for `model`'s endpoint with no lease, to ask a hosted server about itself.
    pub(crate) fn endpoint_client(
        &self,
        model: &ResolvedModel,
    ) -> Result<Arc<dyn ChatClient>, CallError> {
        endpoint::client(
            &self.clients,
            &self.http,
            &model.kind,
            model.endpoint.clone(),
        )
    }

    /// The local runtime, when `model` runs on it.
    pub(crate) fn local_for(&self, model: &ResolvedModel) -> Option<&dyn LocalModels> {
        self.local.as_deref().filter(|_| model.local)
    }
}

/// The window to plan with when no model says: the least a model is assumed to read.
pub(crate) const DEFAULT_WINDOW_TOKENS: u64 = 32_768;

/// The window to plan with: a hosted model's table value; a local model's planned value; the
/// default when neither is known.
pub(crate) fn effective_window(table: Option<u64>, local: bool, reported: Option<u64>) -> u64 {
    match table {
        Some(window) if !local => window,
        _ => reported.or(table).unwrap_or(DEFAULT_WINDOW_TOKENS),
    }
}

#[cfg(test)]
mod tests;
