use super::*;

/// Where llama.cpp's releases are read from.
pub const GITHUB_API: &str = "https://api.github.com";
/// The repository llama.cpp publishes its builds from.
pub const LLAMA_CPP_REPOSITORY: &str = "ggml-org/llama.cpp";
pub(super) const USER_AGENT: &str = concat!("imperium/", env!("CARGO_PKG_VERSION"));

/// The llama.cpp release installed, pinned in `runtimes/llama-cpp.env`.
pub fn llama_cpp_ref() -> &'static str {
    include_str!("../../../../runtimes/llama-cpp.env")
        .lines()
        .find_map(|line| line.strip_prefix("LLAMA_CPP_REF="))
        .map(str::trim)
        .expect("runtimes/llama-cpp.env sets LLAMA_CPP_REF")
}

/// The folder name an installed build lives in.
pub fn archive_name(pack: &str) -> String {
    format!("imperium-runtime-llama.cpp-{pack}")
}

/// The folder a build (`<os>-<arch>-<backend>`) of the pinned release is installed in.
pub fn pack_dir(data_dir: &Path, pack: &str) -> PathBuf {
    pack_dir_in(data_dir, llama_cpp_ref(), pack)
}

/// The folder a build of `release` (such as `b12900`) is installed in.
pub fn pack_dir_in(data_dir: &Path, release: &str, pack: &str) -> PathBuf {
    release_root(data_dir, release).join(archive_name(pack))
}

pub(super) fn release_root(data_dir: &Path, release: &str) -> PathBuf {
    releases_root(data_dir).join(release)
}

/// The folder holding one folder per installed llama.cpp release.
pub fn releases_root(data_dir: &Path) -> PathBuf {
    data_dir.join("runtimes").join("llama.cpp")
}

/// The build number of a release ref such as `b12180`.
pub fn ref_build(reference: &str) -> Option<u64> {
    reference.strip_prefix('b')?.parse().ok()
}

/// Whether `reference` is a llama.cpp release ref of the plain form `b<digits>`: the only form
/// used as a folder name, so nothing else (a path, `b+5`) is ever joined onto a path.
pub fn valid_ref(reference: &str) -> bool {
    reference.strip_prefix('b').is_some_and(|digits| {
        !digits.is_empty() && digits.len() <= 9 && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// Which installed release new loads use, kept in `active.json` beside the releases: the one a
/// first install or an update switched to, and the one before it (kept for rollback, so at most
/// two builds stay installed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Active {
    pub release: String,
    #[serde(default)]
    pub previous: Option<String>,
}

pub(super) fn active_path(data_dir: &Path) -> PathBuf {
    releases_root(data_dir).join("active.json")
}

/// The release in use and the one kept before it; `None` before the first switch, or when the
/// file is unreadable or names something that is not a release ref.
pub fn read_active(data_dir: &Path) -> Option<Active> {
    let text = std::fs::read_to_string(active_path(data_dir)).ok()?;
    let active: Active = serde_json::from_str(&text).ok()?;
    (valid_ref(&active.release) && active.previous.as_deref().is_none_or(valid_ref))
        .then_some(active)
}

/// Switches new loads to the installed `release`, keeps the one used before as `previous`, and
/// deletes every other installed release (never more than two builds stay). The files of a
/// build still in use (a model loaded from it, on Windows) are left for a later try.
pub fn activate(data_dir: &Path, release: &str) -> std::io::Result<()> {
    if !valid_ref(release) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{release} is not a llama.cpp release"),
        ));
    }
    let previous = match read_active(data_dir) {
        Some(old) if old.release != release => Some(old.release),
        Some(old) => old.previous,
        None => installed_refs(data_dir)
            .into_iter()
            .find(|name| name != release),
    }
    .filter(|name| name != release);
    let active = Active {
        release: release.to_string(),
        previous,
    };
    let path = active_path(data_dir);
    std::fs::create_dir_all(releases_root(data_dir))?;
    let temp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(&active).map_err(std::io::Error::other)?;
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, &path)?;
    prune_builds(data_dir);
    Ok(())
}

