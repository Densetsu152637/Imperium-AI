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
    /// A device folder: read, write, truncate and `ioctl` on devices, list it.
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
}

/// Why a confinement cannot be enforced here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfineError {
    /// The kernel does not enforce Landlock at all.
    NoLandlock,
    /// TCP is to be denied, and the kernel's Landlock cannot (ABI 4, Linux 6.7).
    NoTcpRules,
    /// Anything else, in words.
    Ruleset(String),
}

impl std::fmt::Display for ConfineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoLandlock => f.write_str("this kernel does not enforce Landlock"),
            Self::NoTcpRules => f.write_str("this kernel's Landlock cannot deny TCP (ABI 4)"),
            Self::Ruleset(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ConfineError {}

impl Confinement {
    /// The launcher's options for this confinement: `--confine`, `--landlock-deny-tcp` and a
    /// `--landlock ACCESS PATH` per rule.
    pub(crate) fn args(&self) -> Vec<OsString> {
        let mut args = vec![OsString::from("--confine")];
        if self.deny_tcp {
            args.push("--landlock-deny-tcp".into());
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

#[cfg(target_os = "linux")]
impl Confinement {
    /// The ruleset, after checking that this kernel can enforce it.
    ///
    /// # Errors
    /// When Landlock is missing, TCP is to be denied without ABI 4, or a rule cannot be added.
    pub fn ruleset(&self) -> Result<landlock::RulesetCreated, ConfineError> {
        use landlock::{
            ABI, Access as _, AccessFs, AccessNet, BitFlags, CompatLevel, Compatible, PathBeneath,
            PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr, Scope,
        };
        // The newest rights the crate knows (ABI 10): truncation, device `ioctl`, and on the
        // newest kernels connecting to a pathname Unix socket, which only a folder with a rule
        // may be used for. A kernel that lacks some drops them (best effort), but never the rest.
        const ABI_FS: ABI = ABI::V10;
        // Landlock is there at all: a hard requirement for its first ABI.
        Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessFs::from_all(ABI::V1))
            .and_then(Ruleset::create)
            .map_err(|_| ConfineError::NoLandlock)?;
        let ruleset_error = |error: &dyn std::fmt::Display| {
            ConfineError::Ruleset(format!("Landlock ruleset: {error}"))
        };
        let mut ruleset = Ruleset::default()
            .handle_access(AccessFs::from_all(ABI_FS))
            .and_then(|ruleset| ruleset.scope(Scope::from_all(ABI::V6)))
            .map_err(|error| ruleset_error(&error))?;
        if self.deny_tcp {
            ruleset = ruleset
                .set_compatibility(CompatLevel::HardRequirement)
                .handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)
                .map_err(|_| ConfineError::NoTcpRules)?
                .set_compatibility(CompatLevel::BestEffort);
        }
        let mut created = ruleset.create().map_err(|error| ruleset_error(&error))?;
        for (path, access) in &self.rules {
            let access: BitFlags<AccessFs> = match access {
                Access::Read => AccessFs::from_read(ABI_FS),
                Access::ReadWrite => AccessFs::from_all(ABI_FS),
                Access::Device => {
                    AccessFs::ReadFile
                        | AccessFs::ReadDir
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
            created = created
                .add_rule(PathBeneath::new(fd, access))
                .map_err(|error| {
                    ConfineError::Ruleset(format!("Landlock rule for {}: {error}", path.display()))
                })?;
        }
        Ok(created)
    }

    /// Confines this process: builds the ruleset and restricts itself with it, `no_new_privs`
    /// included. Only a fully applied restriction counts.
    ///
    /// # Errors
    /// When the ruleset cannot be built or the kernel did not enforce it.
    pub fn restrict(&self) -> Result<(), String> {
        let status = self
            .ruleset()
            .map_err(|error| error.to_string())?
            .restrict_self()
            .map_err(|error| format!("Landlock: {error}"))?;
        if status.ruleset == landlock::RulesetStatus::NotEnforced || !status.no_new_privs {
            return Err("Landlock did not enforce the ruleset".to_owned());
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
        };
        let args = confinement.args();
        assert_eq!(args[0], "--confine");
        assert_eq!(args[1], "--landlock-deny-tcp");
        let mut back = Confinement {
            deny_tcp: true,
            ..Confinement::default()
        };
        let mut rest = args[2..].iter();
        while let Some(flag) = rest.next() {
            assert_eq!(flag, "--landlock");
            let access = rest.next().unwrap();
            let path = rest.next().unwrap().clone();
            back.push(access, path).unwrap();
        }
        assert_eq!(back, confinement);
        assert!(back.push(&OsString::from("all"), "/".into()).is_err());
    }
}
