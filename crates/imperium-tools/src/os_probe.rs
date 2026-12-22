//! Whether the OS isolation tier can run on this machine, for the default tier: when
//! `isolation.tier` is unset the daemon probes once at start and uses `os` where the probe
//! passes, `policy` with a visible notice where it does not (docs/05-tools-and-isolation.md#isolation-tiers).
//!
//! On Linux the probe runs bubblewrap with the same namespaces, binds and mounts a command gets
//! (`--unshare-pid`, `--unshare-net`, a fresh `/proc` and `/dev`, an empty `/tmp`), running
//! `true`; on macOS `sandbox-exec` with a trivial profile. Windows has no OS tier yet. The
//! program is found only at fixed absolute paths ([`sandbox_program`]), never through `PATH` or
//! any environment, and the commands of the OS tier run that same program.

use std::fmt;
use std::path::PathBuf;

/// Why the OS tier is not available here: the reason the notice names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OsTierUnavailable {
    /// Windows has no OS tier yet.
    Windows,
    /// Linux: no root-owned `bwrap` at `/usr/bin/bwrap`, `/bin/bwrap` or `/usr/local/bin/bwrap`.
    BubblewrapMissing,
    /// Linux: bubblewrap could not create its namespaces (unprivileged user namespaces refused,
    /// by a sysctl or an AppArmor rule).
    NamespacesRefused,
    /// macOS: no `/usr/bin/sandbox-exec`.
    SandboxExecMissing,
    /// The probe ran and failed otherwise, with its error.
    ProbeFailed(String),
    /// An operating system with no OS tier at all (neither Linux, macOS nor Windows).
    Unsupported(String),
}

impl OsTierUnavailable {
    /// The notice a session shows when its commands run in the `policy` tier because of this.
    pub fn notice(&self) -> String {
        format!("Commands run with your own rights: the OS sandbox is not available here ({self})")
    }
}

impl fmt::Display for OsTierUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OsTierUnavailable::Windows => write!(f, "Windows"),
            OsTierUnavailable::BubblewrapMissing => write!(f, "bubblewrap missing"),
            OsTierUnavailable::NamespacesRefused => write!(f, "namespaces refused"),
            OsTierUnavailable::SandboxExecMissing => write!(f, "sandbox-exec missing"),
            OsTierUnavailable::ProbeFailed(error) => write!(f, "probe failed: {error}"),
            OsTierUnavailable::Unsupported(os) => write!(f, "no OS sandbox on {os}"),
        }
    }
}

/// The OS sandbox program, where it is installed as a root-owned program at a fixed absolute
/// path: on Linux the first of `/usr/bin/bwrap`, `/bin/bwrap` and `/usr/local/bin/bwrap`, on
/// macOS `/usr/bin/sandbox-exec`. Never looked up through `PATH`: a writable folder early in it
/// would replace the sandbox with a program that confines nothing. The probe and the commands of
/// the OS tier both use it, so the program that was probed is the program that runs.
pub(crate) fn sandbox_program() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        crate::sandbox::trusted_program(&crate::sandbox::BWRAP_PATHS)
    }
    #[cfg(target_os = "macos")]
    {
        crate::sandbox::trusted_program(&crate::sandbox::SANDBOX_EXEC_PATHS)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Probes the OS tier with the sandbox program at its fixed path ([`sandbox_program`]).
pub fn probe_os_tier() -> Result<(), OsTierUnavailable> {
    probe_os_tier_at(sandbox_program())
}

/// Probes the OS tier with `program` as the sandbox program (`None`: not installed): the seam a
/// test uses to take bubblewrap away. Production passes [`sandbox_program`].
pub fn probe_os_tier_at(program: Option<PathBuf>) -> Result<(), OsTierUnavailable> {
    probe(program)
}

#[cfg(target_os = "linux")]
fn probe(program: Option<PathBuf>) -> Result<(), OsTierUnavailable> {
    let bwrap = program.ok_or(OsTierUnavailable::BubblewrapMissing)?;
    let output = std::process::Command::new(bwrap)
        .args(crate::sandbox::probe_bwrap_args())
        .arg("true")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| OsTierUnavailable::ProbeFailed(error.to_string()))?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(classify_bwrap_failure(&error, &output.status.to_string()))
}

