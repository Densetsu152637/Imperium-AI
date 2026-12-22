//! Where the managed environment lives and the `managed.json` record of what was set up.

use super::plan::{Mode, valid_image, valid_version};
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;
use std::path::PathBuf;

/// The folder everything lives in.
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("runtimes").join("vllm")
}

pub(super) fn state_path(data_dir: &Path) -> PathBuf {
    root(data_dir).join("managed.json")
}

/// The virtual environment of `version`.
pub fn venv_dir(data_dir: &Path, version: &str) -> PathBuf {
    root(data_dir).join(version).join("venv")
}

/// A program installed in a virtual environment.
pub fn venv_program(venv: &Path, name: &str) -> PathBuf {
    if cfg!(windows) {
        venv.join("Scripts").join(format!("{name}.exe"))
    } else {
        venv.join("bin").join(name)
    }
}

/// What was set up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Managed {
    pub mode: Mode,
    pub version: String,
    /// The image, in Docker mode.
    #[serde(default)]
    pub image: Option<String>,
    /// The WSL2 distribution, in WSL mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro: Option<String>,
    /// The environment's path inside the distribution, in WSL mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub venv: Option<String>,
}

/// Whether `venv` is the environment setup makes for `version` in WSL: a home folder, then
/// [`crate::wsl::HOME_SUBDIR`], the version and `venv`, so a record edited by hand cannot point
/// a removal or a launch anywhere else.
pub(super) fn valid_wsl_venv(venv: &str, version: &str) -> bool {
    let tail = format!("/{}/{version}/venv", crate::wsl::HOME_SUBDIR);
    crate::wsl::valid_linux_path(venv)
        && venv
            .strip_suffix(&tail)
            .is_some_and(|home| home.starts_with('/') && home != "/")
}

/// The environment's path inside a WSL distribution whose user's home is `home`.
pub(super) fn wsl_venv_path(home: &str, version: &str) -> Result<String, String> {
    let home = home.trim().trim_end_matches('/');
    let venv = format!("{home}/{}/{version}/venv", crate::wsl::HOME_SUBDIR);
    valid_wsl_venv(&venv, version)
        .then_some(venv)
        .ok_or_else(|| format!("{home:?} is not a usable home folder inside the distribution"))
}

/// The folder of one version inside the distribution (what removal deletes).
pub(super) fn wsl_version_dir(venv: &str) -> &str {
    venv.strip_suffix("/venv").unwrap_or(venv)
}

/// The record as written, whatever it says; `None` when there is none or it is unreadable.
pub(super) fn read_record(data_dir: &Path) -> Option<Managed> {
    let text = std::fs::read_to_string(state_path(data_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

/// What is recorded as set up; `None` when nothing is, the record is unreadable, or it names a
/// version or image that could not have been written by setup (a record edited by hand to point
/// out of the managed folder or to inject an option).
pub fn managed(data_dir: &Path) -> Option<Managed> {
    read_record(data_dir).filter(|record| {
        valid_version(&record.version).is_ok()
            && record
                .image
                .as_deref()
                .is_none_or(|image| valid_image(image).is_ok())
            && (record.mode != Mode::Wsl || wsl_record_valid(record))
    })
}

/// A WSL record names a valid distribution and the environment setup makes for its version.
pub(super) fn wsl_record_valid(record: &Managed) -> bool {
    matches!((&record.distro, &record.venv), (Some(distro), Some(venv))
        if crate::wsl::valid_distro(distro).is_ok() && valid_wsl_venv(venv, &record.version))
}

pub(super) fn write_managed(data_dir: &Path, managed: &Managed) -> Result<(), String> {
    let path = state_path(data_dir);
    std::fs::create_dir_all(root(data_dir)).map_err(|error| error.to_string())?;
    let text = serde_json::to_string_pretty(managed).map_err(|error| error.to_string())?;
    // Written whole and renamed, so a reader never sees half of it.
    let temp = path.with_extension("json.tmp");
    imperium_api::fs::replace_file(&path, &temp, text).map_err(|error| error.to_string())
}
