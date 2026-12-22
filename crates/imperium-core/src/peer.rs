//! Whether a local connection comes from a process the daemon did not start.
//!
//! Trust in a mod and "approved at a prompt" are grants only a person at a terminal may make
//! (`mods.install` with `trusted` or `interactive`). The daemon cannot see the terminal, but on
//! the local socket the operating system tells it which process is calling (`SO_PEERCRED`, or
//! `GetNamedPipeClientProcessId`), and every command an agent runs (`run_command`, background
//! commands, hooks, the OS sandbox and container runners) is a descendant of the daemon and
//! carries [`SPAWNED_MARK`]. So a grant is honoured only when the caller is on the local socket
//! and the check below passes. It **fails closed**: anything it cannot establish is a refusal.
//!
//! * The peer must still be in the process table, not a zombie or dead, and must have started
//!   no later than the moment its connection was accepted (otherwise the id was reused by a new
//!   process).
//! * Its environment must be readable and non-empty (an unreadable environment, as of an
//!   elevated terminal, is refused: run the command from a terminal of your own privilege).
//! * Neither the peer nor any ancestor walked is the daemon, carries [`SPAWNED_MARK`], or is
//!   `sshd` (a command run over SSH, including `ssh localhost`, gets no grant: run it at the
//!   machine's own terminal).
//!
//! **Evaluation sessions** have one exception, [`is_remote_ssh`]: their options may also be given
//! by a person logged in over SSH from another machine. The same walk applies (the daemon and the
//! mark refuse as ever), and the client's address must be known from the system and be another
//! machine's (`ssh.rs`), so that `ssh` from this machine to itself gives an agent nothing. A client
//! forwarded over SSH, whose peer is `sshd` itself, stays refused: its process is not known. What
//! the address cannot show is a login that hops through another machine and back.
//!
//! **An administrator's SSH session on Windows** is elevated, so a daemon that is not cannot read
//! its environment, and it stays refused (#687). Being elevated below a remote `sshd` does not show
//! that no agent started the process:
//!
//! * A person may run a second, elevated daemon in such a session. The commands of its agents are
//!   elevated and below the same `sshd`, and the mark they carry is what cannot be read.
//! * Admitting only a chain of known shells up to `sshd` would leave that daemon's commands out
//!   only while every process between them runs. The id of one that has exited may since be that
//!   of a shell of the session, and only the times at which both started tell such a parent from
//!   the real one. `sysinfo` has no start time (0) for a process the daemon may not open, such as
//!   the `sshd` service.
//!
//! Accepting one therefore needs start times that do not depend on opening the process.
//!
//! The walk follows each parent until the table shows none. On Windows a parent that has exited
//! is no longer linked, so the chain can end early; the mark in the peer's own environment,
//! which survives the parent exiting, is what covers that case.
//!
//! Not a boundary against an agent that is trying to evade it: one that detaches a process and
//! clears its environment, or reaches the daemon some other way, is not caught. It stops the
//! mistake and the plain case, an agent's shell running the CLI.
//!
//! **On a server** (`daemon.server`) no grant is made at all, whatever the peer: [`may_grant`]
//! takes the daemon's state and refuses before any process is looked at, so every caller
//! inherits it. A daemon in a container cannot tell from its own `/proc` that it is in one
//! (Docker, Podman, distrobox and toolbox mount a fresh `/proc`), so server mode is the rule
//! there, set by the image.

use std::net::IpAddr;

use imperium_tools::SPAWNED_MARK;
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

mod ssh;

/// Most parents walked, in case the table is cyclic.
const MAX_DEPTH: usize = 128;
/// How much later than the accept time a peer may have started, in seconds, for clock rounding.
const START_SLACK_SECS: u64 = 2;

/// Why a grant was not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// The daemon runs as a server (`daemon.server`): nobody makes grants there.
    Server,
    /// The peer failed the checks of the module documentation.
    NotAPerson,
}

/// Whether the process `peer`, whose connection to `daemon` was accepted at `accepted_at` (Unix
/// seconds), may make grants: never on a server, otherwise see the module documentation.
pub(crate) fn may_grant(
    daemon: &crate::DaemonState,
    peer: u32,
    accepted_at: u64,
) -> Result<(), Refused> {
    if daemon.settings().daemon.server {
        return Err(Refused::Server);
    }
    if may_grant_from(peer, std::process::id(), Some(accepted_at)) {
        Ok(())
    } else {
        Err(Refused::NotAPerson)
    }
}

