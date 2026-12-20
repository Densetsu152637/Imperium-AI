//! A Landlock confinement for a unit's program, applied by the Linux launcher after it has joined
//! the unit's cgroup and set its rlimits, just before `exec`.
//!
//! A unit on Linux starts through the launcher, which cannot carry a `pre_exec` hook of the
//! caller's: the confinement travels as data instead (paths and the access each gets), and the
//! launcher builds and applies the ruleset itself. Joining the cgroup has to come first, because
//! a confined process could no longer write `cgroup.procs`. The caller builds the same ruleset in
//! the parent first ([`Confinement::ruleset`]), so a kernel that cannot enforce it refuses the
//! command before anything starts; the launcher's own check is the fail-closed backstop
//! ([`NOT_CONFINED`]).
//!
//! The data is plain on every OS; building and applying a ruleset is Linux only.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::{ffi::OsString, path::PathBuf};

/// The launcher's exit code when it could not apply the confinement: the program never ran.
pub const NOT_CONFINED: i32 = 124;

/// What a rule allows beneath a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Read files and folders, and run programs.
    Read,
    /// Everything (read, write, create, remove, run).
    ReadWrite,
    /// One device node: read, write, truncate and `ioctl` on it (never a whole device folder).
    Device,
    /// Read one file.
    ReadFile,
}

impl Access {
    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ReadWrite => "rw",
            Self::Device => "device",
            Self::ReadFile => "file",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "read" => Self::Read,
            "rw" => Self::ReadWrite,
            "device" => Self::Device,
            "file" => Self::ReadFile,
            _ => return None,
        })
    }
}

/// Everything a confined program may reach, and whether TCP is closed to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Confinement {
    /// Paths and what each allows beneath it; a path that does not exist allows nothing.
    pub rules: Vec<(PathBuf, Access)>,
    /// TCP `connect` and `bind` are denied (needs Landlock ABI 4).
    pub deny_tcp: bool,
    /// Unix sockets outside the allowed folders and abstract Unix sockets are denied (needs
    /// Landlock ABI 9 and 6): set where the user's session sockets (session bus, systemd user
    /// manager, keyring, SSH and GPG agents, a display server) exist on the host.
    pub deny_sockets: bool,
}

/// Why a confinement cannot be enforced here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfineError {
    /// The kernel does not enforce Landlock at all.
    NoLandlock,
    /// TCP is to be denied, and the kernel's Landlock cannot (ABI 4, Linux 6.7).
    NoTcpRules,
    /// The kernel's Landlock lacks a right the confinement depends on, in words.
    Unsupported(&'static str),
    /// Anything else, in words.
    Ruleset(String),
}

impl std::fmt::Display for ConfineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoLandlock => f.write_str("this kernel does not enforce Landlock"),
            Self::NoTcpRules => f.write_str("this kernel's Landlock cannot deny TCP (ABI 4)"),
            Self::Unsupported(what) => f.write_str(what),
            Self::Ruleset(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ConfineError {}

impl Confinement {
    /// The launcher's options for this confinement: `--confine`, `--landlock-deny-tcp`,
    /// `--landlock-deny-sockets` and a `--landlock ACCESS PATH` per rule.
    pub(crate) fn args(&self) -> Vec<OsString> {
        let mut args = vec![OsString::from("--confine")];
        if self.deny_tcp {
            args.push("--landlock-deny-tcp".into());
        }
        if self.deny_sockets {
            args.push("--landlock-deny-sockets".into());
        }
        for (path, access) in &self.rules {
            args.push("--landlock".into());
            args.push(access.as_str().into());
            args.push(path.clone().into_os_string());
        }
        args
    }

    /// Reads one rule's access (`--landlock ACCESS PATH`).
    pub(crate) fn push(&mut self, access: &OsString, path: OsString) -> Result<(), String> {
        let access = access
            .to_str()
            .and_then(Access::parse)
            .ok_or_else(|| format!("unknown access {}", access.to_string_lossy()))?;
        self.rules.push((PathBuf::from(path), access));
        Ok(())
    }
}

/// What the running kernel's Landlock enforces.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Support {
    /// The newest ABI all of whose filesystem rights the kernel handles.
    fs: landlock::ABI,
    /// Abstract Unix sockets and signals can be scoped to the domain (ABI 6).
    scopes: bool,
}

