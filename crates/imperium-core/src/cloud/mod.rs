//! Imperium Cloud on this computer: sign-in and sign-out, where the device key is kept, the
//! account's status, usage and security notices, the local caps' record, and the portal's
//! top-up page.
//!
//! - **Sign-in** ([`sign_in`]) is the OAuth authorization-code flow with PKCE `S256` and an RFC
//!   8252 loopback redirect (the authorization page opens in the **system browser**, never the
//!   app's Browser panel, which an agent can drive), or the RFC 8628 device flow for headless
//!   machines. Either ends with the minted key held in memory until the user confirms the
//!   account it belongs to; declining (or closing the connection) revokes it at once and stores
//!   nothing.
//! - **Storage.** The key goes only to the keychain, through [`CloudSecrets`]; `config.toml`
//!   gets only `[endpoints.imperium]` with `api_key = { secret = "imperium.cloud" }`. The
//!   account's email and provider, the notices seen and the local caps live in `<data>/cloud/`,
//!   which the safety floor guards (a write or a command naming it asks every time, and the
//!   question is the user's alone).
//! - **Sign-out** revokes at the gateway first, then deletes the secret and the endpoint entry.
//!   Offline, the key is deleted from `imperium.cloud` and kept only under
//!   `imperium.cloud.revoke_pending` until a retried revocation goes through: the one call the
//!   daemon makes with no `imperium` endpoint (goal G1's exception), and only to the revoke route.
//! - **Notices.** While signed in the daemon reads `GET /v1/account/notices` at start and every
//!   five minutes and announces each new one as `cloud.notice`.
//!
//! Who may call each `cloud.*` method is decided in `rpc/cloud.rs`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use imperium_api::cloud_host;
use imperium_cloud_client::account::{NoticeList, UsageGroupBy, UsageReport};
use imperium_cloud_client::key::{ApiKey, redact};
use imperium_cloud_client::oauth::{AccountInfo, IdentityProvider};
use imperium_cloud_client::routes;
use imperium_config::{CloudSecret, CloudSecrets, IMPERIUM_ENDPOINT};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    CLOUD_NOTICE, CloudAccount, CloudLimits, CloudNotice, CloudOpenTopUpParams,
    CloudOpenTopUpResult, CloudPortalPage, CloudSignInFlow, CloudSignInPollParams,
    CloudSignInPollResult, CloudSignInStartParams, CloudSignInStarted, CloudSignInState,
    CloudSignOutResult, CloudStatusResult, CloudUsageParams, CloudUsageResult, CloudUsageRow,
};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;

use crate::DaemonState;

mod catalogue;
mod log;
mod money;
mod sign_in;

pub(crate) use catalogue::{add_model, catalogue};
pub use log::Redacting;

mod account;
mod flow;
mod http;
mod opener;
mod records;
mod tasks;
pub use opener::OpenUrl;
pub use opener::SystemBrowser;

use account::gateway_refusal;
pub(crate) use account::limits;
pub(crate) use account::open_top_up;
pub(crate) use account::raises;
pub(crate) use account::set_limits;
pub(crate) use account::status;
pub(crate) use account::usage;
pub(crate) use flow::abandon;
use flow::poll_result;
pub(crate) use flow::sign_in_poll;
pub(crate) use flow::sign_in_start;
pub(crate) use flow::sign_out;
pub(crate) use http::cloud_dir;
use http::{
    device_name, form, gateway, http, post_form, provider_name, secrets, wire_account, with_key,
};
use records::{
    AccountRecord, MAX_SEEN, SeenNotices, account_file, limits_file, notices_file, read_json,
    stored_key, write_json,
};
pub(crate) use tasks::start;
use tasks::{
    pending_revocations, queue_revocation, revoke, revoke_or_queue, start_notices, store_pending,
};
#[cfg(test)]
mod tests;

/// How long a sign-in waits for the browser (or the device code) and then for the user to
/// confirm the account.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);
/// How long a `cloud.usage` answer is reused for the same question.
const USAGE_CACHE: Duration = Duration::from_secs(30);
/// How often the security notices are read while signed in.
const NOTICE_INTERVAL: Duration = Duration::from_secs(300);
/// The first wait before a queued revocation is tried again; it doubles up to the maximum.
const REVOKE_RETRY_FIRST: Duration = Duration::from_secs(30);
const REVOKE_RETRY_MAX: Duration = Duration::from_secs(900);
/// The web portal (a reserved name that resolves nowhere).
pub(crate) const PORTAL_URL: &str = "https://account.imperium-cloud.invalid";
/// What a caller is told when it is not signed in.
const NOT_SIGNED_IN: &str = "this computer is not signed in to Imperium Cloud: run `imperium \
     cloud login`, or sign in in the desktop app's settings";

