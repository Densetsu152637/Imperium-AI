//! The endpoint backend: a configured endpoint needs no lease, only a client of its kind.

use std::sync::Arc;

use imperium_models::{ChatClient, ChatClients, Endpoint};

/// The client for `endpoint`, of the registered `kind`.
pub(super) fn client(
    clients: &ChatClients,
    http: &reqwest::Client,
    kind: &str,
    endpoint: Endpoint,
) -> Result<Arc<dyn ChatClient>, super::CallError> {
    clients
        .build(kind, http, endpoint)
        .ok_or_else(|| super::CallError(format!("no model client for endpoint kind {kind:?}")))
}