#[cfg(target_os = "linux")]
impl Support {
    /// Probes the kernel: each check asks for a set of rights as a hard requirement, which the
    /// crate refuses without a system call when the kernel's ABI lacks one of them.
    fn probe() -> Option<Self> {
        use landlock::{
            ABI, Access as _, AccessFs, CompatLevel, Compatible, Ruleset, RulesetAttr, Scope,
        };
        let fs = [
            ABI::V10,
            ABI::V9,
            ABI::V8,
            ABI::V7,
            ABI::V6,
            ABI::V5,
            ABI::V4,
            ABI::V3,
            ABI::V2,
            ABI::V1,
        ]
        .into_iter()
        .find(|abi| {
            Ruleset::default()
                .set_compatibility(CompatLevel::HardRequirement)
                .handle_access(AccessFs::from_all(*abi))
                .is_ok()
        })?;
        let scopes = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .scope(Scope::from_all(ABI::V6))
            .is_ok();
        Some(Self { fs, scopes })
    }

    /// Why a kernel with this support cannot enforce `confinement`, if so. Every right the
    /// confinement depends on is required here, so a ruleset that is built is enforced whole.
    fn gap(self, confinement: &Confinement) -> Option<ConfineError> {
        use landlock::ABI;
        if self.fs < ABI::V3 {
            // Without the truncate right, a file the ruleset opens only for reading (a
            // read-only folder, the home files) could still be emptied by `truncate(2)`.
            return Some(ConfineError::Unsupported(
                "this kernel's Landlock cannot keep read-only files from being truncated (it \
                 needs Landlock ABI 3, Linux 6.2 or later)",
            ));
        }
        if confinement.deny_sockets && (self.fs < ABI::V9 || !self.scopes) {
            return Some(ConfineError::Unsupported(
                "this host has the user's session sockets (session bus, systemd user manager, \
                 keyring, SSH or GPG agent, display server), and this kernel's Landlock cannot \
                 keep commands from connecting to them (it needs Landlock ABI 9); use \
                 isolation.os_backend = \"bwrap\", which hides their files and folders (with                  isolation.network = true it shares the host's network namespace, so abstract                  sockets such as X11's stay reachable)",
            ));
        }
        None
    }
}

/// Whether a restriction the kernel reports counts as confinement: only a ruleset enforced
/// whole, with `no_new_privs`. A partly enforced ruleset is refused, since it lacks rights the
/// confinement was built on.
#[cfg(target_os = "linux")]
fn counts_as_confined(ruleset: landlock::RulesetStatus, no_new_privs: bool) -> bool {
    ruleset == landlock::RulesetStatus::FullyEnforced && no_new_privs
}