#[cfg(target_os = "macos")]
fn probe(program: Option<PathBuf>) -> Result<(), OsTierUnavailable> {
    let sandbox_exec = program.ok_or(OsTierUnavailable::SandboxExecMissing)?;
    let output = std::process::Command::new(sandbox_exec)
        .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
        .env_clear()
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| OsTierUnavailable::ProbeFailed(error.to_string()))?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(OsTierUnavailable::ProbeFailed(if error.is_empty() {
        output.status.to_string()
    } else {
        error
    }))
}

#[cfg(windows)]
fn probe(_program: Option<PathBuf>) -> Result<(), OsTierUnavailable> {
    Err(OsTierUnavailable::Windows)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn probe(_program: Option<PathBuf>) -> Result<(), OsTierUnavailable> {
    Err(OsTierUnavailable::Unsupported(
        std::env::consts::OS.to_string(),
    ))
}

/// What bubblewrap's error says: namespaces refused (its messages for a kernel or AppArmor that
/// refuses unprivileged user namespaces), or another failure with the error itself.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn classify_bwrap_failure(stderr: &str, status: &str) -> OsTierUnavailable {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("namespace") || lower.contains("uid map") || lower.contains("uid_map") {
        return OsTierUnavailable::NamespacesRefused;
    }
    OsTierUnavailable::ProbeFailed(if stderr.is_empty() {
        status.to_string()
    } else {
        stderr.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_names_each_reason_as_the_plan_words_it() {
        let notice = |reason: OsTierUnavailable| reason.notice();
        assert_eq!(
            notice(OsTierUnavailable::Windows),
            "Commands run with your own rights: the OS sandbox is not available here (Windows)"
        );
        assert!(notice(OsTierUnavailable::BubblewrapMissing).ends_with("(bubblewrap missing)"));
        assert!(notice(OsTierUnavailable::NamespacesRefused).ends_with("(namespaces refused)"));
        assert!(notice(OsTierUnavailable::SandboxExecMissing).ends_with("(sandbox-exec missing)"));
        assert!(
            notice(OsTierUnavailable::ProbeFailed("exit status: 1".into()))
                .ends_with("(probe failed: exit status: 1)")
        );
    }

    #[test]
    fn bubblewraps_namespace_errors_read_as_namespaces_refused() {
        for stderr in [
            "bwrap: setting up uid map: Permission denied",
            "bwrap: No permissions to creates new namespace, likely because the kernel does not \
             allow non-privileged user namespaces.",
            "bwrap: Creating new namespace failed: Operation not permitted",
        ] {
            assert_eq!(
                classify_bwrap_failure(stderr, "exit status: 1"),
                OsTierUnavailable::NamespacesRefused,
                "{stderr}"
            );
        }
        assert_eq!(
            classify_bwrap_failure("bwrap: Can't mount proc", "exit status: 1"),
            OsTierUnavailable::ProbeFailed("bwrap: Can't mount proc".into())
        );
        assert_eq!(
            classify_bwrap_failure("", "exit status: 1"),
            OsTierUnavailable::ProbeFailed("exit status: 1".into())
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_has_no_os_tier() {
        assert_eq!(probe_os_tier(), Err(OsTierUnavailable::Windows));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn without_bubblewrap_the_probe_says_so() {
        assert_eq!(
            probe_os_tier_at(None),
            Err(OsTierUnavailable::BubblewrapMissing)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn without_sandbox_exec_the_probe_says_so() {
        assert_eq!(
            probe_os_tier_at(None),
            Err(OsTierUnavailable::SandboxExecMissing)
        );
    }
}
