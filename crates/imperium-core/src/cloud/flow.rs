//! Signing in and out of Imperium Cloud.

use super::*;

/// `cloud.sign_in_start`. A sign-in still running is declined first (and any key it holds
/// revoked), so two can never race to store a key.
pub(crate) async fn sign_in_start(
    state: Arc<DaemonState>,
    params: CloudSignInStartParams,
) -> Result<CloudSignInStarted, ErrorObject> {
    if stored_key(&state).is_some() {
        return Err(invalid(
            "this computer is already signed in to Imperium Cloud: sign out first (`imperium \
             cloud logout`)",
        ));
    }
    let origin = gateway(&state).map_err(invalid)?;
    let earlier: Vec<String> = lock(&state.cloud().sign_ins).keys().cloned().collect();
    abandon(&state, &earlier);
    let timeout = state.cloud().timing().sign_in;
    let (sign_in, started) = match params.flow {
        CloudSignInFlow::Loopback => {
            let (sign_in, url) =
                sign_in::start_loopback(Arc::downgrade(&state), origin, device_name(), timeout)
                    .await
                    .map_err(internal)?;
            let browser_opened = match state.cloud().opener().open(&url) {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%error, "could not open the system browser for sign-in");
                    false
                }
            };
            let started = CloudSignInStarted {
                sign_in_id: sign_in.id.clone(),
                flow: CloudSignInFlow::Loopback,
                authorization_url: Some(url),
                browser_opened,
                user_code: None,
                verification_uri: None,
                verification_uri_complete: None,
                expires_in_s: timeout.as_secs(),
            };
            (sign_in, started)
        }
        CloudSignInFlow::Device => {
            let (sign_in, device) =
                sign_in::start_device(Arc::downgrade(&state), origin, device_name(), timeout)
                    .await
                    .map_err(internal)?;
            let started = CloudSignInStarted {
                sign_in_id: sign_in.id.clone(),
                flow: CloudSignInFlow::Device,
                authorization_url: None,
                browser_opened: false,
                user_code: Some(device.user_code),
                verification_uri: Some(device.verification_uri),
                verification_uri_complete: device.verification_uri_complete,
                expires_in_s: device.expires_in.min(timeout.as_secs()),
            };
            (sign_in, started)
        }
    };
    lock(&state.cloud().sign_ins).insert(sign_in.id.clone(), sign_in);
    tracing::info!(flow = ?params.flow, "an Imperium Cloud sign-in started");
    Ok(started)
}

/// `cloud.sign_in_poll` for a sign-in this connection started.
pub(crate) async fn sign_in_poll(
    state: Arc<DaemonState>,
    params: CloudSignInPollParams,
) -> Result<CloudSignInPollResult, ErrorObject> {
    let sign_in = lock(&state.cloud().sign_ins)
        .get(&params.sign_in_id)
        .cloned()
        .ok_or_else(|| invalid("no such sign-in on this connection"))?;
    match params.confirm {
        Some(true) => {
            if let Some((key, account)) = sign_in.take_for_confirmation() {
                match confirm(&state, &key, &account).await {
                    Ok(()) => sign_in.finish(sign_in::Phase::SignedIn(account)),
                    Err(error) => {
                        tracing::warn!(%error, "an Imperium Cloud sign-in could not be stored");
                        revoke_or_queue(&state, sign_in.origin(), key).await;
                        sign_in.finish(sign_in::Phase::Failed(format!(
                            "the key could not be stored, so it was revoked: {error}"
                        )));
                    }
                }
            }
        }
        Some(false) => {
            if let Some(key) = sign_in.decline() {
                revoke_or_queue(&state, sign_in.origin(), key).await;
            }
        }
        None => {}
    }
    Ok(sign_in.poll())
}

/// Ends the sign-ins `ids` (their connection closed, or a new sign-in started): each one still
/// waiting is stopped, and a key waiting for confirmation is revoked.
pub(crate) fn abandon(state: &DaemonState, ids: &[String]) {
    let removed: Vec<Arc<sign_in::SignIn>> = {
        let mut sign_ins = lock(&state.cloud().sign_ins);
        ids.iter().filter_map(|id| sign_ins.remove(id)).collect()
    };
    for sign_in in removed {
        if let Some(key) = sign_in.decline()
            && let Some(state) = state.this()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let origin = sign_in.origin().to_string();
            runtime.spawn(async move { revoke_or_queue(&state, &origin, key).await });
        }
    }
}

