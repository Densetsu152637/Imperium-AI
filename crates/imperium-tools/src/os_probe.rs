//! Whether the OS isolation tier can run on this machine, for the default tier: when
//! `isolation.tier` is unset the daemon probes once at start and uses `os` where the probe
//! passes, `policy` with a visible notice where it does not (docs/05-tools-and-isolation.md#isolation-tiers).
//!
//! On Linux the probe runs `bwrap --ro-bind / / true` (bubblewrap present and able to create its
//! namespaces); on macOS `sandbox-exec` with a trivial profile. Windows has no OS tier yet.

use std::ffi::OsString;
use std::fmt;

/// Why the OS tier is not available here: the reason the notice names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OsTierUnavailable {
    /// Windows has no OS tier yet.
    Windows,
    /// Linux: no `bwrap` on `PATH`.
    BubblewrapMissing,
    /// Linux: bubblewrap could not create its namespaces (unprivileged user namespaces refused,
    /// by a sysctl or an AppArmor rule).
    NamespacesRefused,
    /// macOS: no `sandbox-exec` on `PATH`.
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

/// Probes the OS tier with the daemon's own `PATH`.
pub fn probe_os_tier() -> Result<(), OsTierUnavailable> {
    probe_os_tier_in(std::env::var_os("PATH"))
}

/// Probes the OS tier, looking for the sandbox program on `path` (a `PATH` value) rather than the
/// daemon's: the seam a test uses to take bubblewrap away.
pub fn probe_os_tier_in(path: Option<OsString>) -> Result<(), OsTierUnavailable> {
    probe(path)
}

#[cfg(target_os = "linux")]
fn probe(path: Option<OsString>) -> Result<(), OsTierUnavailable> {
    let bwrap = find_program(path, "bwrap").ok_or(OsTierUnavailable::BubblewrapMissing)?;
    let output = std::process::Command::new(bwrap)
        .args(["--ro-bind", "/", "/", "true"])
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
fn probe(path: Option<OsString>) -> Result<(), OsTierUnavailable> {
    let sandbox_exec =
        find_program(path, "sandbox-exec").ok_or(OsTierUnavailable::SandboxExecMissing)?;
    let output = std::process::Command::new(sandbox_exec)
        .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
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
fn probe(_path: Option<OsString>) -> Result<(), OsTierUnavailable> {
    Err(OsTierUnavailable::Windows)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn probe(_path: Option<OsString>) -> Result<(), OsTierUnavailable> {
    Err(OsTierUnavailable::Unsupported(
        std::env::consts::OS.to_string(),
    ))
}

/// The first executable file called `name` in the folders of `path`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn find_program(path: Option<OsString>, name: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = path?;
    std::env::split_paths(&path)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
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
    fn without_bubblewrap_on_path_the_probe_says_so() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            probe_os_tier_in(Some(empty.path().as_os_str().to_owned())),
            Err(OsTierUnavailable::BubblewrapMissing)
        );
        assert_eq!(
            probe_os_tier_in(None),
            Err(OsTierUnavailable::BubblewrapMissing)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn without_sandbox_exec_on_path_the_probe_says_so() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            probe_os_tier_in(Some(empty.path().as_os_str().to_owned())),
            Err(OsTierUnavailable::SandboxExecMissing)
        );
    }
}
