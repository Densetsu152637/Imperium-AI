//! The default isolation tier: with `isolation.tier` unset, the daemon probes the OS tier once at
//! start and uses `os` where it works, `policy` with a visible notice where it does not
//! (docs/05-tools-and-isolation.md#isolation-tiers). A tier the user set is kept as written,
//! with no probe.

use std::sync::{Arc, PoisonError};

use imperium_config::Settings;
use imperium_tools::{OsTierUnavailable, Sandbox, Workspace};

use super::DaemonState;

/// How the daemon finds out whether the OS tier runs here ([`imperium_tools::probe_os_tier`]
/// in the daemon; a stand-in in tests).
pub(crate) struct OsTierProbe(Arc<dyn Fn() -> Result<(), OsTierUnavailable> + Send + Sync>);

impl std::fmt::Debug for OsTierProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OsTierProbe")
    }
}

impl DaemonState {
    /// Resolves an unset `isolation.tier` with `probe`, which runs at most once, and only when
    /// the tier is unset; the daemon calls this at start, before any session. With
    /// `isolation.os_backend = "landlock"` the commands would not use the program `probe` tries,
    /// so [`imperium_tools::probe_landlock_tier`] runs in its place. Until it is
    /// called, an unset tier stays at its `policy` placeholder with no notice (settings built
    /// for tests).
    pub fn resolve_isolation_default(
        &self,
        probe: impl Fn() -> Result<(), OsTierUnavailable> + Send + Sync + 'static,
    ) {
        let _ = self.isolation_probe.set(OsTierProbe(Arc::new(probe)));
        let mut lock = self
            .settings
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let mut settings = (**lock).clone();
        self.resolve_isolation(&mut settings);
        *lock = Arc::new(settings);
    }

    /// Puts the resolved default into `settings` when no layer sets the tier, and records why
    /// the OS tier is not used when it is not.
    pub(crate) fn resolve_isolation(&self, settings: &mut Settings) {
        let fallback = match self.isolation_probe.get() {
            Some(probe) if settings.isolation.tier_unset => {
                let result = self.isolation_probed.get_or_init(|| {
                    let result = if settings.isolation.os_backend == "landlock" {
                        imperium_tools::probe_landlock_tier(settings.isolation.network)
                    } else {
                        (probe.0)()
                    };
                    match &result {
                        Ok(()) => tracing::info!(
                            "isolation.tier is not set: commands run in the OS sandbox (os)"
                        ),
                        Err(reason) => tracing::warn!(
                            %reason,
                            "isolation.tier is not set and the OS sandbox is not available here: \
                             commands run with your own rights (policy)"
                        ),
                    }
                    result
                });
                match result {
                    Ok(()) => {
                        settings.isolation.tier = "os".into();
                        None
                    }
                    Err(reason) => {
                        settings.isolation.tier = "policy".into();
                        Some(reason.clone())
                    }
                }
            }
            _ => None,
        };
        *self
            .isolation_fallback
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = fallback;
    }

    /// Why commands run in the `policy` tier by default rather than the OS tier, when that is
    /// the case: `None` when the OS tier is the default or the user chose the tier.
    pub fn isolation_fallback(&self) -> Option<OsTierUnavailable> {
        self.isolation_fallback
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The notice a session on `workspace` shows: only when its commands run on this machine
    /// in the `policy` tier because the default fell back to it. A session whose environment
    /// asked for a stricter tier, a remote runtime's, and an evaluation session's (its commands
    /// run only in a throwaway sandbox) show none.
    pub(crate) fn isolation_notice(&self, workspace: &Workspace) -> Option<String> {
        if *workspace.sandbox() != Sandbox::Policy
            || workspace.runtime().is_some()
            || !workspace.host_processes_allowed()
        {
            return None;
        }
        self.isolation_fallback().map(|reason| reason.notice())
    }
}
