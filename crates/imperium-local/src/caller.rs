//! Whether a process runs for one of the daemon's agents, or is the user's own: one rule for the
//! command line (this process) and the daemon (a connection's peer, `imperium_core::peer`).
//!
//! The climb goes up the process's ancestors, and the first of these that holds decides:
//!
//! 1. The process or a living ancestor carries the mark the daemon puts in the environment of
//!    every command it runs for an agent ([`SPAWNED_MARK`], the same as
//!    `imperium_tools::SPAWNED_MARK`), is a daemon, or is in an agent's unit (on Windows the agent
//!    job of any running daemon, on Linux the daemon's cgroups): [`Verdict::Agent`].
//! 2. A service can have started it for somebody else: the chain passes through the WMI provider
//!    host, a process on it was started by the Task Scheduler's host, or (Linux) one is in a
//!    transient `run-*` unit: [`Verdict::Unknown`].
//! 3. The chain is complete: the climb reached a system root (Windows: `services.exe`,
//!    `wininit.exe` or `winlogon.exe` run from the system folder; elsewhere process 1). Whatever
//!    is gone above a root does not count: [`Verdict::User`].
//! 4. Windows only, where most chains have a parent that exited: the agent job of every running
//!    daemon can be read and the process is in none: [`Verdict::User`].
//! 5. Anything else, or a query that fails: [`Verdict::Unknown`].
//!
//! On Windows row 3 also needs the agent jobs to be readable.
//!
//! **A guard, not a boundary.** It stops the mistake and the plain case. An agent that sets out to
//! evade it is not certain to be caught, so [`Verdict::User`] is not proof; on Linux without
//! cgroups and on macOS a detached process that drops the mark is not tracked here.

#[cfg(windows)]
use std::cell::OnceCell;

use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

/// Set in the environment of every command the daemon runs for an agent.
pub const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

/// How many ancestors are read at most.
const MAX_DEPTH: usize = 128;

/// The daemon's program name (the extension is ignored), which every command it runs for an
/// agent descends from.
const DAEMON_NAME: &str = "imperium-core";

/// What the ancestor walk found.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// The mark is set here or on an ancestor, or an ancestor is the daemon itself.
    Agent,
    /// The climb reached a system root without either, or (Windows) a parent that exited, with
    /// this process outside every agent job (rows 3 and 4 of the module's text).
    User,
    /// Neither can be told (rows 2 and 5). Also what a record with no caller in it reads as:
    /// never [`Self::User`].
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

/// One process as the climb needs it.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    /// Its environment carries [`SPAWNED_MARK`].
    pub marked: bool,
    /// Its program is the daemon's.
    pub daemon: bool,
    /// It is in an agent's cgroup (Linux).
    pub agent_unit: bool,
    /// A service can have started it for somebody else, or that cannot be told.
    pub unsure: bool,
    /// It is `sshd` or a part of it.
    pub sshd: bool,
    /// A system root: nothing above it matters.
    pub root: bool,
    /// Neither a zombie nor dead.
    pub alive: bool,
    /// Its environment could be read and is not empty.
    pub environment_known: bool,
    pub parent: Option<u32>,
    /// When it started, in seconds since the epoch; 0 when it could not be read.
    pub started: u64,
}

/// Where the climb up the ancestors ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// At an agent's process, or a daemon.
    Agent,
    /// At a system root or the top of the table.
    Complete,
    /// At a parent that exited, or whose id a newer process has.
    Gap,
    /// Nothing can be said: a service on the way, a process that cannot be read, too deep.
    Stopped,
}

/// What [`climb`] found.
#[derive(Debug)]
pub struct Climbed {
    pub end: End,
    /// The `sshd` processes passed, nearest first.
    pub sshd: Vec<u32>,
}

