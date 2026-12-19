//! URL checks and the HTTP helpers every request goes through.

use super::{MAX_BODY, OAuthError, REQUEST_TIMEOUT, fail};
use reqwest::Url;
use serde_json::Value;
use std::net::IpAddr;

pub(super) fn host_ip(url: &Url) -> Option<IpAddr> {
    url.host_str()?.trim_matches(['[', ']']).parse().ok()
}

/// Loopback, private, link-local, unspecified, broadcast, `0.0.0.0/8` and shared (CGNAT,
/// `100.64.0.0/10`) IPv4 addresses.
pub(super) fn local_v4(ip: std::net::Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || octets[0] == 0
        || (octets[0] == 100 && octets[1] & 0xc0 == 0x40)
}

pub(super) fn is_loopback(url: &Url) -> bool {
    url.host_str() == Some("localhost") || host_ip(url).is_some_and(|ip| ip.is_loopback())
}

/// Loopback, private, link-local or unspecified addresses (and `localhost`).
pub(super) fn is_local(url: &Url) -> bool {
    if url.host_str() == Some("localhost") {
        return true;
    }
    match host_ip(url) {
        Some(IpAddr::V4(ip)) => local_v4(ip),
        Some(IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            // An IPv4 address written as IPv6 (`::ffff:7f00:1`) is judged as the IPv4 address.
            ip.to_ipv4_mapped().is_some_and(local_v4)
                || ip.is_loopback()
                || ip.is_unspecified()
                || first & 0xfe00 == 0xfc00
                || first & 0xffc0 == 0xfe80
        }
        None => false,
    }
}

/// Parses `text` and accepts only `https`, or `http` to a loopback host when the server being
/// signed in to is itself local (`public` is false: development and tests), without credentials
/// in the URL. When the server is public, an address that points at the local machine or a
/// private network is refused too, so a public server cannot aim Imperium at one.
pub(super) fn secure_url(text: &str, what: &str, public: bool) -> Result<Url, OAuthError> {
    let url = Url::parse(text)
        .map_err(|error| OAuthError(format!("{what} ({text}) is not a URL: {error}")))?;
    let scheme_ok =
        url.scheme() == "https" || (url.scheme() == "http" && !public && is_loopback(&url));
    if !scheme_ok {
        return fail(format!("{what} ({text}) must use https"));
    }
    if public && is_local(&url) {
        return fail(format!(
            "{what} ({text}) is a local or private address, which a public server may not name"
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return fail(format!("{what} ({text}) must not carry credentials"));
    }
    Ok(url)
}

pub(super) fn origin_of(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// The resource indicator for a server URL: the URL without a fragment or a bare trailing slash.
pub(super) fn canonical(url: &Url) -> String {
    let mut url = url.clone();
    url.set_fragment(None);
    let mut text = url.to_string();
    if url.path() == "/" && url.query().is_none() && text.ends_with('/') {
        text.pop();
    }
    text
}

/// `<origin>/.well-known/<suffix><path>`, then without the path (RFC 9728 and RFC 8414).
pub(super) fn well_known(url: &Url, suffix: &str) -> Vec<String> {
    let origin = origin_of(url);
    let path = url.path().trim_end_matches('/');
    let mut found = Vec::new();
    if !path.is_empty() {
        found.push(format!("{origin}/.well-known/{suffix}{path}"));
    }
    found.push(format!("{origin}/.well-known/{suffix}"));
    found
}

pub(super) fn form_body(params: &[(&str, &str)]) -> String {
    let mut url = Url::parse("http://form.invalid/").expect("a constant URL parses");
    url.query_pairs_mut().extend_pairs(params.iter().copied());
    url.query().unwrap_or_default().to_string()
}

pub(super) fn http_client() -> Result<reqwest::Client, OAuthError> {
    // No redirects: an authorization server endpoint that redirects is not followed, so no
    // request body (a code or a token) is ever replayed somewhere else.
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| OAuthError(format!("could not set up HTTP: {error}")))
}

/// The body of a response, refused once it passes [`MAX_BODY`] (checked as it arrives).
pub(super) async fn read_limited(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err("answered with too much data".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub(super) async fn fetch_json(http: &reqwest::Client, url: &str) -> Result<Value, OAuthError> {
    let response = http
        .get(url)
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| OAuthError(format!("could not reach {url}: {error}")))?;
    let status = response.status();
    if !status.is_success() {
        return fail(format!("{url} answered HTTP {status}"));
    }
    let bytes = read_limited(response)
        .await
        .map_err(|error| OAuthError(format!("could not read {url}: {error}")))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| OAuthError(format!("{url} did not answer with JSON: {error}")))
}

/// Text from a server, safe to show: no control characters, at most 200 characters.
pub(super) fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

// ---- the 401 challenge ----
