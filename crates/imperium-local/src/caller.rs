//! Whether this process runs for one of the daemon's agents: it, or a process it descends
//! from, carries the mark the daemon puts in the environment of every command it runs for an
//! agent ([`SPAWNED_MARK`], the same as `imperium_tools::SPAWNED_MARK`). A command that
//! installs or removes a runtime in its own process (`imperium runtime vllm setup|remove`)
//! refuses then, as the daemon refuses such a caller of `runtime.install` (see
//! `imperium_core::peer`). The ancestors are read too, so a command that clears its own
//! environment is still seen; a process the agent starts detached from its tree is not, so this
//! is a guard under the policy tier, not a boundary. A gap in the chain is never read as the
//! user's: on Windows the chain usually tops out at an exited launcher (the desktop shell's own
//! parent is gone), so a caller that fails closed on [`Verdict::Unknown`] refuses there too.

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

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
    /// The walk could not finish: an ancestor is gone or its id was reused, a process could
    /// not be read, or the tree is too deep.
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

/// One process as the walk needs it.
struct Entry {
    /// Its environment carries [`SPAWNED_MARK`].
    marked: bool,
    /// Its program is the daemon's.
    daemon: bool,
    parent: Option<Pid>,
    /// When it started, in seconds since the epoch; 0 when it could not be read.
    started: u64,
}

fn walk() -> Verdict {
    if std::env::var_os(SPAWNED_MARK).is_some() {
        return Verdict::Agent;
    }
    let Ok(pid) = sysinfo::get_current_pid() else {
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
    judge(pid, |pid| {
        system.process(pid).map(|process| Entry {
            marked: process
                .environ()
                .iter()
                .any(|entry| entry.to_string_lossy().starts_with(&mark)),
            daemon: is_daemon(process.name(), process.exe()),
            parent: process.parent(),
            started: process.start_time(),
        })
    })
}

/// Walks up from `pid` through `lookup`. It fails closed: a process missing from the table (on
/// Windows an exited parent leaves its id behind, where Unix hands the orphan to PID 1), or a
/// parent that cannot be shown to have started no later than its child (its id was reused by a
/// newer process, or a start time could not be read), ends the walk as [`Verdict::Unknown`],
/// since an agent could sit above that gap. Start times are whole seconds, so a reused id taken
/// in the same second as the child started is still followed.
fn judge(mut pid: Pid, lookup: impl Fn(Pid) -> Option<Entry>) -> Verdict {
    let mut child_started = None;
    for depth in 0..MAX_DEPTH {
        let Some(entry) = lookup(pid) else {
            return Verdict::Unknown;
        };
        // This process itself is never the daemon; only its ancestors are.
        if entry.marked || (depth > 0 && entry.daemon) {
            return Verdict::Agent;
        }
        if let Some(child) = child_started
            && !started_no_later(entry.started, child)
        {
            return Verdict::Unknown;
        }
        match entry.parent {
            Some(parent) if parent != pid => {
                child_started = Some(entry.started);
                pid = parent;
            }
            _ => return Verdict::User,
        }
    }
    Verdict::Unknown
}

/// Whether a parent that started at `parent` can be the parent of a child that started at
/// `child`: both times are known and the parent's is not the later.
fn started_no_later(parent: u64, child: u64) -> bool {
    parent != 0 && child != 0 && parent <= child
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

    /// A process table for [`judge`]: `(pid, parent, started, marked, daemon)`.
    fn table(rows: &[(usize, Option<usize>, u64, bool, bool)]) -> impl Fn(Pid) -> Option<Entry> {
        let rows = rows.to_vec();
        move |pid| {
            rows.iter()
                .find(|row| Pid::from(row.0) == pid)
                .map(|&(_, parent, started, marked, daemon)| Entry {
                    marked,
                    daemon,
                    parent: parent.map(Pid::from),
                    started,
                })
        }
    }

    #[test]
    fn a_complete_chain_without_a_mark_is_the_users() {
        let rows = table(&[
            (30, Some(20), 300, false, false),
            (20, Some(1), 200, false, false),
            (1, None, 100, false, false),
        ]);
        assert_eq!(judge(Pid::from(30), rows), Verdict::User);
    }

    #[test]
    fn a_marked_ancestor_or_the_daemon_above_is_an_agent() {
        let marked = table(&[
            (30, Some(20), 300, false, false),
            (20, Some(1), 200, true, false),
            (1, None, 100, false, false),
        ]);
        assert_eq!(judge(Pid::from(30), marked), Verdict::Agent);
        let daemon = table(&[
            (30, Some(20), 300, false, false),
            (20, None, 200, false, true),
        ]);
        assert_eq!(judge(Pid::from(30), daemon), Verdict::Agent);
        // The process itself bearing the daemon's name is not the daemon above it.
        let itself = table(&[(30, None, 300, false, true)]);
        assert_eq!(judge(Pid::from(30), itself), Verdict::User);
    }

    #[test]
    fn an_ancestor_missing_from_the_table_stays_unknown() {
        // 20's parent 10 exited (Windows keeps its id as the parent): whoever sat above the gap,
        // an agent included, cannot be seen.
        let rows = table(&[
            (30, Some(20), 300, false, false),
            (20, Some(10), 200, false, false),
        ]);
        assert_eq!(judge(Pid::from(30), rows), Verdict::Unknown);
        // The process itself missing as well.
        assert_eq!(judge(Pid::from(99), table(&[])), Verdict::Unknown);
    }

    #[test]
    fn a_parent_id_reused_by_a_newer_process_stays_unknown() {
        // 20's parent exited and a process started later took its id: that one is not the
        // parent, and its own chain (here ending as the user's) says nothing about 20.
        let rows = table(&[
            (30, Some(20), 300, false, false),
            (20, Some(10), 200, false, false),
            (10, None, 250, false, false),
        ]);
        assert_eq!(judge(Pid::from(30), rows), Verdict::Unknown);
        // A parent started in the same second as its child is still the parent.
        let same_second = table(&[
            (30, Some(20), 200, false, false),
            (20, None, 200, false, false),
        ]);
        assert_eq!(judge(Pid::from(30), same_second), Verdict::User);
    }

    #[test]
    fn an_unreadable_start_time_stays_unknown() {
        let parent_unread = table(&[
            (30, Some(20), 300, false, false),
            (20, None, 0, false, false),
        ]);
        assert_eq!(judge(Pid::from(30), parent_unread), Verdict::Unknown);
        let child_unread = table(&[
            (30, Some(20), 0, false, false),
            (20, None, 200, false, false),
        ]);
        assert_eq!(judge(Pid::from(30), child_unread), Verdict::Unknown);
    }

    #[test]
    fn a_tree_deeper_than_the_limit_stays_unknown() {
        let rows: Vec<_> = (1..=MAX_DEPTH + 1)
            .map(|pid| (pid, Some(pid + 1), 1000 - pid as u64, false, false))
            .collect();
        assert_eq!(judge(Pid::from(1), table(&rows)), Verdict::Unknown);
    }
}