/// Climbs from `pid` through `lookup`. A service on the way does not end the climb, since an
/// agent's process further up still counts.
pub fn climb(mut pid: u32, lookup: impl Fn(u32) -> Option<Entry>) -> Climbed {
    let mut sshd = Vec::new();
    let mut unsure = false;
    let mut below: Option<u64> = None;
    let end = 'climb: {
        for depth in 0..MAX_DEPTH {
            let Some(entry) = lookup(pid) else {
                break 'climb if depth == 0 { End::Stopped } else { End::Gap };
            };
            if let Some(below) = below {
                if entry.started != 0 && below != 0 {
                    if entry.started > below {
                        break 'climb End::Gap;
                    }
                } else if !entry.root {
                    break 'climb End::Stopped;
                }
            }
            // This process itself is never the daemon; only its ancestors are.
            if entry.marked || entry.agent_unit || (depth > 0 && entry.daemon) {
                break 'climb End::Agent;
            }
            unsure |= entry.unsure;
            if entry.sshd {
                sshd.push(pid);
            }
            if entry.root {
                break 'climb End::Complete;
            }
            match entry.parent {
                Some(parent) if parent != pid => {
                    below = Some(entry.started);
                    pid = parent;
                }
                _ => break 'climb End::Complete,
            }
        }
        End::Stopped
    };
    let end = match end {
        End::Agent => End::Agent,
        _ if unsure => End::Stopped,
        end => end,
    };
    Climbed { end, sshd }
}

/// The process table as it was when this was made.
pub struct Table {
    system: System,
    /// The process of the Task Scheduler; `None` when it could not be asked.
    #[cfg(windows)]
    scheduler: OnceCell<Option<Option<u32>>>,
}

impl Table {
    #[must_use]
    pub fn now() -> Self {
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_environ(UpdateKind::Always)
                .with_exe(UpdateKind::Always),
        );
        Table {
            system,
            #[cfg(windows)]
            scheduler: OnceCell::new(),
        }
    }

    /// The running daemons, whichever data folder each serves.
    #[must_use]
    pub fn daemons(&self) -> Vec<u32> {
        self.system
            .processes()
            .iter()
            .filter(|(_, process)| is_daemon(process.name(), process.exe()))
            .map(|(pid, _)| pid.as_u32())
            .collect()
    }

    #[must_use]
    pub fn entry(&self, pid: u32) -> Option<Entry> {
        let process = self.system.process(Pid::from_u32(pid))?;
        let mark = format!("{SPAWNED_MARK}=");
        let name = process.name().to_string_lossy().to_ascii_lowercase();
        let entry = Entry {
            marked: process
                .environ()
                .iter()
                .any(|entry| entry.to_string_lossy().starts_with(&mark)),
            daemon: is_daemon(process.name(), process.exe()),
            sshd: name.starts_with("sshd"),
            alive: !matches!(
                process.status(),
                ProcessStatus::Zombie | ProcessStatus::Dead
            ),
            environment_known: !process.environ().is_empty(),
            parent: process.parent().map(Pid::as_u32),
            started: process.start_time(),
            ..Entry::default()
        };
        #[cfg(windows)]
        let entry = self.of_windows(pid, &name, entry);
        #[cfg(not(windows))]
        let entry = of_unix(pid, entry);
        Some(entry)
    }

    /// What only Windows tells.
    #[cfg(windows)]
    fn of_windows(&self, pid: u32, name: &str, mut entry: Entry) -> Entry {
        use imperium_limits::windows::{is_system_program, process_created, service_process};

        if entry.started == 0 {
            entry.started = process_created(pid).unwrap_or(0);
        }
        entry.root = matches!(name, "services.exe" | "wininit.exe" | "winlogon.exe")
            && is_system_program(pid, name);
        let scheduler = self
            .scheduler
            .get_or_init(|| service_process("Schedule").ok());
        entry.unsure = name == "wmiprvse.exe"
            || match scheduler {
                Some(scheduler) => scheduler.is_some() && entry.parent == *scheduler,
                None => true,
            };
        entry
    }
}

/// What only Linux and macOS tell.
#[cfg(not(windows))]
fn of_unix(pid: u32, mut entry: Entry) -> Entry {
    entry.root = pid == 1;
    #[cfg(target_os = "linux")]
    match std::fs::read_to_string(format!("/proc/{pid}/cgroup")) {
        Ok(text) => (entry.agent_unit, entry.unsure) = units(&text),
        Err(_) => entry.unsure = true,
    }
    entry
}