/// The walk of [`may_grant`] for a daemon with process id `daemon`; `accepted_at` of `None`
/// skips the check that the peer did not start after its connection.
pub(crate) fn may_grant_from(peer: u32, daemon: u32, accepted_at: Option<u64>) -> bool {
    on_this_machine(|machine| caller(machine, peer, daemon, accepted_at) == Caller::Person)
}

/// Whether the process `peer`, whose connection to `daemon` was accepted at `accepted_at` (Unix
/// seconds), was started by a person logged in over SSH from another machine: see the module
/// documentation. Never on a server. It makes no grant; only the options of an evaluation session
/// ask it.
pub(crate) fn is_remote_ssh(daemon: &crate::DaemonState, peer: u32, accepted_at: u64) -> bool {
    if daemon.settings().daemon.server {
        return false;
    }
    on_this_machine(|machine| {
        let Caller::OverSsh(sshd) = caller(machine, peer, std::process::id(), Some(accepted_at))
        else {
            return false;
        };
        machine.ssh_clients(&sshd).is_some_and(|clients| {
            !clients.is_empty()
                && clients
                    .iter()
                    .all(|client| machine.is_another_machine(*client))
        })
    })
}

/// What the checks ask of the machine: [`ThisMachine`], or a test's own.
trait Machine {
    fn process(&self, pid: u32) -> Option<Process>;
    /// The clients that a session under the processes `sshd` (nearest first) may come from;
    /// `None` when that cannot be established.
    fn ssh_clients(&self, sshd: &[u32]) -> Option<Vec<IpAddr>>;
    /// Whether `client` is certainly not this machine's.
    fn is_another_machine(&self, client: IpAddr) -> bool;
}

/// One entry of the process table.
#[derive(Debug, Clone)]
struct Process {
    name: String,
    parent: Option<u32>,
    /// Unix seconds.
    started: u64,
    /// Neither a zombie nor dead.
    alive: bool,
    /// Its environment could be read and is not empty.
    environment_known: bool,
    /// It carries [`SPAWNED_MARK`].
    marked: bool,
}

/// The process table as it was when this was made, and the system's own networking.
struct ThisMachine {
    system: System,
}

impl ThisMachine {
    fn now() -> Self {
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_environ(UpdateKind::Always),
        );
        ThisMachine { system }
    }
}

impl Machine for ThisMachine {
    fn process(&self, pid: u32) -> Option<Process> {
        let process = self.system.process(Pid::from_u32(pid))?;
        let mark = format!("{SPAWNED_MARK}=");
        Some(Process {
            name: process.name().to_string_lossy().into_owned(),
            parent: process.parent().map(Pid::as_u32),
            started: process.start_time(),
            alive: !matches!(
                process.status(),
                ProcessStatus::Zombie | ProcessStatus::Dead
            ),
            environment_known: !process.environ().is_empty(),
            marked: process
                .environ()
                .iter()
                .any(|entry| entry.to_string_lossy().starts_with(&mark)),
        })
    }

    fn ssh_clients(&self, sshd: &[u32]) -> Option<Vec<IpAddr>> {
        ssh::clients(sshd)
    }

    fn is_another_machine(&self, client: IpAddr) -> bool {
        ssh::is_another_machine(client)
    }
}

/// Runs `ask` on this machine, or on the one a test put in its place (`testing::pretend`).
fn on_this_machine(ask: impl FnOnce(&dyn Machine) -> bool) -> bool {
    #[cfg(test)]
    if let Some(machine) = testing::pretended() {
        return ask(&machine);
    }
    ask(&ThisMachine::now())
}

/// What the walk makes of a caller.
#[derive(Debug, PartialEq, Eq)]
enum Caller {
    /// A process of the user's own on this machine.
    Person,
    /// One that passes every check but for running under these `sshd` processes, nearest first.
    OverSsh(Vec<u32>),
    NotAPerson,
}

