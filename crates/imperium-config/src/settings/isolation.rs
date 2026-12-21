use super::*;

/// Where agents' commands run (see docs/05-tools-and-isolation.md#isolation-tiers).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct IsolationSettings {
    /// `policy` (tier 0), `os` (tier 1), or `container` (tier 2). Unset in every layer (see
    /// [`Self::tier_unset`]), the daemon resolves it at start: `os` where the OS tier's probe
    /// passes, else `policy` with a notice in each session.
    pub tier: String,
    /// No configuration layer sets `tier`: the value above is only the built-in placeholder,
    /// which the daemon replaces with the probed default. Set by [`crate::Config::settings`];
    /// settings built any other way count as set, so nothing but a loaded configuration is
    /// ever probed.
    #[serde(skip)]
    pub tier_unset: bool,
    /// What the OS tier (`os`) uses on Linux: `bwrap` (bubblewrap, the default) or `landlock`
    /// (the process restricts its own file and TCP access; works inside a container under
    /// Docker's default profiles, where bubblewrap does not). Ignored on macOS and by the other
    /// tiers.
    pub os_backend: String,
    pub container_runtime: String,
    pub container_image: String,
    /// Whether sandboxed and container commands may use the network.
    pub network: bool,
}

impl Default for IsolationSettings {
    fn default() -> Self {
        IsolationSettings {
            tier: "policy".into(),
            tier_unset: false,
            os_backend: "bwrap".into(),
            container_runtime: "docker".into(),
            container_image: "ubuntu:24.04".into(),
            network: true,
        }
    }
}

/// When the machine counts as `quiet`, `busy`, or `saturated` for autonomous work: sessions a
/// schedule or a project agent started defer to the user's own sessions (see docs/14).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct LoadSettings {
    /// How often (seconds) the daemon looks at the machine.
    pub sample_s: u64,
    /// How long (seconds) the machine must look calmer before the level drops, so a pause
    /// between two of the user's messages does not count as quiet.
    pub settle_s: u64,
    /// Overall CPU use (percent) at which the machine is busy.
    pub busy_cpu_pct: f32,
    /// Overall CPU use (percent) at which it is saturated.
    pub saturated_cpu_pct: f32,
    /// Available memory (MiB) below which the machine is busy. Keep it below
    /// `runtime.llamacpp.ram_headroom_mb`: placing models leaves that much free, so a machine
    /// with models loaded to the budget sits near it all day and would never be quiet.
    pub busy_free_ram_mb: u64,
    /// Available memory (MiB) below which it is saturated.
    pub saturated_free_ram_mb: u64,
    /// Local models swapped out in the last minute at which the machine is saturated.
    pub saturated_swaps_per_min: u32,
    /// Minutes after an interactive session last used a local model during which background
    /// work may not swap that model out.
    pub interactive_hold_min: u64,
}

impl Default for LoadSettings {
    fn default() -> Self {
        LoadSettings {
            sample_s: 5,
            settle_s: 60,
            busy_cpu_pct: 70.0,
            saturated_cpu_pct: 95.0,
            busy_free_ram_mb: 1024,
            saturated_free_ram_mb: 512,
            saturated_swaps_per_min: 3,
            interactive_hold_min: 5,
        }
    }
}
