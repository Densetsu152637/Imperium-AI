//! Connectors: the `mcp.*` methods behind the app's connector browser. MCP servers are
//! `[mcp.servers.<name>]` entries in the user's `config.toml`, written with `imperium-config`
//! (comments kept, secrets only as references); secret values go to the daemon's secret store.
//! The catalogue of servers to browse is data: `catalog/connectors.json`, built in, extended or
//! overridden by id from `<config>/connectors.json`.

use imperium_api::time::unix_ms;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_config::{
    McpServerSettings, Paths, SecretName, SecretRef, SecretStore, SetError, Settings,
};
use imperium_mcp::oauth::{CredentialStore, OAuthSource};
use imperium_mcp::{McpServers, NEEDS_SIGN_IN};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    AgentFileInfo, CatalogServer, McpCatalogResult, McpInstallParams, McpListResult,
    McpLoginParams, McpLoginResult, McpLogoutParams, McpLogoutResult, McpRemoveParams,
    McpRemoveResult, McpSaveParams, McpSaveResult, McpServerConfig, McpServerInfo,
    McpSetEnabledParams, McpStatus, McpTestParams, PluginInfo, SkillInfo,
};
use serde::Deserialize;

use crate::state::DaemonState;

mod auth;
mod catalog;
mod convert;
mod edit;
mod list;
pub(crate) use auth::login;
pub(crate) use auth::logout;
pub(crate) use auth::test;
use convert::{from_wire, own_references, secret_ref, to_wire};
pub(crate) use edit::install;
pub(crate) use edit::plan_install;
pub(crate) use edit::remove;
pub(crate) use edit::save;
pub(crate) use edit::set_enabled;
use list::info;
pub(crate) use list::list;

pub(crate) use catalog::catalog;
use catalog::expand;
#[cfg(test)]
mod tests;

/// The built-in catalogue.
const BUILT_IN: &str = include_str!("../catalog/connectors.json");

/// How long a connection test may take, including a first `npx` or `uvx` download.
const TEST_TIMEOUT: Duration = Duration::from_secs(90);

/// A sign-in waiting for the user's browser.
#[derive(Debug)]
struct SignIn {
    id: u64,
    task: tokio::task::JoinHandle<()>,
}

/// The last test result for each server, by name, and the OAuth sign-ins in progress.
#[derive(Debug, Default)]
pub struct StatusCache {
    statuses: Mutex<HashMap<String, McpStatus>>,
    sign_ins: Mutex<HashMap<String, SignIn>>,
    next_sign_in: AtomicU64,
    /// One token source per server for the life of the daemon, so a refresh in one session
    /// cannot race a refresh in another over a rotating refresh token.
    sources: Mutex<HashMap<String, Arc<OAuthSource>>>,
    /// Whether a server has a sign-in stored, kept for a few seconds: the list is polled while a
    /// sign-in waits and each answer would otherwise read the keychain several times per server.
    signed_in: Mutex<HashMap<String, (std::time::Instant, bool)>>,
}

/// How long a "signed in" answer for `mcp.list` is reused.
const SIGNED_IN_TTL: Duration = Duration::from_secs(5);

impl StatusCache {
    fn get(&self, name: &str) -> Option<McpStatus> {
        self.lock().get(name).cloned()
    }

    fn set(&self, name: &str, status: McpStatus) {
        self.lock().insert(name.to_string(), status);
    }

    fn forget(&self, name: &str) {
        self.lock().remove(name);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, McpStatus>> {
        self.statuses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn sign_ins(&self) -> std::sync::MutexGuard<'_, HashMap<String, SignIn>> {
        self.sign_ins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The shared token source of `name`.
    pub(crate) fn oauth_source(
        &self,
        name: &str,
        secrets: &Arc<dyn SecretStore>,
    ) -> Arc<OAuthSource> {
        let mut sources = self
            .sources
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(sources.entry(name.to_string()).or_insert_with(|| {
            let store: Arc<dyn CredentialStore> =
                Arc::new(crate::mcp::KeychainCredentials(Arc::clone(secrets)));
            Arc::new(OAuthSource::new(name, store))
        }))
    }

    fn drop_source(&self, name: &str) {
        self.sources
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(name);
    }

    /// `check()`'s answer for `name`, reused for [`SIGNED_IN_TTL`].
    fn signed_in(&self, name: &str, check: impl FnOnce() -> bool) -> bool {
        let mut cache = self
            .signed_in
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, answer)) = cache.get(name)
            && at.elapsed() < SIGNED_IN_TTL
        {
            return *answer;
        }
        let answer = check();
        cache.insert(name.to_string(), (std::time::Instant::now(), answer));
        answer
    }

    fn forget_signed_in(&self, name: &str) {
        self.signed_in
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(name);
    }

    fn signing_in(&self, name: &str) -> bool {
        self.sign_ins().contains_key(name)
    }

    /// Runs `work` (a sign-in waiting for the browser) as the server's sign-in, replacing and
    /// cancelling an earlier one. `work` is given the id to pass to [`StatusCache::end_sign_in`].
    fn start_sign_in<F>(&self, name: &str, work: impl FnOnce(u64) -> F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let id = self.next_sign_in.fetch_add(1, Ordering::Relaxed);
        // The map stays locked until the task is registered, so a task that ends at once finds
        // its own entry to remove.
        let mut sign_ins = self.sign_ins();
        let task = tokio::spawn(work(id));
        if let Some(replaced) = sign_ins.insert(name.to_string(), SignIn { id, task }) {
            replaced.task.abort();
        }
    }

    /// Removes the sign-in `id` of `name`, unless another has replaced it.
    fn end_sign_in(&self, name: &str, id: u64) {
        let mut sign_ins = self.sign_ins();
        if sign_ins.get(name).is_some_and(|current| current.id == id) {
            sign_ins.remove(name);
        }
    }

    /// Cancels a sign-in waiting for the browser; whether there was one.
    fn cancel_sign_in(&self, name: &str) -> bool {
        match self.sign_ins().remove(name) {
            Some(sign_in) => {
                sign_in.task.abort();
                true
            }
            None => false,
        }
    }
}

/// The settings in the user's config file now (with the environment, no project), or `None`
/// when there is no user file or it does not load.
pub(crate) fn saved_settings(paths: &Paths) -> Option<Settings> {
    if !paths.user_config_file().exists() {
        return None;
    }
    imperium_config::load(paths, None, std::env::vars())
        .and_then(|config| config.settings())
        .ok()
}

fn current(state: &DaemonState) -> Result<Settings, ErrorObject> {
    imperium_config::load(state.paths(), None, std::env::vars())
        .and_then(|config| config.settings())
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

fn set_error(error: SetError) -> ErrorObject {
    let code = match error {
        SetError::Write { .. } => codes::INTERNAL_ERROR,
        _ => codes::INVALID_PARAMS,
    };
    ErrorObject::new(code, error.to_string())
}