fn caller(machine: &dyn Machine, peer: u32, daemon: u32, accepted_at: Option<u64>) -> Caller {
    // PID 0 is what a peer outside the daemon's PID namespace reads as (the host's `sshd`
    // forwarding into a container): nobody to vouch for.
    if peer == 0 {
        return Caller::NotAPerson;
    }
    // The peer itself: present, alive, started before it connected, with a readable environment,
    // and not `sshd` forwarding for a process elsewhere.
    let Some(process) = machine.process(peer) else {
        return Caller::NotAPerson;
    };
    if !process.alive
        || accepted_at.is_some_and(|at| process.started > at.saturating_add(START_SLACK_SECS))
        || !process.environment_known
        || is_sshd(&process)
    {
        return Caller::NotAPerson;
    }
    let mut pid = peer;
    let mut sshd = Vec::new();
    for _ in 0..MAX_DEPTH {
        if pid == daemon {
            return Caller::NotAPerson;
        }
        let process = machine.process(pid);
        if let Some(process) = &process {
            if process.marked {
                return Caller::NotAPerson;
            }
            if is_sshd(process) {
                sshd.push(pid);
            }
        }
        match process.and_then(|process| process.parent) {
            Some(parent) if parent != pid => pid = parent,
            _ if sshd.is_empty() => return Caller::Person,
            _ => return Caller::OverSsh(sshd),
        }
    }
    Caller::NotAPerson
}

/// `sshd`, and the names OpenSSH gives its parts (`sshd-session`, `sshd-auth`).
fn is_sshd(process: &Process) -> bool {
    process.name.to_lowercase().starts_with("sshd")
}

/// A machine for tests, in place of the one they run on.
#[cfg(test)]
pub(crate) mod testing {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::net::IpAddr;

    use super::{Machine, Process};

    /// The `imperium` command of a [`FakeMachine`].
    pub(crate) const COMMAND: u32 = 4_000_000_010;
    const SHELL: u32 = 4_000_000_009;
    const SSHD_SESSION: u32 = 4_000_000_008;
    const SSHD: u32 = 4_000_000_007;
    /// Another daemon, in the SSH session.
    const ENGINE: u32 = 4_000_000_006;

    #[derive(Debug, Clone)]
    pub(crate) struct FakeMachine {
        processes: HashMap<u32, Process>,
        clients: Option<Vec<IpAddr>>,
        own: Vec<IpAddr>,
    }

    impl FakeMachine {
        /// [`COMMAND`] in a shell in a terminal of this machine.
        pub(crate) fn at_the_terminal() -> Self {
            let mut machine = FakeMachine {
                processes: HashMap::new(),
                clients: None,
                own: vec!["192.0.2.1".parse().unwrap()],
            };
            machine.add(COMMAND, "imperium", Some(SHELL));
            machine.add(SHELL, "bash", None);
            machine
        }

        /// [`COMMAND`] in a shell over SSH from `clients` (`None`: not known), on a machine that
        /// has the address 192.0.2.1.
        pub(crate) fn over_ssh(clients: Option<&[&str]>) -> Self {
            let mut machine = Self::at_the_terminal();
            machine.clients =
                clients.map(|all| all.iter().map(|client| client.parse().unwrap()).collect());
            machine.add(SHELL, "bash", Some(SSHD_SESSION));
            machine.add(SSHD_SESSION, "sshd-session", Some(SSHD));
            machine.add(SSHD, "sshd", None);
            machine
        }

        fn add(&mut self, pid: u32, name: &str, parent: Option<u32>) {
            let process = Process {
                name: name.into(),
                parent,
                started: 0,
                alive: true,
                environment_known: true,
                marked: false,
            };
            self.processes.insert(pid, process);
        }

        /// The command carries the spawn mark.
        pub(crate) fn marked(self) -> Self {
            self.marked_at(COMMAND)
        }

        /// The daemon cannot read the command's environment, as when the command is elevated and
        /// the daemon is not (an administrator's SSH session on Windows).
        pub(crate) fn unreadable(mut self) -> Self {
            self.processes.get_mut(&COMMAND).unwrap().environment_known = false;
            self
        }

        /// The command's shell was started by an agent of another daemon that a person
        /// runs in the SSH session.
        pub(crate) fn started_by_an_agent_in_the_session(mut self) -> Self {
            self.add(SHELL, "bash", Some(ENGINE));
            self.add(ENGINE, "imperium", Some(SSHD_SESSION));
            self.marked_at(SHELL).marked()
        }

