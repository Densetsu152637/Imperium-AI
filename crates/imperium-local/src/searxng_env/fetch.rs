//! Downloads: the hosts the install may reach, and digests of what is downloaded.

use futures_util::StreamExt;
use imperium_api::encoding::hex;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

/// The API the source archive is read from.
pub const GITHUB_API: &str = "https://api.github.com";
/// Where uv's release files have their fixed addresses.
pub(super) const GITHUB: &str = "https://github.com";
/// Hosts a download may be served from, redirects included.
pub const DOWNLOAD_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
pub(super) const USER_AGENT: &str = concat!("imperium/", env!("CARGO_PKG_VERSION"));
/// Downloads a file.
pub trait Fetch {
    /// Saves `url` to `file`; `accept` is the `Accept` header.
    fn get(&self, url: &str, accept: &str, file: &Path) -> Result<(), String>;
}

/// Whether `url` is an `https` address on one of [`DOWNLOAD_HOSTS`].
pub fn download_host_ok(url: &str) -> bool {
    url.strip_prefix("https://").is_some_and(|rest| {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        DOWNLOAD_HOSTS.contains(&host)
    })
}

/// The real [`Fetch`]: GitHub's hosts only, redirects included. Call it from a thread that may
/// block (`spawn_blocking`), never from async code.
pub struct HttpFetch {
    client: reqwest::Client,
    handle: tokio::runtime::Handle,
}

impl HttpFetch {
    pub fn new(handle: tokio::runtime::Handle) -> Result<Self, String> {
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if download_host_ok(attempt.url().as_str()) {
                attempt.follow()
            } else {
                attempt.error("redirected to a host the install does not use")
            }
        });
        let client = reqwest::Client::builder()
            .redirect(policy)
            .timeout(Duration::from_secs(30 * 60))
            .build()
            .map_err(|error| error.to_string())?;
        Ok(HttpFetch { client, handle })
    }
}

impl Fetch for HttpFetch {
    fn get(&self, url: &str, accept: &str, file: &Path) -> Result<(), String> {
        self.handle.block_on(async {
            let request = self
                .client
                .get(url)
                .header("Accept", accept)
                .header("User-Agent", USER_AGENT);
            let response = crate::runtime::github::send(request).await?;
            let mut out = std::fs::File::create(file).map_err(|error| error.to_string())?;
            let mut body = response.bytes_stream();
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(|error| error.to_string())?;
                out.write_all(&chunk).map_err(|error| error.to_string())?;
            }
            Ok(())
        })
    }
}

pub(super) fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

pub(super) fn sha256_text(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

// ---- the plan and what the user is shown -----------------------------------------------------
