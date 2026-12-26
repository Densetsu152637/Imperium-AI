//! Tracks the Linux cgroup or polled process tree and owns its stop path.

use rustix::process::{Pid, Signal};
use std::os::fd::OwnedFd;
use tokio::io::unix::AsyncFd;

use super::*;
use crate::process_identity::{
    Observation, fallback_exit_confirmed, retain_known, unmeasured_usage,
};

pub(crate) struct Monitor {
    pub(super) os: Arc<UnitOs>,
    pub(super) watch: Option<AsyncFd<OwnedFd>>,
    pub(super) leader_start: Option<u64>,
    /// The fallback's view of the unit: every process seen in it, with its start time. A
    /// descendant that left the group (`setsid`, `setpgid`) or outlived its parent stays tracked
    /// through it, and a reused process id (another start time) is not mistaken for it.
    pub(super) known: HashMap<i32, u64>,
}

impl Monitor {
    pub(crate) fn interval(&self) -> Duration {
        match self.os.kind {
            Kind::Cgroup(_) => CGROUP_SAMPLE,
            Kind::Fallback { .. } => POLL,
        }
    }

    pub(crate) fn check(&mut self) -> Option<(Limit, u64)> {
        let caps = self.os.caps();
        let os = Arc::clone(&self.os);
        match &os.kind {
            Kind::Cgroup(cgroup) => {
                // A unit whose use cannot be read is stopped, not left unmeasured.
                if cgroup.read("memory.current").is_err() {
                    return Some((Limit::Unmeasured, 0));
                }
                let _ = self.os.usage();
                // The kernel stops a memory overrun itself (oom.group); a refused fork only fails
                // the fork, so the daemon stops the unit.
                self.cgroup_limit(cgroup)
            }
            Kind::Fallback { pgid } => {
                let tree = self.members(*pgid);
                let has_polled_caps =
                    caps.memory_bytes.is_some() || caps.processes.is_some() || caps.tasks.is_some();
                if let Some(limit) = unmeasured_usage(tree.unresolved, has_polled_caps) {
                    return Some(limit);
                }
                let mut memory = 0_u64;
                for member in &tree.members {
                    match member.memory {
                        Some(bytes) => memory += bytes,
                        None if caps.memory_bytes.is_some() => return Some((Limit::Unmeasured, 0)),
                        None => {}
                    }
                }
                let processes = u32::try_from(tree.members.len()).unwrap_or(u32::MAX);
                let tasks: u32 = tree.members.iter().map(|member| member.threads).sum();
                self.os.shared.sample(memory, processes, tasks);
                if let Some(cap) = caps.memory_bytes.filter(|&cap| memory > cap) {
                    return Some((Limit::Memory, cap));
                }
                if let Some(cap) = caps.processes.filter(|&cap| processes > cap) {
                    return Some((Limit::Processes, u64::from(cap)));
                }
                if let Some(cap) = caps.tasks.filter(|&cap| tasks > cap) {
                    return Some((Limit::Tasks, u64::from(cap)));
                }
                None
            }
        }
    }

    /// What the unit's event counters show stopped it, if anything.
    fn cgroup_limit(&self, cgroup: &UnitCgroup) -> Option<(Limit, u64)> {
        let caps = self.os.caps();
        let memory = cgroup.read("memory.events").unwrap_or_default();
        if field(&memory, "oom_kill").unwrap_or(0) > 0 {
            // The unit's own limit counts in its `oom`; an ancestor's (the session or the total)
            // does not.
            return Some(if field(&memory, "oom").unwrap_or(0) > 0 {
                (Limit::Memory, caps.memory_bytes.unwrap_or(0))
            } else if self.os.in_session {
                (Limit::SessionMemory, 0)
            } else {
                (Limit::TotalMemory, 0)
            });
        }
        let refused = cgroup
            .read("pids.events")
            .ok()
            .and_then(|text| field(&text, "max"))
            .unwrap_or(0);
        (refused > 0).then(|| (Limit::Tasks, caps.tasks.map(u64::from).unwrap_or(0)))
    }

    /// A successfully identified process stays tracked when a later poll cannot read it.
    fn members(&mut self, pgid: i32) -> TreeSample {
        let (table, census_complete) = proc_census();
        let retained = retain_known(&mut self.known, |pid| match table.get(&pid) {
            Some(stat) if stat.exited => Observation::Exited,
            Some(stat) => Observation::Running(stat.start),
            None if pid_absent(pid) => Observation::Exited,
            None => Observation::Unreadable,
        });
        // An unreadable leader cannot establish that a numeric group still belongs to us.
        let leader = table.get(&pgid);
        let leader_absent = leader.is_none() && pid_absent(pgid);
        let group_matches =
            leader_absent || leader.is_some_and(|stat| Some(stat.start) == self.leader_start);
        let mut set: HashSet<i32> = retained.verified.into_iter().collect();
        if group_matches {
            set.extend(
                table
                    .iter()
                    .filter_map(|(&pid, stat)| (stat.pgrp == pgid).then_some(pid)),
            );
        }
        loop {
            let before = set.len();
            for (&pid, stat) in &table {
                if set.contains(&stat.ppid) {
                    set.insert(pid);
                }
            }
            if set.len() == before {
                break;
            }
        }
        let members = set
            .into_iter()
            .filter_map(|pid| {
                let stat = table.get(&pid)?;
                if stat.exited {
                    return None;
                }
                Some(Member {
                    pid,
                    start: stat.start,
                    threads: stat.threads,
                    memory: memory_of(pid),
                })
            })
            .collect::<Vec<_>>();
        self.known
            .extend(members.iter().map(|member| (member.pid, member.start)));
        TreeSample {
            members,
            census_complete,
            unresolved: retained.unresolved,
        }
    }