        /// The daemon can read no process's environment, so it sees no mark either.
        pub(crate) fn hidden(mut self) -> Self {
            for process in self.processes.values_mut() {
                process.environment_known = false;
                process.marked = false;
            }
            self
        }

        /// What started `sshd` carries the spawn mark.
        pub(crate) fn sshd_marked(self) -> Self {
            self.marked_at(SSHD)
        }

        fn marked_at(mut self, pid: u32) -> Self {
            self.processes.get_mut(&pid).unwrap().marked = true;
            self
        }

        /// `sshd` is a descendant of the process `daemon`.
        pub(crate) fn sshd_under(mut self, daemon: u32) -> Self {
            self.processes.get_mut(&SSHD).unwrap().parent = Some(daemon);
            self
        }

        /// The connection is `sshd`'s own, forwarding for a client elsewhere.
        pub(crate) fn forwarded(mut self) -> Self {
            self.add(COMMAND, "sshd-session", Some(SSHD));
            self
        }
    }

    impl Machine for FakeMachine {
        fn process(&self, pid: u32) -> Option<Process> {
            self.processes.get(&pid).cloned()
        }

        fn ssh_clients(&self, sshd: &[u32]) -> Option<Vec<IpAddr>> {
            assert!(sshd.ends_with(&[SSHD]), "{sshd:?}");
            self.clients.clone()
        }

        fn is_another_machine(&self, client: IpAddr) -> bool {
            !client.is_loopback() && !self.own.contains(&client)
        }
    }

    thread_local! {
        static PRETENDED: RefCell<Option<FakeMachine>> = const { RefCell::new(None) };
    }

    pub(super) fn pretended() -> Option<FakeMachine> {
        PRETENDED.with_borrow(Clone::clone)
    }

    /// Puts `machine` in place of the real one for this thread, until the guard is dropped.
    #[must_use]
    pub(crate) fn pretend(machine: FakeMachine) -> Pretending {
        PRETENDED.set(Some(machine));
        Pretending
    }

    pub(crate) struct Pretending;

