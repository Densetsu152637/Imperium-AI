//! Finding or downloading the `uv` the install uses.

use super::fetch::{GITHUB_API, download_host_ok, sha256_file};
use super::install::{Event, Tools};
use super::plan::{Plan, UvAsset};
use std::path::Path;
use std::path::PathBuf;

/// A program found by walking `dir` at most `depth` folders down.
pub(super) fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_file() && entry.file_name().to_string_lossy() == name {
            return Some(path);
        }
        if depth > 0
            && path.is_dir()
            && let Some(found) = find_file(&path, name, depth - 1)
        {
            return Some(found);
        }
    }
    None
}

pub(super) fn uv_program_name() -> &'static str {
    if cfg!(windows) { "uv.exe" } else { "uv" }
}

/// The folder the pinned uv is unpacked in.
pub fn uv_dir(data_dir: &Path, plan: &Plan) -> PathBuf {
    data_dir.join("runtimes").join("uv").join(&plan.uv_version)
}

/// The pinned uv release, downloaded under `<data>/runtimes/uv/<version>` and checked against both
/// the digest pinned here and the one GitHub publishes. A uv on `PATH` is never used: what runs
/// the install is what was verified. Returns its path.
pub(super) fn provide_uv(
    data_dir: &Path,
    plan: &Plan,
    tools: &Tools<'_>,
    on_event: &mut dyn FnMut(Event),
) -> Result<PathBuf, String> {
    let asset = plan
        .uv_asset
        .as_ref()
        .ok_or("uv publishes no build for this machine; the install cannot run here")?;
    on_event(Event::Step(format!(
        "Downloading uv {} (github.com/astral-sh/uv)",
        plan.uv_version
    )));
    let dir = uv_dir(data_dir, plan);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let result = download_uv(&dir, plan, asset, tools);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

pub(super) fn download_uv(
    dir: &Path,
    plan: &Plan,
    asset: &UvAsset,
    tools: &Tools<'_>,
) -> Result<PathBuf, String> {
    let release_url = format!(
        "{GITHUB_API}/repos/astral-sh/uv/releases/tags/{}",
        plan.uv_version
    );
    if !download_host_ok(&release_url) {
        return Err("uv's release address is not a GitHub address".into());
    }
    let release_file = dir.join("release.json");
    tools
        .fetch
        .get(&release_url, "application/vnd.github+json", &release_file)?;
    let release: serde_json::Value = std::fs::read_to_string(&release_file)
        .map_err(|error| error.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))?;
    let listed = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["name"].as_str() == Some(asset.name.as_str()))
        .ok_or_else(|| format!("uv {} lists no {}", plan.uv_version, asset.name))?;
    let url = listed["url"].as_str().unwrap_or_default();
    let prefix = format!("{GITHUB_API}/repos/astral-sh/uv/releases/assets/");
    let id = url.strip_prefix(prefix.as_str()).unwrap_or_default();
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("{url:?} is not an official uv release asset"));
    }
    // Both sources must agree: the digest pinned here and the one GitHub publishes.
    let published = listed["digest"]
        .as_str()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .map(str::to_ascii_lowercase);
    if published.as_deref() != Some(asset.sha256.as_str()) {
        return Err(format!(
            "uv {}'s {} has the digest {} on GitHub, not the pinned {}; nothing was installed",
            plan.uv_version,
            asset.name,
            published.unwrap_or_else(|| "none".to_string()),
            asset.sha256
        ));
    }
    let archive = dir.join(&asset.name);
    tools.fetch.get(url, "application/octet-stream", &archive)?;
    let actual = sha256_file(&archive).map_err(|error| error.to_string())?;
    if actual != asset.sha256 {
        return Err(format!(
            "the downloaded {} has the digest {actual}, not the pinned {}; nothing was installed",
            asset.name, asset.sha256
        ));
    }
    crate::runtime::extract(&archive, dir).map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_file(&release_file);
    find_file(dir, uv_program_name(), 3).ok_or_else(|| format!("{} holds no uv", asset.name))
}