/// Stores a confirmed key: the keychain, then `[endpoints.imperium]` with only the reference,
/// then who it belongs to. Undone (the key deleted) when a step fails.
pub(super) async fn confirm(
    state: &Arc<DaemonState>,
    key: &ApiKey,
    account: &AccountInfo,
) -> Result<(), String> {
    let _keys = state.cloud().keys.lock().await;
    let secrets = secrets(state);
    if secrets
        .load(CloudSecret::Key)
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Err("this computer is already signed in".into());
    }
    secrets
        .store(CloudSecret::Key, key.expose_secret())
        .map_err(|error| format!("could not store the key in the keychain: {error}"))?;
    let undo = |error: String| {
        let _ = secrets.delete(CloudSecret::Key);
        let _ = imperium_config::remove_imperium_endpoint(state.paths(), std::env::vars());
        error
    };
    imperium_config::save_imperium_endpoint(state.paths(), std::env::vars())
        .map_err(|error| undo(format!("could not save [endpoints.imperium]: {error}")))?;
    write_json(
        &account_file(state),
        &AccountRecord {
            email: account.email.clone(),
            provider: provider_name(account.provider),
            key_hint: key.to_string(),
        },
    )
    .map_err(undo)?;
    crate::onboarding::apply_saved(state, |next, fresh| {
        next.endpoints.clone_from(&fresh.endpoints);
    })
    .map_err(|error| undo(error.message))?;
    tracing::info!(
        key = %key,
        provider = %provider_name(account.provider),
        "signed in to Imperium Cloud"
    );
    start_notices(state);
    Ok(())
}

/// `cloud.sign_out`: revoke at the gateway first, then delete the key and the endpoint entry.
pub(crate) async fn sign_out(state: Arc<DaemonState>) -> Result<CloudSignOutResult, ErrorObject> {
    let ids: Vec<String> = lock(&state.cloud().sign_ins).keys().cloned().collect();
    abandon(&state, &ids);
    let _keys = state.cloud().keys.lock().await;
    if let Some(task) = lock(&state.cloud().notice_task).take() {
        task.abort();
    }
    let secrets = secrets(&state);
    let stored = secrets
        .load(CloudSecret::Key)
        .map_err(|error| internal(error.to_string()))?;
    let key = stored.as_deref().and_then(|text| ApiKey::parse(text).ok());
    let mut result = CloudSignOutResult {
        was_signed_in: stored.is_some(),
        revoked: false,
        revocation_pending: false,
    };
    if let Some(key) = key {
        let origin = gateway(&state)
            .unwrap_or_else(|_| imperium_cloud_client::origin(&cloud_host::default_base_url()));
        match revoke(&origin, &key).await {
            Ok(()) => result.revoked = true,
            Err(error) => {
                tracing::warn!(%error, "Imperium Cloud could not be reached to revoke the key; the revocation is queued");
                queue_revocation(&state, &key).map_err(internal)?;
                result.revocation_pending = true;
            }
        }
    }
    if stored.is_some() {
        secrets
            .delete(CloudSecret::Key)
            .map_err(|error| internal(format!("could not delete the key: {error}")))?;
    }
    imperium_config::remove_imperium_endpoint(state.paths(), std::env::vars())
        .map_err(|error| internal(error.to_string()))?;
    let _ = std::fs::remove_file(account_file(&state));
    *state.cloud().catalogue.lock().await = None;
    crate::onboarding::apply_saved(&state, |next, fresh| {
        next.endpoints.clone_from(&fresh.endpoints);
    })?;
    lock(&state.cloud().notices).clear();
    *lock(&state.cloud().usage) = None;
    tracing::info!(
        revoked = result.revoked,
        queued = result.revocation_pending,
        "signed out of Imperium Cloud"
    );
    Ok(result)
}

/// The state a sign-in reports.
pub(super) fn poll_result(
    state: CloudSignInState,
    account: Option<&AccountInfo>,
    message: Option<String>,
) -> CloudSignInPollResult {
    CloudSignInPollResult {
        state,
        account: account.map(wire_account),
        message,
    }
}
