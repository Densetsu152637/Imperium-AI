//! Background tasks: retrying key revocations and polling account notices.

use super::*;

/// `POST /v1/keys/self/revoke`. `Ok` when the key no longer works (a `401` says it already did
/// not); an error when the gateway could not be asked or did not say.
pub(super) async fn revoke(origin: &str, key: &ApiKey) -> Result<(), String> {
    let url = format!("{origin}{}", routes::REVOKE_SELF);
    let (status, _) = with_key(http()?.post(&url), key).await?;
    match status {
        200 | 401 => Ok(()),
        status => Err(format!("Imperium Cloud answered {status}")),
    }
}

/// Revokes `key`, or queues the revocation when the gateway cannot be reached.
pub(super) async fn revoke_or_queue(state: &Arc<DaemonState>, origin: &str, key: ApiKey) {
    if let Err(error) = revoke(origin, &key).await {
        tracing::warn!(%error, "an unconfirmed Imperium Cloud key could not be revoked; the revocation is queued");
        if let Err(error) = queue_revocation(state, &key) {
            tracing::error!(%error, "could not queue the revocation of an Imperium Cloud key");
        }
    }
}

/// Keeps `key` under `imperium.cloud.revoke_pending` (one key per line) and starts the retries.
pub(super) fn queue_revocation(state: &Arc<DaemonState>, key: &ApiKey) -> Result<(), String> {
    let secrets = secrets(state);
    let mut pending = pending_revocations(&secrets);
    if !pending.contains(key) {
        pending.push(key.clone());
    }
    store_pending(&secrets, &pending)?;
    start_revoker(state);
    Ok(())
}

pub(super) fn pending_revocations(secrets: &CloudSecrets) -> Vec<ApiKey> {
    secrets
        .load(CloudSecret::PendingRevocation)
        .ok()
        .flatten()
        .unwrap_or_default()
        .lines()
        .filter_map(|line| ApiKey::parse(line.trim()).ok())
        .collect()
}

pub(super) fn store_pending(secrets: &CloudSecrets, pending: &[ApiKey]) -> Result<(), String> {
    if pending.is_empty() {
        return secrets
            .delete(CloudSecret::PendingRevocation)
            .map(|_| ())
            .map_err(|error| error.to_string());
    }
    let text = pending
        .iter()
        .map(ApiKey::expose_secret)
        .collect::<Vec<_>>()
        .join("\n");
    secrets
        .store(CloudSecret::PendingRevocation, &text)
        .map_err(|error| format!("could not keep the key for its revocation: {error}"))
}

/// Retries the queued revocations after a short wait (30 s), then after a wait that doubles (up
/// to 15 minutes), until none is left. It contacts only the revoke route.
pub(super) fn start_revoker(state: &Arc<DaemonState>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let mut slot = lock(&state.cloud().revoke_task);
    if slot.as_ref().is_some_and(|task| !task.is_finished()) {
        return;
    }
    let weak = Arc::downgrade(state);
    *slot = Some(runtime.spawn(async move {
        let mut wait = match weak.upgrade() {
            Some(state) => state.cloud().timing().revoke_first,
            None => return,
        };
        loop {
            tokio::time::sleep(wait).await;
            let Some(state) = weak.upgrade() else { return };
            let secrets = secrets(&state);
            let origin = imperium_cloud_client::origin(&cloud_host::default_base_url());
            let mut revoked = Vec::new();
            for key in pending_revocations(&secrets) {
                if revoke(&origin, &key).await.is_ok() {
                    revoked.push(key);
                }
            }
            // A key queued while this pass ran stays queued.
            let left: Vec<ApiKey> = pending_revocations(&secrets)
                .into_iter()
                .filter(|key| !revoked.contains(key))
                .collect();
            if let Err(error) = store_pending(&secrets, &left) {
                tracing::warn!(%error, "could not update the queued Imperium Cloud revocations");
            }
            if left.is_empty() {
                tracing::info!("the queued Imperium Cloud revocations went through");
                return;
            }
            wait = (wait * 2).min(REVOKE_RETRY_MAX);
        }
    }));
}

/// Reads the security notices now and then every few minutes, announcing each new one, while a
/// key is stored. Replaces a reader already running.
pub(super) fn start_notices(state: &Arc<DaemonState>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let weak: Weak<DaemonState> = Arc::downgrade(state);
    let mut slot = lock(&state.cloud().notice_task);
    if let Some(task) = slot.take() {
        task.abort();
    }
    *slot = Some(runtime.spawn(async move {
        loop {
            let Some(state) = weak.upgrade() else { return };
            if stored_key(&state).is_none() {
                return;
            }
            if let Err(error) = read_notices(&state).await {
                tracing::info!(%error, "could not read the Imperium Cloud notices");
            }
            let wait = state.cloud().timing().notices;
            drop(state);
            tokio::time::sleep(wait).await;
        }
    }));
}

/// One read of `GET /v1/account/notices`: each notice not seen before is announced
/// (`cloud.notice`), and the list is kept for `cloud.status`.
pub(super) async fn read_notices(state: &Arc<DaemonState>) -> Result<(), String> {
    let Some(key) = stored_key(state) else {
        return Ok(());
    };
    let origin = gateway(state)?;
    let url = format!("{origin}{}", routes::NOTICES);
    let (status, body) = with_key(http()?.get(&url), &key).await?;
    if status != 200 {
        return Err(gateway_refusal(status));
    }
    let list: NoticeList = serde_json::from_str(&body)
        .map_err(|_| "Imperium Cloud sent notices this daemon cannot read".to_string())?;
    let file = notices_file(state);
    let mut seen: SeenNotices = read_json(&file).unwrap_or_default();
    let wire: Vec<CloudNotice> = list
        .notices
        .iter()
        .map(|notice| CloudNotice {
            id: notice.id.clone(),
            kind: serde_json::to_value(notice.kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_else(|| "other".into()),
            message: redact(&notice.message).into_owned(),
            created_at: notice.created_at.clone(),
            portal_url: notice.portal_url.clone(),
        })
        .collect();
    let mut changed = false;
    // Oldest first, so they arrive in the order they happened.
    for notice in wire.iter().rev() {
        if !seen.seen.contains(&notice.id) {
            tracing::info!(kind = %notice.kind, "a new Imperium Cloud security notice");
            state.announce(CLOUD_NOTICE, notice);
            seen.seen.push(notice.id.clone());
            changed = true;
        }
    }
    *lock(&state.cloud().notices) = wire;
    if changed {
        let excess = seen.seen.len().saturating_sub(MAX_SEEN);
        seen.seen.drain(..excess);
        write_json(&file, &seen)?;
    }
    Ok(())
}

/// At daemon start: the notice reader when signed in, and the retries of queued revocations.
pub(crate) fn start(state: &Arc<DaemonState>) {
    if stored_key(state).is_some() {
        start_notices(state);
    }
    if !pending_revocations(&secrets(state)).is_empty() {
        start_revoker(state);
    }
}