    pub(crate) async fn changed(&mut self) {
        let Some(watch) = &self.watch else {
            return std::future::pending().await;
        };
        let failed = match watch.readable().await {
            Ok(mut guard) => {
                // Drain the events; what changed is read from the files themselves.
                let mut buf = [0_u8; 1024];
                while rustix::io::read(watch.get_ref(), &mut buf[..]).is_ok_and(|n| n > 0) {}
                guard.clear_ready();
                false
            }
            Err(_) => true,
        };
        if failed {
            self.watch = None;
            std::future::pending::<()>().await;
        }
    }

    pub(crate) fn kill(&mut self) {
        let os = Arc::clone(&self.os);
        match &os.kind {
            Kind::Cgroup(cgroup) => cgroup.kill(),
            Kind::Fallback { pgid } => {
                let pgid = *pgid;
                // Called only while the leader is unreaped: the group id is still its own.
                if let Some(group) = Pid::from_raw(pgid) {
                    let _ = rustix::process::kill_process_group(group, Signal::KILL);
                }
                // And the members that left the group.
                for member in self.members(pgid).members {
                    kill_checked(member.pid, member.start);
                }
            }
        }
    }

    pub(crate) fn after_exit(&mut self) -> Option<(Limit, u64)> {
        let os = Arc::clone(&self.os);
        let Kind::Cgroup(cgroup) = &os.kind else {
            return None;
        };
        let _ = self.os.usage();
        self.cgroup_limit(cgroup)
    }

    /// Whether any process of the unit is left.
    pub(crate) fn alive(&mut self) -> bool {
        let os = Arc::clone(&self.os);
        match &os.kind {
            Kind::Cgroup(cgroup) => !cgroup.procs().is_empty(),
            Kind::Fallback { pgid } => {
                let pgid = *pgid;
                let _ = self.members(pgid);
                !self.known.is_empty()
            }
        }
    }

    pub(crate) fn confirmed_empty(&mut self) -> bool {
        let os = Arc::clone(&self.os);
        match &os.kind {
            Kind::Cgroup(cgroup) => {
                cgroup
                    .read("cgroup.events")
                    .ok()
                    .and_then(|events| field(&events, "populated"))
                    == Some(0)
            }
            Kind::Fallback { pgid } => {
                let sample = self.members(*pgid);
                fallback_exit_confirmed(
                    sample.census_complete,
                    &self.known,
                    self.leader_start,
                    || {
                        let current_start = proc_stat(*pgid).map(|stat| stat.start);
                        let group_absent = Pid::from_raw(*pgid).is_some_and(|group| {
                            rustix::process::test_kill_process_group(group)
                                == Err(rustix::io::Errno::SRCH)
                        });
                        (current_start, group_absent)
                    },
                )
            }
        }
    }

    pub(crate) async fn kill_remaining(&mut self) {
        let os = Arc::clone(&self.os);
        match &os.kind {
            Kind::Cgroup(cgroup) => {
                cgroup.kill();
                for _ in 0..100 {
                    if cgroup.procs().is_empty() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            Kind::Fallback { pgid } => {
                // The leader is reaped, so ids could in principle be reused: each member is
                // signalled through a pidfd whose start time still matches.
                let pgid = *pgid;
                for _ in 0..50 {
                    let sample = self.members(pgid);
                    if self.known.is_empty() {
                        break;
                    }
                    for member in sample.members {
                        kill_checked(member.pid, member.start);
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        }
    }
}

/// Kills `pid` through a pidfd, only if it is still the process that started at `start`.
fn kill_checked(pid: i32, start: u64) {
    let Some(id) = Pid::from_raw(pid) else {
        return;
    };
    let Ok(fd) = rustix::process::pidfd_open(id, rustix::process::PidfdFlags::empty()) else {
        return;
    };
    // The pidfd pins this process: if its start time matches now, the signal reaches it.
    if proc_stat(pid).is_some_and(|stat| stat.start == start) {
        let _ = rustix::process::pidfd_send_signal(&fd, Signal::KILL);
    }
}

struct TreeSample {
    members: Vec<Member>,
    census_complete: bool,
    unresolved: bool,
}

struct Member {
    pid: i32,
    start: u64,
    threads: u32,
    /// PSS, or RSS where PSS cannot be read; `None` when neither can, for a running process.
    memory: Option<u64>,
}
