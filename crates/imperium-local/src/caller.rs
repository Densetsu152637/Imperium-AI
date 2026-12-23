//! Whether this process runs for one of the daemon's agents: it, or a process it descends
//! from, carries the mark the daemon puts in the environment of every command it runs for an
//! agent ([`SPAWNED_MARK`], the same as `imperium_tools::SPAWNED_MARK`). A command that
//! installs or removes a runtime in its own process (`imperium runtime vllm setup|remove`)
//! refuses then, as the daemon refuses such a caller of `runtime.install` (see
//! `imperium_core::peer`). The ancestors are read too, so a command that clears its own
//! environment is still seen; a process the agent starts detached from its tree is not, so this
//! is a guard under the policy tier, not a boundary. The walk alone never reads a gap in the chain
//! as the user's.
//!
//! On Windows the user's chain usually ends at Explorer, whose own parent exited at sign-in, so the
//! walk alone cannot name the user there. The daemon's agent job
//! (`imperium_limits::windows::in_agent_job`) settles that one gap: a process in the job is an
//! agent's, and one outside it is the user's when every running daemon has its job and the walk
//! reached the top, or the gap directly above Explorer, without finding an agent. Anything else
//! is [`Verdict::Unknown`]: a process an agent has a service start for it (WMI, the Task
//! Scheduler) is in no job of ours, and shows as an ancestor that cannot be read, as the service
//! host, or as a gap above some other program.
//!
//! Known gap on Windows: [`Verdict::User`] is not proof. An agent can get a process that is outside
//! the job and has the user's own Explorer (or another of the user's programs) as its parent, by
//! asking Explorer to start it, or by starting it itself with that program named as the parent
//! (`PROC_THREAD_ATTRIBUTE_PARENT_PROCESS`). Windows keeps no record here of who really started it,
//! so with the mark removed it reads as the user's.

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Set in the environment of every command the daemon runs for an agent.
pub const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

/// How many ancestors are read at most.
const MAX_DEPTH: usize = 64;

/// The daemon's program name (the extension is ignored), which every command it runs for an
/// agent descends from.
const DAEMON_NAME: &str = "imperium-core";

/// What the ancestor walk found.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// The mark is set here or on an ancestor, or an ancestor is the daemon itself.
    Agent,
    /// The walk reached the top of the tree without either. On Windows: it reached the top or the
    /// gap above Explorer, and this process is outside the agent job of every running daemon. An
    /// agent can still arrange that (the known gap in the module's text).
    User,
    /// The walk could not finish: an ancestor is gone or its id was reused, a process could
    /// not be read, or the tree is too deep. On Windows also: a service started this, or the agent
    /// jobs cannot vouch for the user (no daemon runs, or one has no job). Also what a record
    /// with no caller in it reads as: never [`Self::User`].
    #[default]
    Unknown,
}

/// What the ancestor walk found, for a caller that treats [`Verdict::Unknown`] on its own.
pub fn verdict() -> Verdict {
    walk()
}

/// Whether this process may be one run for an agent: the walk found one, could not tell, or
/// an ancestor is the daemon (which runs agents' commands, so a command that scrubbed the mark
/// from its own environment chain is still seen). For a caller that must fail closed.
pub fn may_be_run_for_an_agent() -> bool {
    walk() != Verdict::User
}

/// Whether an imperium-core runs on this machine, whichever data folder it serves: only a daemon
/// has agents, so with none running a caller that cannot be told apart is not one of them. Read
/// from the process list, so neither a moved data folder nor a daemon that does not answer makes
/// it look absent.
pub fn daemon_running() -> bool {
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    system
        .processes()
        .values()
        .any(|process| is_daemon(process.name(), process.exe()))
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
    /// It is the user's Windows shell, Explorer.
    shell: bool,
    /// It is the Windows service host.
    service: bool,
    parent: Option<Pid>,
    /// When it started, in seconds since the epoch; 0 when it could not be read.
    started: u64,
}