/// Whether the text of `/proc/<pid>/cgroup` puts the process in an agent's cgroup (a daemon's
/// unit below `total`, or a code-mode worker's), and whether in a transient `run-*` unit, which
/// anybody can have the user's service manager start.
#[cfg(any(target_os = "linux", test))]
fn units(cgroup: &str) -> (bool, bool) {
    let mut agent = false;
    let mut transient = false;
    for line in cgroup.lines() {
        let mut total = false;
        for part in line.rsplit(':').next().unwrap_or_default().split('/') {
            agent |= (total && part.starts_with("u-")) || part.starts_with("imperium-script-");
            total |= part == "total";
            transient |= part.starts_with("run-")
                && (part.ends_with(".scope") || part.ends_with(".service"));
        }
    }
    (agent, transient)
}

fn walk() -> Verdict {
    if std::env::var_os(SPAWNED_MARK).is_some() {
        return Verdict::Agent;
    }
    let pid = std::process::id();
    let table = Table::now();
    let climbed = climb(pid, |pid| table.entry(pid));
    // Over SSH on Windows the command is not at the machine, as for the daemon.
    if cfg!(windows) && !climbed.sshd.is_empty() && climbed.end != End::Agent {
        return Verdict::Unknown;
    }
    #[cfg(windows)]
    let membership = membership(
        pid,
        &table.daemons(),
        imperium_limits::windows::in_agent_job,
    );
    #[cfg(not(windows))]
    let membership = Membership::Outside;
    settle(climbed.end, membership, cfg!(windows))
}