#[cfg(target_os = "linux")]
impl Confinement {
    /// The ruleset, after checking that this kernel can enforce all of it. It handles exactly
    /// the rights the kernel supports, and refuses when one the confinement depends on is
    /// missing, so applying it is either enforced whole or refused.
    ///
    /// # Errors
    /// When Landlock is missing, TCP is to be denied without ABI 4, a right the confinement
    /// depends on is missing, or a rule cannot be added.
    pub fn ruleset(&self) -> Result<landlock::RulesetCreated, ConfineError> {
        use landlock::{
            Access as _, AccessFs, AccessNet, BitFlags, CompatLevel, Compatible, PathBeneath,
            PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr, Scope,
        };
        let support = Support::probe().ok_or(ConfineError::NoLandlock)?;
        if let Some(gap) = support.gap(self) {
            return Err(gap);
        }
        let ruleset_error = |error: &dyn std::fmt::Display| {
            ConfineError::Ruleset(format!("Landlock ruleset: {error}"))
        };
        // Every right is a hard requirement: the probe found the kernel has them all.
        let abi = support.fs;
        let mut ruleset = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessFs::from_all(abi))
            .map_err(|error| ruleset_error(&error))?;
        if support.scopes {
            ruleset = ruleset
                .scope(Scope::from_all(landlock::ABI::V6))
                .map_err(|error| ruleset_error(&error))?;
        }
        if self.deny_tcp {
            ruleset = ruleset
                .handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)
                .map_err(|_| ConfineError::NoTcpRules)?;
        }
        let mut created = ruleset.create().map_err(|error| ruleset_error(&error))?;
        for (path, access) in &self.rules {
            let access: BitFlags<AccessFs> = match access {
                Access::Read => AccessFs::from_read(abi),
                Access::ReadWrite => AccessFs::from_all(abi),
                Access::Device => {
                    AccessFs::ReadFile
                        | AccessFs::WriteFile
                        | AccessFs::Truncate
                        | AccessFs::IoctlDev
                }
                Access::ReadFile => AccessFs::ReadFile.into(),
            };
            // A path that does not exist has nothing to allow.
            let Ok(fd) = PathFd::new(path) else {
                continue;
            };
            // Only the rights that apply to a file are granted on one (a folder right on a file
            // is refused), and only those the ruleset handles.
            let access = if std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
                access
            } else {
                access & AccessFs::from_file(abi)
            } & AccessFs::from_all(abi);
            if access.is_empty() {
                continue;
            }
            created = created
                .add_rule(PathBeneath::new(fd, access))
                .map_err(|error| {
                    ConfineError::Ruleset(format!("Landlock rule for {}: {error}", path.display()))
                })?;
        }
        Ok(created)
    }

    /// Confines this process: builds the ruleset and restricts itself with it, `no_new_privs`
    /// included. Only a ruleset enforced whole counts ([`counts_as_confined`]).
    ///
    /// # Errors
    /// When the ruleset cannot be built or the kernel did not enforce all of it.
    pub fn restrict(&self) -> Result<(), String> {
        let status = self
            .ruleset()
            .map_err(|error| error.to_string())?
            .restrict_self()
            .map_err(|error| format!("Landlock: {error}"))?;
        if !counts_as_confined(status.ruleset, status.no_new_privs) {
            return Err("Landlock did not enforce the whole ruleset".to_owned());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_confinement_round_trips_through_the_launcher_options() {
        let confinement = Confinement {
            rules: vec![
                (PathBuf::from("/usr"), Access::Read),
                (PathBuf::from("/work space"), Access::ReadWrite),
                (PathBuf::from("/dev"), Access::Device),
                (PathBuf::from("/home/u/.gitconfig"), Access::ReadFile),
            ],
            deny_tcp: true,
            deny_sockets: true,
        };
        let args = confinement.args();
        assert_eq!(args[0], "--confine");
        assert_eq!(args[1], "--landlock-deny-tcp");
        assert_eq!(args[2], "--landlock-deny-sockets");
        let mut back = Confinement {
            deny_tcp: true,
            deny_sockets: true,
            ..Confinement::default()
        };
        let mut rest = args[3..].iter();
        while let Some(flag) = rest.next() {
            assert_eq!(flag, "--landlock");
            let access = rest.next().unwrap();
            let path = rest.next().unwrap().clone();
            back.push(access, path).unwrap();
        }
        assert_eq!(back, confinement);
        assert!(back.push(&OsString::from("all"), "/".into()).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_ruleset_enforced_whole_counts_as_confinement() {
        use landlock::RulesetStatus;
        assert!(counts_as_confined(RulesetStatus::FullyEnforced, true));
        assert!(!counts_as_confined(RulesetStatus::PartiallyEnforced, true));
        assert!(!counts_as_confined(RulesetStatus::NotEnforced, true));
        assert!(!counts_as_confined(RulesetStatus::FullyEnforced, false));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_kernel_missing_a_needed_right_is_refused_not_partly_used() {
        use landlock::ABI;
        let plain = Confinement::default();
        let sockets = Confinement {
            deny_sockets: true,
            ..Confinement::default()
        };
        let old = Support {
            fs: ABI::V2,
            scopes: false,
        };
        assert!(matches!(
            old.gap(&plain),
            Some(ConfineError::Unsupported(_))
        ));
        let no_unix = Support {
            fs: ABI::V8,
            scopes: true,
        };
        assert_eq!(no_unix.gap(&plain), None);
        let gap = no_unix.gap(&sockets).map(|gap| gap.to_string());
        assert!(gap.is_some_and(|gap| gap.contains("session sockets")));
        let no_scopes = Support {
            fs: ABI::V9,
            scopes: false,
        };
        assert!(no_scopes.gap(&sockets).is_some());
        let new = Support {
            fs: ABI::V9,
            scopes: true,
        };
        assert_eq!(new.gap(&sockets), None);
    }

    /// The ruleset this kernel builds is enforced whole when applied, in a child process so the
    /// test process stays unconfined.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_built_ruleset_is_enforced_whole() {
        let confinement = Confinement {
            rules: vec![
                (PathBuf::from("/usr"), Access::Read),
                (PathBuf::from("/dev/null"), Access::Device),
                (PathBuf::from("/etc/hostname"), Access::Read),
            ],
            ..Confinement::default()
        };
        let Ok(ruleset) = confinement.ruleset() else {
            eprintln!("skipped: this kernel cannot build the ruleset");
            return;
        };
        drop(ruleset);
        let status = std::thread::spawn(move || {
            confinement
                .ruleset()
                .ok()
                .and_then(|ruleset| ruleset.restrict_self().ok())
                .map(|status| status.ruleset)
        })
        .join()
        .unwrap();
        assert_eq!(status, Some(landlock::RulesetStatus::FullyEnforced));
    }
}