/// How the climb up the ancestors ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Climb {
    /// At an agent's process, or the daemon.
    Agent,
    /// At the top of the tree, with no agent and no service host on the way.
    Top,
    /// At a parent of Explorer's that exited, with no agent on the way.
    AboveShell,
    /// Anywhere else: an agent could sit above.
    Stopped,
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
    let entry = |pid| {
        system.process(pid).map(|process| Entry {
            marked: process
                .environ()
                .iter()
                .any(|entry| entry.to_string_lossy().starts_with(&mark)),
            daemon: is_daemon(process.name(), process.exe()),
            shell: is_shell(process.name(), pid),
            service: cfg!(windows) && is_service_host(process.name()),
            parent: process.parent(),
            started: process.start_time(),
        })
    };
    #[cfg(not(windows))]
    {
        judge(pid, entry)
    }
    #[cfg(windows)]
    {
        let daemons: Vec<u32> = system
            .processes()
            .iter()
            .filter(|(_, process)| is_daemon(process.name(), process.exe()))
            .map(|(pid, _)| pid.as_u32())
            .collect();
        let membership = membership(
            pid.as_u32(),
            &daemons,
            imperium_limits::windows::in_agent_job,
        );
        settle(climb(pid, entry), membership)
    }
}

/// Where a process stands to the agent jobs of the running daemons (Windows).
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Membership {
    /// In the job of one of them.
    Inside,
    /// In none, and every command a daemon starts for an agent would be in one.
    Outside,
    /// In none that can be read, and an agent's process could be in none either: no daemon
    /// runs, or one of them has no job.
    NotEnforced,
}

/// Asks `in_job(daemon, process)` for every daemon. A process that bears the daemon's name but has
/// no job of its own (a helper the daemon starts from its own program) is covered when it is in
/// another daemon's job: whatever it starts is in that job too.
#[cfg(any(windows, test))]
fn membership(
    process: u32,
    daemons: &[u32],
    in_job: impl Fn(u32, u32) -> std::io::Result<bool>,
) -> Membership {
    let inside = |daemon: u32, process: u32| in_job(daemon, process).unwrap_or(false);
    if daemons.iter().any(|&daemon| inside(daemon, process)) {
        return Membership::Inside;
    }
    let enforced = |daemon: u32| {
        in_job(daemon, process).is_ok()
            || daemons
                .iter()
                .any(|&other| other != daemon && inside(other, daemon))
    };
    if !daemons.is_empty() && daemons.iter().all(|&daemon| enforced(daemon)) {
        Membership::Outside
    } else {
        Membership::NotEnforced
    }
}

/// The Windows verdict from the climb and the agent jobs.
#[cfg(any(windows, test))]
fn settle(climbed: Climb, membership: Membership) -> Verdict {
    match (climbed, membership) {
        (Climb::Agent, _) | (_, Membership::Inside) => Verdict::Agent,
        (Climb::Top | Climb::AboveShell, Membership::Outside) => Verdict::User,
        _ => Verdict::Unknown,
    }
}

/// Whether `name` is the Windows service host: the Task Scheduler, WMI and COM servers start
/// programs from it (or from a child of it) for whoever asked, an agent included.
fn is_service_host(name: &std::ffi::OsStr) -> bool {
    name.eq_ignore_ascii_case("svchost.exe")
}

/// Whether the process is the user's Windows shell: Explorer from the Windows folder, not another
/// program under its name.
#[cfg(windows)]
fn is_shell(name: &std::ffi::OsStr, pid: Pid) -> bool {
    name.eq_ignore_ascii_case("explorer.exe") && imperium_limits::windows::is_explorer(pid.as_u32())
}

#[cfg(not(windows))]
fn is_shell(_: &std::ffi::OsStr, _: Pid) -> bool {
    false
}

/// The verdict of the climb alone, where no agent job can settle a gap: only the top of the tree
/// is the user's.
#[cfg(any(not(windows), test))]
fn judge(pid: Pid, lookup: impl Fn(Pid) -> Option<Entry>) -> Verdict {
    match climb(pid, lookup) {
        Climb::Agent => Verdict::Agent,
        Climb::Top => Verdict::User,
        Climb::AboveShell | Climb::Stopped => Verdict::Unknown,
    }
}

