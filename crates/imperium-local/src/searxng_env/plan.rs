//! The plan for an install and the offer made to the user before it.

use super::layout::root;
use super::pins::{
    LICENCE, SOURCE, commit12, default_engines, pinned, pinned_archive_sha256, pinned_commit,
    pinned_python, refused_engines, uv_sha256, uv_target,
};
use super::uv::uv_dir;
use serde::Serialize;
use std::path::Path;

/// A uv release asset for this machine and the digest it must have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UvAsset {
    pub name: String,
    pub sha256: String,
}

/// What the user approved: exactly the pinned commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub commit: String,
    pub archive_sha256: String,
    pub python: String,
    pub uv_version: String,
    /// `None` where uv publishes no build for this machine.
    pub uv_asset: Option<UvAsset>,
}

impl Plan {
    /// The plan for the pinned commit. `commit` is what the caller asked for, or what the user
    /// saw in the prompt: it must be the pin, so the approval is for exactly what is installed.
    pub fn new(commit: Option<&str>) -> Result<Self, String> {
        let pin = pinned_commit();
        if let Some(asked) = commit.map(str::trim).filter(|text| !text.is_empty())
            && asked != pin
        {
            return Err(format!(
                "this Imperium installs SearXNG {}, not {}: look at what it downloads again \
                 before approving",
                commit12(pin),
                commit12(asked)
            ));
        }
        let uv_version = pinned("UV_VERSION");
        let uv_asset = uv_target().and_then(|target| {
            let extension = if target.contains("windows") {
                "zip"
            } else {
                "tar.gz"
            };
            Some(UvAsset {
                name: format!("uv-{target}.{extension}"),
                sha256: uv_sha256(target)?.to_string(),
            })
        });
        Ok(Plan {
            commit: pin.to_string(),
            archive_sha256: pinned_archive_sha256().to_string(),
            python: pinned_python().to_string(),
            uv_version: uv_version.to_string(),
            uv_asset,
        })
    }
}

/// One download the prompt lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Download {
    pub what: String,
    pub from: String,
    /// An estimate until the install measures it.
    pub approx_mib: u64,
    pub sha256: Option<String>,
}

/// What the prompt shows before the install: every source, size and digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub commit: String,
    pub licence: String,
    pub source: String,
    pub downloads: Vec<Download>,
    pub disk_mib: u64,
    pub destination: String,
    /// `UV_*` and `PIP_*` variables the install ignores (names only).
    pub ignored_environment: Vec<String>,
}

/// The offer for `plan`. The pinned uv is always downloaded, so its resolved path is shown.
pub fn offer(plan: &Plan, data_dir: &Path, ignored: Vec<String>) -> Offer {
    let mut downloads = vec![
        Download {
            what: format!("SearXNG source at {}", commit12(&plan.commit)),
            from: format!(
                "api.github.com/repos/searxng/searxng (tarball of {})",
                plan.commit
            ),
            approx_mib: 10,
            sha256: Some(plan.archive_sha256.clone()),
        },
        Download {
            what: "Python packages (hash-locked wheels)".into(),
            from: "pypi.org, files.pythonhosted.org".into(),
            approx_mib: 60,
            sha256: None,
        },
        Download {
            what: format!(
                "Python {} (only when this machine has none; uv checks it)",
                plan.python
            ),
            from: "github.com/astral-sh/python-build-standalone".into(),
            approx_mib: 30,
            sha256: None,
        },
    ];
    downloads.insert(
        0,
        Download {
            what: format!(
                "uv {} (runs the install; unpacked to {})",
                plan.uv_version,
                uv_dir(data_dir, plan).display()
            ),
            from: "github.com/astral-sh/uv".into(),
            approx_mib: 20,
            sha256: plan.uv_asset.as_ref().map(|asset| asset.sha256.clone()),
        },
    );
    Offer {
        commit: plan.commit.clone(),
        licence: LICENCE.into(),
        source: SOURCE.into(),
        disk_mib: downloads
            .iter()
            .map(|download| download.approx_mib)
            .sum::<u64>()
            * 3,
        downloads,
        destination: root(data_dir).display().to_string(),
        ignored_environment: ignored,
    }
}

// ---- the generated settings ------------------------------------------------------------------

/// What `settings.yml` is generated from.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalSettings {
    /// The engines that are on: SearXNG's `keep_only` allowlist, each switched on.
    pub engines: Vec<String>,
    pub port: u16,
    /// 0 off, 1 moderate, 2 strict.
    pub safe_search: u8,
    pub timeout_s: f64,
}

impl LocalSettings {
    /// The defaults for an instance on `port`.
    pub fn defaults(port: u16) -> Self {
        LocalSettings {
            engines: default_engines(),
            port,
            safe_search: 0,
            timeout_s: 3.0,
        }
    }

    /// The file's text. It refuses an engine that handles a challenge page, an engine name that
    /// could break out of its line, and settings out of range. Nothing is written to it that
    /// could change where the instance listens or which URLs it fetches.
    pub fn yaml(&self) -> Result<String, String> {
        let refused = refused_engines();
        if self.engines.is_empty() {
            return Err("no engine is on".into());
        }
        for name in &self.engines {
            let plain = !name.is_empty()
                && name.len() <= 80
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '+'));
            if !plain {
                return Err(format!("{name:?} is not an engine name"));
            }
            if refused.contains(name) {
                return Err(format!(
                    "{name} solves a challenge page to get its results; Imperium never gets past \
                     bot protection, so it cannot be turned on"
                ));
            }
        }
        if self.safe_search > 2 {
            return Err("safe_search is 0 (off), 1 (moderate) or 2 (strict)".into());
        }
        if !(0.5..=30.0).contains(&self.timeout_s) {
            return Err("the timeout is between 0.5 and 30 seconds".into());
        }
        let quote = |name: &String| serde_json::to_string(name).unwrap_or_default();
        let keep: String = self
            .engines
            .iter()
            .map(|name| format!("      - {}\n", quote(name)))
            .collect();
        let on: String = self
            .engines
            .iter()
            .map(|name| format!("  - name: {}\n    disabled: false\n", quote(name)))
            .collect();
        Ok(format!(
            "# Generated by Imperium at every start; edits are overwritten.\n\
             use_default_settings:\n  engines:\n    keep_only:\n{keep}\
             general:\n  debug: false\n  enable_metrics: false\n\
             server:\n  bind_address: \"127.0.0.1\"\n  port: {port}\n  limiter: false\n  \
             public_instance: false\n  image_proxy: false\n  method: GET\n\
             search:\n  safe_search: {safe}\n  autocomplete: \"\"\n  favicon_resolver: \"\"\n  \
             formats: [json]\n\
             valkey:\n  url: false\n\
             # `plugins` replaces upstream's whole default list. The default tracker_url_remover\n\
             # plugin fetches ClearURLs rules from a CDN when it starts, so none is loaded: the\n\
             # instance only ever contacts the engines that are on.\n\
             plugins: {{}}\n\
             outgoing:\n  request_timeout: {timeout:?}\n  max_request_timeout: {max:?}\n  \
             useragent_suffix: \"\"\n\
             engines:\n{on}",
            port = self.port,
            safe = self.safe_search,
            timeout = self.timeout_s,
            max = self.timeout_s.max(8.0),
        ))
    }
}

// ---- the smoke test --------------------------------------------------------------------------
