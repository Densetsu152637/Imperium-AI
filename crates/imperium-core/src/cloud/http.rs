//! Gateway requests: the origin, the client and the form posts.

use super::*;

/// `<data>/cloud/`.
pub(crate) fn cloud_dir(paths: &imperium_config::Paths) -> PathBuf {
    paths.data_dir().join("cloud")
}

pub(super) fn secrets(state: &DaemonState) -> CloudSecrets {
    CloudSecrets::new(Arc::clone(state.secrets()))
}

/// The gateway's origin (no `/v1`): the `imperium` endpoint's `base_url` when set, else the
/// built-in host, and only when the key may be sent there.
pub(super) fn gateway(state: &DaemonState) -> Result<String, String> {
    let url = state
        .settings()
        .endpoints
        .get(IMPERIUM_ENDPOINT)
        .map(|endpoint| endpoint.base_url.clone())
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(cloud_host::default_base_url);
    cloud_host::check(&url).map_err(|refusal| refusal.message().to_string())?;
    Ok(imperium_cloud_client::origin(&url))
}

/// The HTTP client for the gateway: certificate verification on (the default), no redirects
/// followed (a redirect could carry a request elsewhere), bounded waits.
pub(super) fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("could not set up the HTTP client: {error}"))
}

/// `application/x-www-form-urlencoded` text of `pairs`.
pub(super) fn form(pairs: &[(&str, String)]) -> String {
    use imperium_cloud_client::oauth::percent_encode;
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", percent_encode(name), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Posts a form; the status and body, or why nothing came back. Errors never hold the body.
pub(super) async fn post_form(
    url: &str,
    pairs: &[(&str, String)],
) -> Result<(u16, String), String> {
    let response = http()?
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(form(pairs))
        .send()
        .await
        .map_err(|error| format!("could not reach Imperium Cloud: {}", without_url(&error)))?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    Ok((status, body))
}

/// A request with the device key; the status and body.
pub(super) async fn with_key(
    request: reqwest::RequestBuilder,
    key: &ApiKey,
) -> Result<(u16, String), String> {
    let response = request
        .bearer_auth(key.expose_secret())
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| format!("could not reach Imperium Cloud: {}", without_url(&error)))?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    Ok((status, body))
}

/// A transport error's text without the URL (a query could hold a code).
pub(super) fn without_url(error: &reqwest::Error) -> String {
    let error = error.to_string();
    match error.split_once(" for url (") {
        Some((head, _)) => head.to_string(),
        None => redact(&error).into_owned(),
    }
}

/// The device's name, shown on the consent page (chosen by the device, so not proof of anything).
pub(super) fn device_name() -> String {
    sysinfo::System::host_name()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "this computer".to_string())
}

pub(super) fn provider_name(provider: IdentityProvider) -> String {
    match provider {
        IdentityProvider::Google => "google",
        IdentityProvider::Github => "github",
        IdentityProvider::Microsoft => "microsoft",
        IdentityProvider::Other => "other",
    }
    .to_string()
}

pub(super) fn wire_account(account: &AccountInfo) -> CloudAccount {
    CloudAccount {
        email: account.email.clone(),
        provider: provider_name(account.provider),
    }
}