/// Climbs from `pid` through `lookup`. It fails closed: a process missing from the table (on
/// Windows an exited parent leaves its id behind, where Unix hands the orphan to PID 1), or a
/// parent that cannot be shown to have started no later than its child (its id was reused by a
/// newer process, or a start time could not be read), ends the climb, since an agent could sit
/// above that gap. Only an exited parent directly above Explorer is reported apart
/// ([`Climb::AboveShell`]); one that is there but cannot be read is not. Start times are whole
/// seconds, so a reused id taken in the same second as the child started is still followed.
fn climb(mut pid: Pid, lookup: impl Fn(Pid) -> Option<Entry>) -> Climb {
    let mut child: Option<Entry> = None;
    let mut by_service = false;
    for depth in 0..MAX_DEPTH {
        let Some(entry) = lookup(pid) else {
            return exited_above(child.as_ref(), by_service);
        };
        // This process itself is never the daemon; only its ancestors are.
        if entry.marked || (depth > 0 && entry.daemon) {
            return Climb::Agent;
        }
        if let Some(below) = &child
            && !started_no_later(entry.started, below.started)
        {
            return if entry.started == 0 {
                Climb::Stopped
            } else {
                exited_above(child.as_ref(), by_service)
            };
        }
        by_service |= entry.service;
        match entry.parent {
            Some(parent) if parent != pid => {
                child = Some(entry);
                pid = parent;
            }
            _ if by_service => return Climb::Stopped,
            _ => return Climb::Top,
        }
    }
    Climb::Stopped
}

