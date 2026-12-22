//! The pinned release and the setup plan: mode, version, image and the pip requirements.

use imperium_config::VllmSettings;
use serde::Deserialize;
use serde::Serialize;

/// The command name used when the user has not chosen one.
pub const DEFAULT_COMMAND: &str = "vllm";
pub(super) fn pinned(key: &str) -> &'static str {
    include_str!("../../../../runtimes/vllm.env")
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
        .unwrap_or_else(|| panic!("runtimes/vllm.env sets {key}"))
}

/// The vLLM release installed, pinned in `runtimes/vllm.env`.
pub fn pinned_version() -> &'static str {
    pinned("VLLM_VERSION")
}

/// The Docker image used, pinned in `runtimes/vllm.env`.
pub fn pinned_image() -> &'static str {
    pinned("VLLM_DOCKER_IMAGE")
}

/// The Python the virtual environment is made with.
pub fn pinned_python() -> &'static str {
    pinned("VLLM_PYTHON")
}

/// How vLLM is provided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Venv,
    Docker,
    /// A virtual environment inside a WSL2 distribution, for a Windows daemon.
    Wsl,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Venv => "venv",
            Mode::Docker => "docker",
            Mode::Wsl => "wsl",
        }
    }

    /// Whether this mode may be set up or started by a daemon in server mode (`server`,
    /// `daemon.server`): Docker mode starts sibling containers through the Docker socket, which
    /// is root on the host, so a server refuses it ([`DOCKER_ON_SERVER`]).
    pub fn allowed(self, server: bool) -> Result<(), String> {
        if server && self == Mode::Docker {
            Err(DOCKER_ON_SERVER.to_string())
        } else {
            Ok(())
        }
    }
}

/// Why Docker mode is refused in server mode.
pub const DOCKER_ON_SERVER: &str = "vLLM in Docker is unavailable on a server (daemon.server): it \
     needs the Docker socket, which is root on the host; run vLLM as its own compose service \
     (docker-compose.vllm.yml) or in a virtual environment instead";

/// What the user asked to set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub mode: Mode,
    pub version: String,
    pub image: String,
    pub python: String,
    /// The WSL2 distribution, in WSL mode: `runtime.vllm.wsl_distro` when set, else chosen by
    /// the caller (the default distro) before [`setup`].
    pub distro: Option<String>,
}

impl Plan {
    /// A plan from the settings (`runtime.vllm.version`, `runtime.vllm.docker_image`), or the
    /// pinned values where they are empty; `version` overrides the setting.
    pub fn new(mode: Mode, settings: &VllmSettings, version: Option<&str>) -> Result<Self, String> {
        let pick = |chosen: Option<&str>, setting: &str, pinned: &str| {
            chosen
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .or_else(|| Some(setting.trim()).filter(|text| !text.is_empty()))
                .unwrap_or(pinned)
                .to_string()
        };
        // `--version` is for the virtual environment; the image names a Docker setup's release.
        let version = if mode == Mode::Docker { None } else { version };
        let plan = Plan {
            mode,
            version: pick(version, &settings.version, pinned_version()),
            image: pick(None, &settings.docker_image, pinned_image()),
            python: pinned_python().to_string(),
            distro: Some(settings.wsl_distro.trim())
                .filter(|name| mode == Mode::Wsl && !name.is_empty())
                .map(str::to_string),
        };
        if let Some(distro) = &plan.distro {
            crate::wsl::valid_distro(distro)?;
        }
        valid_version(&plan.version)?;
        valid_image(&plan.image)?;
        Ok(plan)
    }

    /// What setting up costs and needs, one line each, to show before asking.
    pub fn requirements(&self) -> Vec<String> {
        match self.mode {
            Mode::Venv => vec![
                format!(
                    "creates a Python {} environment with vLLM {} (installed by uv from PyPI; uv may also download Python {})",
                    self.python, self.version, self.python
                ),
                "downloads and uses about 10 to 15 GiB of disk: PyTorch, CUDA libraries and vLLM"
                    .into(),
                "needs Linux or WSL2 and an NVIDIA GPU with a CUDA 12 driver; vLLM keeps the \
                 whole model in GPU memory"
                    .into(),
                "needs uv (https://docs.astral.sh/uv/) on PATH".into(),
            ],
            Mode::Wsl => vec![
                format!(
                    "creates a Python {} environment with vLLM {} inside the WSL2 distribution {} \
                     (installed by uv from PyPI; uv may also download Python {})",
                    self.python,
                    self.version,
                    self.distro.as_deref().unwrap_or("(the default one)"),
                    self.python
                ),
                "downloads and uses about 10 to 15 GiB of disk inside the distribution's virtual \
                 disk: PyTorch, CUDA libraries and vLLM"
                    .into(),
                "needs WSL2 and an NVIDIA GPU with a Windows driver that supports WSL (CUDA 12); \
                 vLLM keeps the whole model in GPU memory"
                    .into(),
                "needs uv (https://docs.astral.sh/uv/) installed inside the distribution; \
                 Imperium does not install it"
                    .into(),
                "vLLM listens on 127.0.0.1 inside WSL2 and the daemon reaches it through WSL2's \
                 localhost forwarding"
                    .into(),
            ],
            Mode::Docker => vec![
                format!("pulls the Docker image {}", self.image),
                "downloads and uses about 10 to 20 GiB of disk".into(),
                "needs Linux or WSL2, Docker, and for NVIDIA GPUs the NVIDIA Container Toolkit; \
                 for AMD or Intel set runtime.vllm.docker_image to a build for that GPU"
                    .into(),
            ],
        }
    }
}

/// A vLLM version as pip writes it: letters, digits and `.+!_-`, not starting with `-`.
pub(super) fn valid_version(version: &str) -> Result<(), String> {
    let ok = !version.is_empty()
        && version.len() <= 64
        && !version.starts_with(['-', '.'])
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+!_-".contains(c));
    ok.then_some(())
        .ok_or_else(|| format!("{version:?} is not a vLLM version such as 0.11.0"))
}

/// A Docker image reference: no spaces, not an option, only the characters references use.
pub(super) fn valid_image(image: &str) -> Result<(), String> {
    let ok = !image.is_empty()
        && image.len() <= 200
        && !image.starts_with('-')
        && image
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "./:_@-".contains(c));
    ok.then_some(())
        .ok_or_else(|| format!("{image:?} is not a Docker image such as vllm/vllm-openai:v0.11.0"))
}