/// Intervals a test may shorten.
#[derive(Debug, Clone, Copy)]
struct Timing {
    sign_in: Duration,
    notices: Duration,
    revoke_first: Duration,
    /// The shortest wait between two catalogue fetches, whoever asks.
    catalogue_gap: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            sign_in: SIGN_IN_TIMEOUT,
            notices: NOTICE_INTERVAL,
            revoke_first: REVOKE_RETRY_FIRST,
            catalogue_gap: catalogue::MIN_GAP,
        }
    }
}

/// The daemon's Imperium Cloud state.
#[derive(Debug)]
pub struct Cloud {
    /// The daemon's keychain handle for Imperium Cloud's own secrets, for what must be kept when
    /// the daemon stops (a key that still needs revoking).
    secrets: CloudSecrets,
    sign_ins: Mutex<HashMap<String, Arc<sign_in::SignIn>>>,
    opener: Mutex<Arc<dyn OpenUrl>>,
    notices: Mutex<Vec<CloudNotice>>,
    notice_task: Mutex<Option<JoinHandle<()>>>,
    revoke_task: Mutex<Option<JoinHandle<()>>>,
    timing: Mutex<Timing>,
    /// The last `cloud.usage` answer, reused for [`USAGE_CACHE`] so a client polling it does not
    /// become a stream of gateway calls.
    usage: Mutex<Option<(std::time::Instant, CloudUsageParams, CloudUsageResult)>>,
    /// Serialises what stores or deletes the key (a confirmed sign-in, a sign-out).
    keys: tokio::sync::Mutex<()>,
    /// Serialises catalogue fetches, so two callers opening the picker together make one request.
    /// Holds the last attempt (when it began and the error it ended in, if any), so a fetch that
    /// failed is not retried inside the gap either.
    catalogue: tokio::sync::Mutex<Option<catalogue::Attempt>>,
}

impl Cloud {
    /// The state of a daemon whose Imperium Cloud secrets are in `secrets`.
    pub(crate) fn new(secrets: CloudSecrets) -> Self {
        Cloud {
            secrets,
            sign_ins: Mutex::default(),
            opener: Mutex::new(Arc::new(SystemBrowser)),
            notices: Mutex::default(),
            notice_task: Mutex::default(),
            revoke_task: Mutex::default(),
            timing: Mutex::default(),
            usage: Mutex::default(),
            keys: tokio::sync::Mutex::new(()),
            catalogue: tokio::sync::Mutex::new(None),
        }
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        for slot in [&self.notice_task, &self.revoke_task] {
            if let Some(task) = lock(slot).take() {
                task.abort();
            }
        }
        // A sign-in still waiting for its confirmation holds a minted key: it is queued for
        // revoking (kept under `imperium.cloud.revoke_pending`, retried at the next start)
        // rather than lost with the daemon.
        let mut unconfirmed = Vec::new();
        for sign_in in lock(&self.sign_ins).values() {
            if let Some(key) = sign_in.decline() {
                unconfirmed.push(key);
            }
            sign_in.stop();
        }
        if !unconfirmed.is_empty() {
            let mut pending = pending_revocations(&self.secrets);
            for key in unconfirmed {
                if !pending.contains(&key) {
                    pending.push(key);
                }
            }
            if let Err(error) = store_pending(&self.secrets, &pending) {
                tracing::error!(%error, "could not queue the revocation of an unconfirmed Imperium Cloud key");
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Cloud {
    /// Puts `opener` in the system browser's place. For tests: a release build has no such
    /// switch.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_opener_for_tests(&self, opener: Arc<dyn OpenUrl>) {
        *lock(&self.opener) = opener;
    }

    /// Shortens the sign-in timeout, the notice interval and the first revocation retry. For
    /// tests.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_timing_for_tests(&self, sign_in: Duration, notices: Duration, revoke: Duration) {
        let mut timing = lock(&self.timing);
        *timing = Timing {
            sign_in,
            notices,
            revoke_first: revoke,
            ..*timing
        };
    }

    /// Sets the shortest wait between two catalogue fetches. For tests.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_catalogue_gap_for_tests(&self, gap: Duration) {
        lock(&self.timing).catalogue_gap = gap;
    }

    fn timing(&self) -> Timing {
        *lock(&self.timing)
    }

    fn opener(&self) -> Arc<dyn OpenUrl> {
        Arc::clone(&lock(&self.opener))
    }
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, redact(&message.into()).into_owned())
}

fn internal(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, redact(&message.into()).into_owned())
}