/// Where a process stands to the agent jobs of the running daemons (Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Membership {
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
pub fn membership(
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

/// The verdict from the end of the climb and the agent jobs. `gaps_are_normal` on Windows,
/// where a parent that exited leaves a gap in most chains.
#[must_use]
pub fn settle(end: End, membership: Membership, gaps_are_normal: bool) -> Verdict {
    match (end, membership) {
        (End::Agent, _) | (_, Membership::Inside) => Verdict::Agent,
        (End::Complete, Membership::Outside) => Verdict::User,
        (End::Gap, Membership::Outside) if gaps_are_normal => Verdict::User,
        _ => Verdict::Unknown,
    }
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

    /// A process table for [`climb`]: `(pid, parent, started, name)`. `services.exe` and pid 1
    /// are system roots, `marked` carries the mark.
    fn table(rows: &[(u32, Option<u32>, u64, &str)]) -> impl Fn(u32) -> Option<Entry> {
        let rows: Vec<_> = rows
            .iter()
            .map(|&(pid, parent, started, name)| (pid, parent, started, name.to_owned()))
            .collect();
        move |pid| {
            rows.iter()
                .find(|row| row.0 == pid)
                .map(|(pid, parent, started, name)| Entry {
                    marked: name == "marked",
                    daemon: is_daemon(OsStr::new(name), None),
                    unsure: name == "WmiPrvSE.exe",
                    root: *pid == 1 || name == "services.exe",
                    parent: *parent,
                    started: *started,
                    ..Entry::default()
                })
        }
    }

    fn end(rows: &[(u32, Option<u32>, u64, &str)]) -> End {
        climb(30, table(rows)).end
    }

    #[test]
    fn a_chain_is_complete_at_a_system_root_whatever_is_gone_above_it() {
        let packaged = [
            (30, Some(20), 500, "imperium.exe"),
            (20, Some(15), 400, "app.exe"),
            (15, Some(12), 300, "sihost.exe"),
            (12, Some(10), 200, "svchost.exe"),
            (10, Some(4), 0, "services.exe"),
        ];
        assert_eq!(end(&packaged), End::Complete);
        let unix = [(30, Some(1), 300, "imperium"), (1, Some(0), 0, "init")];
        assert_eq!(end(&unix), End::Complete);
    }

    #[test]
    fn a_marked_ancestor_or_the_daemon_above_is_an_agent() {
        for above in ["marked", "imperium-core"] {
            let rows = [(30, Some(20), 300, "imperium"), (20, None, 200, above)];
            assert_eq!(end(&rows), End::Agent, "{above}");
        }
        // Even with a service between them.
        let through = [
            (30, Some(20), 300, "imperium"),
            (20, Some(10), 200, "WmiPrvSE.exe"),
            (10, None, 100, "marked"),
        ];
        assert_eq!(end(&through), End::Agent);
        // The process itself bearing the daemon's name is not the daemon above it.
        assert_eq!(end(&[(30, None, 300, "imperium-core")]), End::Complete);
    }

    #[test]
    fn a_parent_that_exited_or_whose_id_was_taken_is_a_gap() {
        let exited = [(30, Some(20), 300, "cmd.exe")];
        assert_eq!(end(&exited), End::Gap);
        let reused = [(30, Some(20), 300, "cmd.exe"), (20, None, 350, "other.exe")];
        assert_eq!(end(&reused), End::Gap);
        // A parent started in the same second as its child is still the parent.
        let same_second = [(30, Some(20), 200, "cmd"), (20, None, 200, "init")];
        assert_eq!(end(&same_second), End::Complete);
    }

    #[test]
    fn a_service_or_what_cannot_be_read_stops_the_climb() {
        let by_wmi = [
            (30, Some(20), 300, "cmd.exe"),
            (20, Some(10), 200, "WmiPrvSE.exe"),
            (10, Some(4), 100, "services.exe"),
        ];
        assert_eq!(end(&by_wmi), End::Stopped);
        let unread = [(30, Some(20), 300, "cmd"), (20, None, 0, "other")];
        assert_eq!(end(&unread), End::Stopped);
        assert_eq!(climb(99, table(&[])).end, End::Stopped);
        let deep: Vec<_> = (30..=30 + MAX_DEPTH as u32)
            .map(|pid| (pid, Some(pid + 1), 1000 - u64::from(pid), "sh"))
            .collect();
        assert_eq!(end(&deep), End::Stopped);
    }

    #[test]
    fn an_agents_or_a_transient_cgroup_is_told_from_a_desktops() {
        let unit = "0::/user.slice/x/imperium-core-7-a.scope/total/s-1/u-4\n";
        assert_eq!(units(unit), (true, false));
        assert_eq!(units("0::/a/imperium-script-7-1\n"), (true, false));
        assert_eq!(units("0::/user.slice/a/run-u12.service\n"), (false, true));
        let desktop = "0::/user.slice/user@1000.service/app.slice/app-gnome-t-9.scope\n";
        assert_eq!(units(desktop), (false, false));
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
        for end in [End::Agent, End::Complete, End::Gap, End::Stopped] {
            assert_eq!(settle(end, Membership::Inside, true), Verdict::Agent);
        }
    }

    #[test]
    fn a_process_outside_every_job_is_the_users_unless_the_climb_stopped() {
        let outside = membership(30, &[4, 8], jobs(&[(4, &[]), (8, &[31])]));
        assert_eq!(outside, Membership::Outside);
        assert_eq!(settle(End::Complete, outside, true), Verdict::User);
        assert_eq!(settle(End::Gap, outside, true), Verdict::User);
        assert_eq!(settle(End::Gap, outside, false), Verdict::Unknown);
        assert_eq!(settle(End::Stopped, outside, true), Verdict::Unknown);
        assert_eq!(settle(End::Agent, outside, true), Verdict::Agent);
    }

    #[test]
    fn where_an_agent_job_cannot_be_asked_nothing_is_the_users() {
        let no_daemon = membership(30, &[], jobs(&[]));
        assert_eq!(no_daemon, Membership::NotEnforced);
        let one_without = membership(30, &[4, 8], jobs(&[(8, &[31])]));
        assert_eq!(one_without, Membership::NotEnforced);
        for end in [End::Complete, End::Gap, End::Stopped] {
            let verdict = settle(end, Membership::NotEnforced, true);
            assert_eq!(verdict, Verdict::Unknown);
        }
        let agent = settle(End::Agent, Membership::NotEnforced, true);
        assert_eq!(agent, Verdict::Agent);
    }

    #[test]
    fn a_daemons_helper_in_its_job_needs_no_job_of_its_own() {
        // 12 runs the daemon's program and has no job, but is in the job of 8.
        let helper = membership(30, &[8, 12], jobs(&[(8, &[12])]));
        assert_eq!(helper, Membership::Outside);
    }
}
