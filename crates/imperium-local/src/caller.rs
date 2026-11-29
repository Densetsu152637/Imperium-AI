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

/// Whether this process, or one it descends from, carries [`SPAWNED_MARK`].
pub fn run_for_an_agent() -> bool {
    if std::env::var_os(SPAWNED_MARK).is_some() {
        return true;
    }
    let Ok(mut pid) = sysinfo::get_current_pid() else {
        return false;
    };
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_environ(UpdateKind::Always),
    );
    let mark = format!("{SPAWNED_MARK}=");
    for _ in 0..MAX_DEPTH {
        let Some(process) = system.process(pid) else {
            return false;
        };
        if process
            .environ()
            .iter()
            .any(|entry| entry.to_string_lossy().starts_with(&mark))
        {
            return true;
        }
        match process.parent() {
            Some(parent) if parent != pid => pid = parent,
            _ => return false,
        }
    }
    false
}
