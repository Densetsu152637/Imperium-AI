//! Whether this process runs for one of the daemon's agents: it, or a process it descends
//! from, carries the mark the daemon puts in the environment of every command it runs for an
//! agent ([`SPAWNED_MARK`], the same as `imperium_tools::SPAWNED_MARK`). A command that
//! installs or removes a runtime in its own process (`imperium runtime vllm setup|remove`)
//! refuses then, as the daemon refuses such a caller of `runtime.install` (see
//! `imperium_core::peer`). The ancestors are read too, so a command that clears its own
//! environment is still seen; a process the agent starts detached from its tree is not, so this
//! is a guard under the policy tier, not a boundary.

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Set in the environment of every command the daemon runs for an agent.
pub const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

/// How many ancestors are read at most.
const MAX_DEPTH: usize = 64;

/// The daemon's program name (the extension is ignored), which every command it runs for an
/// agent descends from.
const DAEMON_NAME: &str = "imperium-core";

/// What the ancestor walk found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The mark is set here or on an ancestor, or an ancestor is the daemon itself.
    Agent,
    /// The walk reached the top of the tree without either.
    User,
    /// The walk could not finish (a process could not be read, or the tree is too deep).
    Unknown,
}

/// Whether this process, or one it descends from, carries [`SPAWNED_MARK`].
pub fn run_for_an_agent() -> bool {
    walk() == Verdict::Agent
}

/// What the ancestor walk found, for a caller that treats [`Verdict::Unknown`] on its own.
pub fn verdict() -> Verdict {
    walk()
}

/// Whether this process may be one run for an agent: [`run_for_an_agent`], or the walk could not
/// tell, or an ancestor is the daemon (which runs agents' commands, so a command that scrubbed
/// the mark from its own environment chain is still seen). For a caller that must fail closed.
pub fn may_be_run_for_an_agent() -> bool {
    walk() != Verdict::User
}

fn is_daemon(name: &std::ffi::OsStr, exe: Option<&std::path::Path>) -> bool {
    let stem = |text: &std::ffi::OsStr| {
        std::path::Path::new(text)
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
    };
    let wanted = Some(DAEMON_NAME.to_owned());
    stem(name) == wanted || exe.and_then(|exe| stem(exe.as_os_str())) == wanted
}

fn walk() -> Verdict {
    if std::env::var_os(SPAWNED_MARK).is_some() {
        return Verdict::Agent;
    }
    let Ok(mut pid) = sysinfo::get_current_pid() else {
        return Verdict::Unknown;
    };
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_environ(UpdateKind::Always)
            .with_exe(UpdateKind::Always),
    );
    let mark = format!("{SPAWNED_MARK}=");
    for depth in 0..MAX_DEPTH {
        let Some(process) = system.process(pid) else {
            return Verdict::Unknown;
        };
        if process
            .environ()
            .iter()
            .any(|entry| entry.to_string_lossy().starts_with(&mark))
            // This process itself is never the daemon; only its ancestors are.
            || (depth > 0 && is_daemon(process.name(), process.exe()))
        {
            return Verdict::Agent;
        }
        match process.parent() {
            Some(parent) if parent != pid => pid = parent,
            _ => return Verdict::User,
        }
    }
    Verdict::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::path::Path;

    #[test]
    fn the_daemon_is_known_by_name_or_program_whatever_the_case_or_extension() {
        assert!(is_daemon(OsStr::new("imperium-core"), None));
        assert!(is_daemon(OsStr::new("Imperium-Core.EXE"), None));
        assert!(is_daemon(
            OsStr::new("x"),
            Some(Path::new("/opt/imperium-core"))
        ));
        assert!(!is_daemon(
            OsStr::new("imperium"),
            Some(Path::new("/opt/imperium"))
        ));
        assert!(!is_daemon(OsStr::new("imperium-core-helper"), None));
    }
}