/// How a climb ends when the parent of `child` exited.
fn exited_above(child: Option<&Entry>, by_service: bool) -> Climb {
    match child {
        Some(child) if child.shell && child.started != 0 && !by_service => Climb::AboveShell,
        _ => Climb::Stopped,
    }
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
            rows.iter().find(|row| Pid::from(row.0) == pid).map(
                |&(_, parent, started, marked, daemon)| Entry {
                    marked,
                    daemon,
                    shell: false,
                    service: false,
                    parent: parent.map(Pid::from),
                    started,
                },
            )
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

    /// The agent jobs of a machine for [`membership`]: `(daemon, the processes in its job)`; a
    /// daemon not listed has no job.
    fn jobs(rows: &[(u32, &[u32])]) -> impl Fn(u32, u32) -> std::io::Result<bool> {
        move |daemon, process| {
            rows.iter()
                .find(|row| row.0 == daemon)
                .map(|row| row.1.contains(&process))
                .ok_or_else(|| std::io::ErrorKind::NotFound.into())
        }
    }

    #[test]
    fn a_process_in_a_daemons_job_is_an_agents_whatever_the_walk_found() {
        let one = membership(30, &[8], jobs(&[(8, &[30])]));
        assert_eq!(one, Membership::Inside);
        // Another daemon without a job does not hide it.
        let beside = membership(30, &[4, 8], jobs(&[(8, &[30])]));
        assert_eq!(beside, Membership::Inside);
        for climbed in [Climb::Agent, Climb::Top, Climb::AboveShell, Climb::Stopped] {
            assert_eq!(settle(climbed, Membership::Inside), Verdict::Agent);
        }
    }

    #[test]
    fn a_process_outside_every_job_is_the_users_only_when_the_climb_ended_well() {
        let outside = membership(30, &[4, 8], jobs(&[(4, &[]), (8, &[31])]));
        assert_eq!(outside, Membership::Outside);
        for climbed in [Climb::Top, Climb::AboveShell] {
            assert_eq!(settle(climbed, outside), Verdict::User);
        }
        assert_eq!(settle(Climb::Stopped, outside), Verdict::Unknown);
        assert_eq!(settle(Climb::Agent, outside), Verdict::Agent);
    }

    #[test]
    fn without_a_job_for_every_daemon_nothing_is_the_users() {
        let no_daemon = membership(30, &[], jobs(&[]));
        assert_eq!(no_daemon, Membership::NotEnforced);
        let one_without = membership(30, &[4, 8], jobs(&[(8, &[31])]));
        assert_eq!(one_without, Membership::NotEnforced);
        // Not even a complete chain: the daemon's agents could be anywhere.
        for climbed in [Climb::Top, Climb::AboveShell, Climb::Stopped] {
            let verdict = settle(climbed, Membership::NotEnforced);
            assert_eq!(verdict, Verdict::Unknown);
        }
        let agent = settle(Climb::Agent, Membership::NotEnforced);
        assert_eq!(agent, Verdict::Agent);
    }

    #[test]
    fn a_daemons_helper_in_its_job_needs_no_job_of_its_own() {
        // 12 runs the daemon's program and has no job, but is in the job of 8.
        let helper = membership(30, &[8, 12], jobs(&[(8, &[12])]));
        assert_eq!(helper, Membership::Outside);
    }

    /// The verdict on process 30, outside every running daemon's job, from the rows of a Windows
    /// process table: `(pid, parent, started, name)`.
    fn outside_the_jobs(rows: &[(usize, Option<usize>, u64, &str)]) -> Verdict {
        let lookup = |pid: Pid| {
            rows.iter()
                .find(|row| Pid::from(row.0) == pid)
                .map(|&(_, parent, started, name)| Entry {
                    marked: false,
                    daemon: is_daemon(OsStr::new(name), None),
                    shell: name == "explorer.exe",
                    service: is_service_host(OsStr::new(name)),
                    parent: parent.map(Pid::from),
                    started,
                })
        };
        settle(climb(Pid::from(30), lookup), Membership::Outside)
    }

    #[test]
    fn a_gap_directly_above_explorer_is_the_users() {
        let exited = outside_the_jobs(&[
            (30, Some(20), 300, "imperium.exe"),
            (20, Some(10), 200, "cmd.exe"),
            (10, Some(4), 100, "explorer.exe"),
        ]);
        assert_eq!(exited, Verdict::User);
        let reused = outside_the_jobs(&[
            (30, Some(10), 300, "imperium.exe"),
            (10, Some(4), 100, "explorer.exe"),
            (4, None, 150, "notepad.exe"),
        ]);
        assert_eq!(reused, Verdict::User);
    }

    /// The known gap in the module's text, pinned: a process that an agent started with Explorer
    /// named as its parent is outside the job (`imperium_limits` tests that half), and its chain is
    /// the same as that of a program the user started.
    #[test]
    fn a_process_an_agent_gave_to_explorer_reads_as_the_users() {
        let verdict = outside_the_jobs(&[
            (30, Some(10), 300, "imperium.exe"),
            (10, Some(4), 100, "explorer.exe"),
        ]);
        assert_eq!(verdict, Verdict::User);
    }

    #[test]
    fn a_gap_above_anything_else_stays_unknown_outside_the_job() {
        // A helper of the Task Scheduler's or WMI's that started the command and exited.
        let exited = outside_the_jobs(&[
            (30, Some(20), 300, "imperium.exe"),
            (20, Some(10), 200, "cmd.exe"),
        ]);
        assert_eq!(exited, Verdict::Unknown);
        let reused = outside_the_jobs(&[
            (30, Some(20), 300, "imperium.exe"),
            (20, Some(10), 200, "cmd.exe"),
            (10, None, 250, "explorer.exe"),
        ]);
        assert_eq!(reused, Verdict::Unknown);
    }

    #[test]
    fn an_ancestor_that_cannot_be_read_stays_unknown_outside_the_job() {
        // WMI's host runs under a service account, so its start time reads as 0.
        let by_wmi = outside_the_jobs(&[
            (30, Some(20), 300, "imperium.exe"),
            (20, Some(10), 200, "cmd.exe"),
            (10, Some(4), 0, "WmiPrvSE.exe"),
            (4, None, 0, "svchost.exe"),
        ]);
        assert_eq!(by_wmi, Verdict::Unknown);
        // There, not exited, so not the gap a sign-in leaves above Explorer.
        let above_explorer = outside_the_jobs(&[
            (30, Some(10), 300, "imperium.exe"),
            (10, Some(4), 100, "explorer.exe"),
            (4, None, 0, "WmiPrvSE.exe"),
        ]);
        assert_eq!(above_explorer, Verdict::Unknown);
        let explorer_unread = outside_the_jobs(&[
            (30, Some(10), 300, "imperium.exe"),
            (10, Some(4), 0, "explorer.exe"),
        ]);
        assert_eq!(explorer_unread, Verdict::Unknown);
    }

    #[test]
    fn a_tree_too_deep_to_read_stays_unknown_outside_the_job() {
        let rows: Vec<_> = (30..=30 + MAX_DEPTH)
            .map(|pid| (pid, Some(pid + 1), 1000 - pid as u64, "explorer.exe"))
            .collect();
        assert_eq!(outside_the_jobs(&rows), Verdict::Unknown);
    }

    #[test]
    fn a_process_a_service_started_stays_unknown_outside_the_job() {
        assert!(is_service_host(OsStr::new("svchost.exe")));
        assert!(is_service_host(OsStr::new("SvcHost.EXE")));
        assert!(!is_service_host(OsStr::new("explorer.exe")));
        // Even when every ancestor can be read, as an administrator's process can.
        let complete = outside_the_jobs(&[
            (30, Some(20), 300, "imperium.exe"),
            (20, Some(10), 200, "svchost.exe"),
            (10, None, 100, "services.exe"),
        ]);
        assert_eq!(complete, Verdict::Unknown);
    }
}
