//! Account status, spending limits, top-ups and usage.

use super::*;

/// `cloud.status`.
pub(crate) fn status(state: &DaemonState) -> CloudStatusResult {
    let key = stored_key(state);
    let account: Option<AccountRecord> = key.as_ref().and_then(|_| read_json(&account_file(state)));
    CloudStatusResult {
        signed_in: key.is_some(),
        account: account.as_ref().map(|account| CloudAccount {
            email: account.email.clone(),
            provider: account.provider.clone(),
        }),
        key_hint: key.as_ref().map(ApiKey::to_string),
        revocation_pending: secrets(state)
            .load(CloudSecret::PendingRevocation)
            .ok()
            .flatten()
            .is_some(),
        limits: limits(state),
        notices: lock(&state.cloud().notices).clone(),
    }
}

/// The local caps recorded in `<data>/cloud/limits.json` (none when there is no file).
pub(crate) fn limits(state: &DaemonState) -> CloudLimits {
    read_json(&limits_file(state)).unwrap_or_default()
}

/// Whether `next` raises any cap of `current`: a larger amount, a cap removed, or the local API
/// allowed. A call that raises one is a raise as a whole.
pub(crate) fn raises(current: &CloudLimits, next: &CloudLimits) -> bool {
    let looser = |now: Option<i64>, then: Option<i64>| match (now, then) {
        (Some(_), None) => true,
        (Some(now), Some(then)) => then > now,
        (None, _) => false,
    };
    looser(current.per_session_micro, next.per_session_micro)
        || looser(current.daily_micro, next.daily_micro)
        || looser(current.monthly_micro, next.monthly_micro)
        || (!current.allow_local_api && next.allow_local_api)
}

/// `cloud.set_limits`, after its gate: records `next`. Enforcing the caps (and signing the file)
/// is not built yet.
pub(crate) fn set_limits(state: &DaemonState, next: &CloudLimits) -> Result<(), ErrorObject> {
    for amount in [next.per_session_micro, next.daily_micro, next.monthly_micro]
        .into_iter()
        .flatten()
    {
        if amount < 0 {
            return Err(invalid("a cap is an amount of zero or more"));
        }
    }
    write_json(&limits_file(state), next).map_err(internal)
}

/// `cloud.open_top_up`: the portal's page in the system browser.
pub(crate) fn open_top_up(
    state: &DaemonState,
    params: &CloudOpenTopUpParams,
) -> CloudOpenTopUpResult {
    let url = match params.page {
        CloudPortalPage::TopUp => format!("{PORTAL_URL}/top-up"),
        CloudPortalPage::Subscribe => format!("{PORTAL_URL}/subscribe"),
    };
    let opened = match state.cloud().opener().open(&url) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "could not open the Imperium Cloud portal");
            false
        }
    };
    CloudOpenTopUpResult { url, opened }
}

/// `cloud.usage`: the gateway's charged usage.
pub(crate) async fn usage(
    state: Arc<DaemonState>,
    params: CloudUsageParams,
) -> Result<CloudUsageResult, ErrorObject> {
    let key = stored_key(&state).ok_or_else(|| invalid(NOT_SIGNED_IN))?;
    if let Some((at, asked, answer)) = &*lock(&state.cloud().usage)
        && *asked == params
        && at.elapsed() < USAGE_CACHE
    {
        return Ok(answer.clone());
    }
    for date in [&params.from, &params.to].into_iter().flatten() {
        if !imperium_cloud_client::account::is_date(date) {
            return Err(invalid("dates are YYYY-MM-DD"));
        }
    }
    let group_by = match params.group_by.as_deref() {
        None | Some("model") => UsageGroupBy::Model,
        Some("day") => UsageGroupBy::Day,
        Some("key") => UsageGroupBy::Key,
        Some(other) => {
            return Err(invalid(format!(
                "group_by is model, day or key, not {other:?}"
            )));
        }
    };
    let origin = gateway(&state).map_err(invalid)?;
    let mut query = vec![(
        "group_by",
        serde_json::to_value(group_by)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
    )];
    if let Some(from) = &params.from {
        query.push(("from", from.clone()));
    }
    if let Some(to) = &params.to {
        query.push(("to", to.clone()));
    }
    let url = format!("{origin}{}?{}", routes::USAGE, form(&query));
    let (status, body) = with_key(http().map_err(internal)?.get(&url), &key)
        .await
        .map_err(internal)?;
    if status != 200 {
        return Err(internal(gateway_refusal(status)));
    }
    let report: UsageReport = serde_json::from_str(&body)
        .map_err(|_| internal("Imperium Cloud sent usage this daemon cannot read"))?;
    let answer = CloudUsageResult {
        currency: report.currency.code().to_string(),
        group_by: serde_json::to_value(report.group_by)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        rows: report
            .rows
            .into_iter()
            .map(|row| CloudUsageRow {
                group: row.group,
                requests: row.requests,
                prompt_tokens: row.prompt_tokens,
                completion_tokens: row.completion_tokens,
                charged_micro: row.charged_micro,
                estimated: row.estimated,
            })
            .collect(),
        total_charged_micro: report.total_charged_micro,
        total_charged_display: report.total_charged_display,
    };
    *lock(&state.cloud().usage) = Some((std::time::Instant::now(), params, answer.clone()));
    Ok(answer)
}

/// A sentence for a status the gateway answered an account call with.
pub(super) fn gateway_refusal(status: u16) -> String {
    match status {
        401 => "Imperium Cloud no longer accepts this computer's key (revoked, or unused for 90 \
                days): sign in again"
            .into(),
        429 => "Imperium Cloud asked to slow down; try again shortly".into(),
        _ => format!("Imperium Cloud answered {status}"),
    }
}