/// Rolls back (or forward) to the installed `release` (`imperium runtime use --build`): the
/// release must be installed with a `llama-server`.
pub fn use_build(data_dir: &Path, release: &str) -> Result<(), String> {
    if !valid_ref(release) {
        return Err(format!("{release} is not a llama.cpp build such as b12180"));
    }
    let has_server = std::fs::read_dir(release_root(data_dir, release))
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| server_in(&entry.path()).is_file());
    if !has_server {
        let installed = installed_refs(data_dir);
        return Err(format!(
            "{release} is not installed under {} (installed: {})",
            releases_root(data_dir).display(),
            if installed.is_empty() {
                "none".to_string()
            } else {
                installed.join(", ")
            }
        ));
    }
    activate(data_dir, release).map_err(|error| error.to_string())
}

/// Deletes the installed releases other than the one in use and the one kept before it.
pub fn prune_builds(data_dir: &Path) {
    let Some(active) = read_active(data_dir) else {
        return;
    };
    for name in installed_refs(data_dir) {
        if name == active.release || active.previous.as_deref() == Some(name.as_str()) {
            continue;
        }
        match std::fs::remove_dir_all(release_root(data_dir, &name)) {
            Ok(()) => tracing::info!(release = %name, "removed an old llama.cpp build"),
            Err(error) => {
                tracing::debug!(release = %name, %error, "old llama.cpp build not removed yet");
            }
        }
    }
}

/// The build number of the pinned release ([`llama_cpp_ref`]).
pub fn pinned_build() -> Option<u64> {
    ref_build(llama_cpp_ref())
}

/// The releases installed under `data_dir`, newest first.
pub fn installed_refs(data_dir: &Path) -> Vec<String> {
    let mut refs: Vec<String> = std::fs::read_dir(releases_root(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| ref_build(name).is_some())
        .collect();
    refs.sort_by_key(|name| std::cmp::Reverse(ref_build(name)));
    refs
}

/// The release a `llama-server` installed under `data_dir` belongs to, such as `b12180`;
/// `None` for one installed elsewhere.
pub fn installed_ref(data_dir: &Path, server: &Path) -> Option<String> {
    let rest = server.strip_prefix(releases_root(data_dir)).ok()?;
    let first = rest.components().next()?;
    Some(first.as_os_str().to_string_lossy().into_owned())
}

/// The earlier releases to delete: with the pinned release `current` not yet proven
/// (`current_started` false: it has not loaded a model), every one but the newest earlier
/// release, which stays as the fallback; once it has, every earlier one. Later releases (from
/// a newer Imperium run before) are left alone.
pub fn refs_to_remove(installed: &[String], current: &str, current_started: bool) -> Vec<String> {
    let current_build = ref_build(current).unwrap_or(u64::MAX);
    let mut earlier: Vec<&String> = installed
        .iter()
        .filter(|name| ref_build(name).is_some_and(|build| build < current_build))
        .collect();
    earlier.sort_by_key(|name| std::cmp::Reverse(ref_build(name)));
    let keep = usize::from(!current_started);
    earlier.into_iter().skip(keep).cloned().collect()
}

/// Deletes the earlier releases [`refs_to_remove`] names; a build whose files are in use
/// (a model still loaded from it, on Windows) is left for a later try.
pub fn remove_earlier_releases(data_dir: &Path, current_started: bool) {
    let installed = installed_refs(data_dir);
    let kept = read_active(data_dir);
    for old in refs_to_remove(&installed, llama_cpp_ref(), current_started) {
        // The build in use and the one kept for rollback stay, whatever their age.
        if kept.as_ref().is_some_and(|kept| {
            kept.release == old || kept.previous.as_deref() == Some(old.as_str())
        }) {
            continue;
        }
        let dir = releases_root(data_dir).join(&old);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => tracing::info!(release = %old, "removed an earlier llama.cpp build"),
            Err(error) => {
                tracing::debug!(release = %old, %error, "earlier llama.cpp build not removed yet");
            }
        }
    }
}
