use super::*;

/// Where the `llama-server` in use comes from.
pub const SOURCE_CUSTOM: &str = "custom";
pub const SOURCE_PACK: &str = "pack";
pub const SOURCE_DETECTED: &str = "detected";

/// The `llama-server` to load models with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// [`SOURCE_CUSTOM`], [`SOURCE_PACK`], or [`SOURCE_DETECTED`].
    pub source: &'static str,
    /// The installed build (or the one to install), such as `windows-x64-cuda13`.
    pub pack: String,
    pub server: PathBuf,
    /// The check made while choosing a found server; `None` when no check was needed.
    pub check: Option<RuntimeCheck>,
}

impl Resolved {
    /// The label the daemon shows for the server: the build, or `custom` or `detected`.
    pub fn label(&self) -> String {
        match self.source {
            SOURCE_PACK => self.pack.clone(),
            source => source.to_string(),
        }
    }
}

/// The `llama-server` to use: [`server_path`] when that is a custom path or an installed
/// build, otherwise the best `llama-server` found on this machine ([`detect`]); when there is
/// none, the build's missing path.
pub async fn resolve(
    settings: &LlamaCppSettings,
    roots: &Roots,
    hardware: &Hardware,
    home: Option<&Path>,
) -> Resolved {
    let (pack, server) = server_path(settings, roots, hardware);
    if pack == SOURCE_CUSTOM {
        return Resolved {
            source: SOURCE_CUSTOM,
            pack: pack_for(&settings.backend, hardware),
            server,
            check: None,
        };
    }
    if settings.find_existing
        && !server.is_file()
        && let Some((found, check)) = detect(runtime_check::find_existing(home), hardware).await
    {
        return Resolved {
            source: SOURCE_DETECTED,
            pack,
            server: found,
            check: Some(check),
        };
    }
    Resolved {
        source: SOURCE_PACK,
        pack,
        server,
        check: None,
    }
}

/// The best of `candidates`: each is checked, those that do not start or lack a flag Imperium
/// passes are dropped, and of the rest [`best_found`] picks.
pub async fn detect(
    candidates: Vec<PathBuf>,
    hardware: &Hardware,
) -> Option<(PathBuf, RuntimeCheck)> {
    let mut usable = Vec::new();
    for candidate in candidates {
        let check = runtime_check::check(&candidate, hardware).await;
        if !check.runs {
            tracing::debug!(server = %candidate.display(), "found llama-server does not start");
            continue;
        }
        match runtime_check::missing_flags(&candidate).await {
            Some(missing) if missing.is_empty() => usable.push((candidate, check)),
            missing => {
                tracing::info!(
                    server = %candidate.display(),
                    ?missing,
                    "found llama-server is too old to use"
                );
            }
        }
    }
    let best = best_found(&usable, hardware)?;
    Some(usable.swap_remove(best))
}

/// Which of the usable servers found to use: one that sees the GPU through the backend that
/// suits `hardware` (CUDA on an NVIDIA GPU, Metal on Apple Silicon), then one that sees a GPU
/// otherwise, then one that could not say, then one that sees none; among equals the newest
/// build (by its `--version` build number), then the first found.
pub fn best_found(found: &[(PathBuf, RuntimeCheck)], hardware: &Hardware) -> Option<usize> {
    let family = device_family(hardware.backend_chain()[0]);
    let rank = |check: &RuntimeCheck| match check.gpu_visible {
        Some(true)
            if family.is_some_and(|family| {
                check.devices.iter().any(|device| {
                    device.is_gpu() && device.id.to_ascii_uppercase().starts_with(family)
                })
            }) =>
        {
            0
        }
        Some(true) => 1,
        None => 2,
        Some(false) => 3,
    };
    found
        .iter()
        .enumerate()
        .min_by_key(|(index, (_, check))| {
            (
                rank(check),
                std::cmp::Reverse(build_number(check.version.as_deref())),
                *index,
            )
        })
        .map(|(index, _)| index)
}

/// The prefix of the `--list-devices` ids a backend's GPUs have (`CUDA0`, `MTL0`, `Vulkan0`,
/// `ROCm0`); `None` for the CPU.
pub(super) fn device_family(backend: &str) -> Option<&'static str> {
    match backend {
        "cuda12" | "cuda13" => Some("CUDA"),
        "metal" => Some("MTL"),
        "vulkan" => Some("VULKAN"),
        "rocm" => Some("ROCM"),
        _ => None,
    }
}

/// The llama.cpp build number in a `--version` line, in either form it has had: the older
/// `version: 6000 (58670d1)` (or `version: b6000 (...)`) and the semver one,
/// `version: 1.1.0-dev (build 12823, commit 3ab385146)`. Comparable with a release ref's
/// ([`ref_build`]).
pub fn build_number(version: Option<&str>) -> Option<u64> {
    let text = version?.trim().strip_prefix("version:")?.trim();
    let named = text.split_once("(build ").map(|(_, rest)| {
        rest.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
    });
    if let Some(build) = named.and_then(|digits| digits.parse().ok()) {
        return Some(build);
    }
    let word = text.split_whitespace().next()?;
    word.strip_prefix('b').unwrap_or(word).parse().ok()
}

/// Whether llama.cpp's build for this machine should be offered for download (the daemon never
/// downloads it without the user's approval).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoInstall {
    /// Keep the `llama-server` in use (or the lack of one).
    Keep,
    /// No usable `llama-server` is there: install the build.
    Missing,
    /// The one found runs on the CPU only although this machine has a GPU a build supports:
    /// install the GPU build instead.
    CpuOnly,
    /// The build in use was installed for an earlier release than Imperium now pins: install
    /// the pinned one (the earlier one stays in use until it is in place).
    Outdated,
}

impl AutoInstall {
    pub fn installs(self) -> bool {
        self != AutoInstall::Keep
    }
}

/// Whether to offer llama.cpp's build for download, from what [`resolve`] chose
/// (`installed_ref`: the release of the build in use when it is one installed under the data
/// folder, [`installed_ref`]): never for a custom `llama-server`, with
/// `runtime.llamacpp.auto_install` off, or once an installation has been tried since the
/// daemon started (`tried`; a failed one is retried only from the app or
/// `imperium runtime install`). Otherwise when nothing usable is installed or found, when the
/// installed build is for an earlier release than the pinned one, or when the server found runs
/// on the CPU only on a machine whose build of choice ([`pack_for`]) is a GPU one.
pub fn auto_install(
    settings: &LlamaCppSettings,
    resolved: &Resolved,
    installed_ref: Option<&str>,
    hardware: &Hardware,
    tried: bool,
) -> AutoInstall {
    if resolved.source == SOURCE_CUSTOM || !settings.auto_install || tried {
        return AutoInstall::Keep;
    }
    if !resolved.server.is_file() {
        return AutoInstall::Missing;
    }
    if resolved.source == SOURCE_PACK
        && installed_ref.is_some_and(|release| ref_build(release) < pinned_build())
    {
        return AutoInstall::Outdated;
    }
    let wants_gpu = !pack_for(&settings.backend, hardware).ends_with("-cpu");
    let cpu_only = resolved
        .check
        .as_ref()
        .is_some_and(|check| check.gpu_visible == Some(false));
    if resolved.source == SOURCE_DETECTED && wants_gpu && cpu_only {
        AutoInstall::CpuOnly
    } else {
        AutoInstall::Keep
    }
}