    impl Drop for Pretending {
        fn drop(&mut self) {
            PRETENDED.set(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::testing::{COMMAND, FakeMachine, pretend};
    use super::*;

    /// A process that lives a few seconds, as a child of this one.
    fn child(marked: bool) -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "6", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("5");
            command
        };
        if marked {
            command.env(SPAWNED_MARK, "1");
        } else {
            // Whoever runs these tests (an agent's shell, say) may carry the mark itself.
            command.env_remove(SPAWNED_MARK);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn settle() {
        // Give the process table a moment to show a new process and its environment.
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    #[test]
    fn a_descendant_of_the_daemon_may_not_grant() {
        // This test process stands in for the daemon; its child is what an agent's shell is.
        let mut agent = child(false);
        settle();
        assert!(!may_grant_from(agent.id(), std::process::id(), None));
        // The daemon itself is not a person's terminal either.
        assert!(!may_grant_from(
            std::process::id(),
            std::process::id(),
            None
        ));
        let _ = agent.kill();
        let _ = agent.wait();
    }

    #[test]
    fn a_process_outside_the_daemons_tree_may_grant() {
        // The same child, judged by a "daemon" that is some other process: it is not below it.
        let mut person = child(false);
        settle();
        assert!(may_grant_from(person.id(), u32::MAX - 1, None));
        let _ = person.kill();
        let _ = person.wait();
    }

    #[test]
    fn a_marked_process_may_not_grant_even_outside_the_tree() {
        // An orphan keeps its environment, so the mark still gives it away.
        let mut orphan = child(true);
        settle();
        assert!(!may_grant_from(orphan.id(), u32::MAX - 1, None));
        let _ = orphan.kill();
        let _ = orphan.wait();
    }

    #[test]
    fn a_process_that_started_after_its_connection_is_a_reused_id() {
        let mut late = child(false);
        settle();
        // Accepted a minute before it started: the id was reused.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(!may_grant_from(late.id(), u32::MAX - 1, Some(now - 60)));
        assert!(may_grant_from(late.id(), u32::MAX - 1, Some(now + 60)));
        let _ = late.kill();
        let _ = late.wait();
    }

    #[test]
    fn a_process_that_is_gone_cannot_be_vouched_for() {
        let mut gone = child(false);
        let pid = gone.id();
        let _ = gone.kill();
        let _ = gone.wait();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!may_grant_from(pid, u32::MAX - 1, None));
    }

    fn daemon(server: bool) -> (std::sync::Arc<crate::DaemonState>, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        let mut settings =
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap();
        settings.daemon.server = server;
        let state =
            crate::DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        (state, home)
    }

    /// The production entry point refuses every grant on a server before any process is looked
    /// at; off a server the same peer is judged by the walk (here: a descendant of this process,
    /// which stands in for the daemon, so not a person).
    #[test]
    fn a_server_makes_no_grant_through_the_production_entry_point() {
        let mut person = child(false);
        settle();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (server, _home) = daemon(true);
        assert_eq!(may_grant(&server, person.id(), now), Err(Refused::Server));
        assert_eq!(may_grant(&server, 0, now), Err(Refused::Server));
        let (desktop, _home) = daemon(false);
        assert_eq!(
            may_grant(&desktop, person.id(), now),
            Err(Refused::NotAPerson)
        );
        let _ = person.kill();
        let _ = person.wait();
    }

    /// (makes grants, counts as a person over SSH from another machine) for the command of
    /// `machine`.
    fn verdict(machine: FakeMachine, server: bool) -> (bool, bool) {
        let (daemon, _home) = daemon(server);
        let _pretending = pretend(machine);
        (
            may_grant(&daemon, COMMAND, 0).is_ok(),
            is_remote_ssh(&daemon, COMMAND, 0),
        )
    }

    const REMOTE: Option<&[&str]> = Some(&["203.0.113.7"]);

    #[test]
    fn a_login_from_another_machine_is_told_from_a_grant() {
        assert_eq!(verdict(FakeMachine::over_ssh(REMOTE), false), (false, true));
        // A person at the machine makes grants and is not over SSH.
        assert_eq!(
            verdict(FakeMachine::at_the_terminal(), false),
            (true, false)
        );
    }

    #[test]
    fn ssh_from_this_machine_or_from_an_unknown_client_is_refused() {
        for clients in [
            Some(&["127.0.0.1"][..]),
            Some(&["::1"]),
            Some(&["192.0.2.1"]),
            // One of several that is this machine's own is enough.
            Some(&["203.0.113.7", "127.0.0.1"]),
            Some(&[]),
            None,
        ] {
            assert_eq!(
                verdict(FakeMachine::over_ssh(clients), false),
                (false, false),
                "{clients:?}"
            );
        }
    }

    #[test]
    fn the_mark_the_daemon_and_a_server_refuse_a_remote_login_too() {
        let remote = || FakeMachine::over_ssh(REMOTE);
        for (what, machine) in [
            ("a marked command", remote().marked()),
            ("an sshd that an agent started", remote().sshd_marked()),
            (
                "an sshd below the daemon",
                remote().sshd_under(std::process::id()),
            ),
            ("a client that sshd forwards", remote().forwarded()),
        ] {
            assert_eq!(verdict(machine, false), (false, false), "{what}");
        }
        assert_eq!(verdict(remote(), true), (false, false), "server mode");
    }

    /// The mark is what tells an agent's command in such a session from a person's, so where the
    /// environment cannot be read both are refused.
    #[test]
    fn an_elevated_remote_login_counts_only_while_its_environment_can_be_read() {
        let person = || FakeMachine::over_ssh(REMOTE);
        let agent = || person().started_by_an_agent_in_the_session();
        for (what, machine, accepted) in [
            ("a person, to an elevated daemon", person(), true),
            ("a person, to an ordinary one", person().hidden(), false),
            ("an agent, to an elevated daemon", agent(), false),
            ("an agent, to an ordinary one", agent().hidden(), false),
        ] {
            assert_eq!(verdict(machine, false), (false, accepted), "{what}");
        }
    }

    #[test]
    fn a_peer_reported_as_pid_0_is_refused() {
        // What a peer outside the daemon's PID namespace (the host's sshd) reads as.
        assert!(!may_grant_from(0, u32::MAX - 1, None));
    }

    /// A child that was killed and not waited for stays a zombie until reaped.
    #[cfg(unix)]
    #[test]
    fn a_zombie_cannot_be_vouched_for() {
        let mut zombie = child(false);
        let pid = zombie.id();
        settle();
        zombie.kill().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!may_grant_from(pid, u32::MAX - 1, None));
        let _ = zombie.wait();
    }
}
