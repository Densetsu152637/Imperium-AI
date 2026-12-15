//! Which `vllm` the daemon starts: a configured command, the managed environment or `PATH`.

use super::plan::{DEFAULT_COMMAND, Mode, valid_image};
use super::record::{Managed, managed, venv_dir, venv_program};
use imperium_config::VllmSettings;
use std::path::Path;
use std::path::PathBuf;

/// What the daemon should start for `vllm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// This executable.
    Command(PathBuf),
    /// A container of this image, started by this `docker`.
    Docker { docker: PathBuf, image: String },
    /// `vllm` at this path inside a WSL2 distribution, started by `wsl.exe` (a Windows daemon).
    Wsl {
        wsl: PathBuf,
        distro: String,
        program: String,
    },
}

/// The `vllm` to start: a `configured` command (`runtime.vllm.command`) that is not empty is the
/// user's choice and wins, `vllm` included, which forces the one on `PATH`; else the managed
/// environment when its executable is there; else `vllm` on `PATH`.
pub fn resolve(data_dir: &Path, configured: &str) -> Launch {
    if !configured.trim().is_empty() {
        return Launch::Command(PathBuf::from(configured));
    }
    match managed(data_dir) {
        Some(Managed {
            mode: Mode::Venv,
            version,
            ..
        }) => {
            let exe = venv_program(&venv_dir(data_dir, &version), "vllm");
            if exe.is_file() {
                return Launch::Command(exe);
            }
        }
        Some(Managed {
            mode: Mode::Docker,
            image: Some(image),
            ..
        }) if valid_image(&image).is_ok() => {
            return Launch::Docker {
                docker: PathBuf::from("docker"),
                image,
            };
        }
        _ => {}
    }
    Launch::Command(PathBuf::from(DEFAULT_COMMAND))
}

/// [`resolve`] for a daemon that may run on Windows (`windows`), where vLLM runs in WSL2: the
/// managed WSL environment when `settings.command` is empty and the record says so, or a command
/// pointing into WSL (`/home/me/venv/bin/vllm`, `\\wsl$\Ubuntu\...`), in the distro the path
/// names, else `runtime.vllm.wsl_distro`, else `default_distro()` (the WSL default). Anything
/// else is [`resolve`]'s answer, which is unusable on Windows (models stay unavailable).
pub fn resolve_for(
    data_dir: &Path,
    settings: &VllmSettings,
    windows: bool,
    default_distro: &dyn Fn() -> Option<String>,
) -> Launch {
    if windows {
        let configured = settings.command.trim();
        if configured.is_empty() {
            if let Some(Managed {
                mode: Mode::Wsl,
                distro: Some(distro),
                venv: Some(venv),
                ..
            }) = managed(data_dir)
            {
                return Launch::Wsl {
                    wsl: PathBuf::from(crate::wsl::WSL_EXE),
                    distro,
                    program: format!("{venv}/bin/vllm"),
                };
            }
        } else if let Some((named, program)) = crate::wsl::command_in_wsl(configured) {
            let chosen = named
                .or_else(|| {
                    Some(settings.wsl_distro.trim().to_string()).filter(|name| !name.is_empty())
                })
                .or_else(default_distro)
                .filter(|name| crate::wsl::valid_distro(name).is_ok());
            if let Some(distro) = chosen {
                return Launch::Wsl {
                    wsl: PathBuf::from(crate::wsl::WSL_EXE),
                    distro,
                    program,
                };
            }
        }
    }
    resolve(data_dir, &settings.command)
}
