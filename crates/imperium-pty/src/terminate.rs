//! Ending a terminal: the [`Terminator`] a [`crate::Pty`] holds until `end` or drop.

use std::sync::{Arc, Mutex};
use std::thread;
#[cfg(target_os = "linux")]
use std::time::Duration;

use imperium_limits::Adopted;
use portable_pty::MasterPty;

#[cfg(any(target_os = "linux", windows))]
use crate::io::Shared;
use crate::io::lock;
#[cfg(windows)]
use crate::known_folder;
#[cfg(target_os = "linux")]
use crate::supervisor;
#[cfg(unix)]
use crate::sweep;

/// How long [`crate::Pty::end`] waits for the supervisor to end the processes before it falls back
/// to the session sweep.
#[cfg(target_os = "linux")]
const END_WAIT: Duration = Duration::from_secs(9);
/// How long after the supervisor's own cap a supervisor still ending its tree is killed.
#[cfg(target_os = "linux")]
const BACKSTOP_MARGIN: Duration = Duration::from_secs(5);

pub(crate) type Master = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;

/// Closes the pseudo console on a thread of its own: on Windows `ClosePseudoConsole` can block
/// until the output has been read, and the reader thread keeps draining meanwhile.
pub(crate) fn close_master(master: &Master) {
    let taken = lock(master).take();
    if let Some(master) = taken {
        let _ = thread::Builder::new()
            .name("imperium-pty-close".into())
            .spawn(move || drop(master));
    }
}

/// Ends the terminal's processes; held by the [`Pty`] until `end` or drop.
pub(crate) struct Terminator {
    pub(crate) pid: Option<u32>,
    /// Read where the shell's exit tells whether its pid is still its own (Linux, Windows).
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) shared: Arc<Shared>,
    pub(crate) master: Master,
    /// A pidfd of the supervisor, opened before anything could reap it: `SIGTERM` goes to the
    /// process that was started, never to a reused pid.
    #[cfg(target_os = "linux")]
    pub(crate) pidfd: Option<rustix::fd::OwnedFd>,
    /// The job holding the shell and its descendants; closing it kills them all.
    #[cfg(windows)]
    pub(crate) job: Option<win32job::Job>,
    /// The terminal's unit, when it has one (it replaces `job`); ended with the terminal.
    pub(crate) unit: Option<Arc<Adopted>>,
}

impl Terminator {
    #[cfg(unix)]
    pub(crate) fn run(self) {
        use rustix::process::Pid;

        let sid = self
            .pid
            .and_then(|pid| i32::try_from(pid).ok())
            .and_then(Pid::from_raw);
        // Linux: the supervisor ends every descendant, whichever session it is in.
        #[cfg(target_os = "linux")]
        let still_ending = match &self.pidfd {
            Some(pidfd) if !self.shared.exited() => {
                let sent = std::time::Instant::now();
                let _ = rustix::process::pidfd_send_signal(pidfd, rustix::process::Signal::TERM);
                self.shared.wait_exit(END_WAIT).is_none().then_some(sent)
            }
            _ => None,
        };
        #[cfg(not(target_os = "linux"))]
        let still_ending: Option<std::time::Instant> = None;
        // Everywhere: by session (the PTY's child is its leader). On Linux this catches what
        // survives a supervisor that was itself killed; on macOS it is the whole job. A
        // supervisor that is still ending its tree (inside its own cap) is left alone: killing
        // it would reparent what it has not ended yet to init.
        if let Some(sid) = sid {
            let _ = sweep::sweep(sid, still_ending.is_some());
        }
        #[cfg(target_os = "linux")]
        if let (Some(sent), Some(sid)) = (still_ending, sid) {
            self.backstop(sent, sid);
        }
        // The unit is the final stop: on Linux `cgroup.kill` where the cgroup is delegated, on
        // macOS the unit's group and its members.
        // A supervisor still ending its tree (inside its own cap) is left alone, as above: the
        // backstop stops the unit after its deadline instead.
        #[cfg(target_os = "linux")]
        let still = still_ending.is_some();
        #[cfg(not(target_os = "linux"))]
        let still = false;
        if !still && let Some(unit) = &self.unit {
            unit.stop();
        }
        close_master(&self.master);
    }

    /// A supervisor that outlives its own cap (it should exit by then, with a log) is killed,
    /// and its session swept again, on a thread of its own so `end` does not wait for it.
    #[cfg(target_os = "linux")]
    pub(crate) fn backstop(&self, sent: std::time::Instant, sid: rustix::process::Pid) {
        let Some(pidfd) = self.pidfd.as_ref().and_then(|pidfd| pidfd.try_clone().ok()) else {
            return;
        };
        let shared = Arc::clone(&self.shared);
        let unit = self.unit.clone();
        let _ = thread::Builder::new()
            .name("imperium-pty-backstop".into())
            .spawn(move || {
                let deadline = sent + supervisor::LIFETIME_AFTER_END + BACKSTOP_MARGIN;
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if shared.wait_exit(left).is_none() {
                    let _ =
                        rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::KILL);
                    let _ = sweep::sweep(sid, false);
                }
                // The supervisor is done or killed: the unit's final stop.
                if let Some(unit) = unit {
                    unit.stop();
                }
            });
    }

    #[cfg(windows)]
    pub(crate) fn run(self) {
        use std::process::{Command, Stdio};

        let Self {
            pid,
            shared,
            master,
            job,
            unit,
        } = self;
        // The shell's tree first: a child started before the shell joined its job is not in the
        // job. With a job, only while the shell is still in it (so the id is still its own).
        let ours = match &job {
            Some(job) => job
                .query_process_id_list()
                .is_ok_and(|pids| pid.is_some_and(|pid| pids.contains(&(pid as usize)))),
            None => !shared.exited(),
        };
        // `taskkill` from the System32 folder (SHGetKnownFolderPath), never through `PATH` or an
        // environment variable.
        if ours
            && let Some(pid) = pid
            && let Some(system) = known_folder::system_dir()
        {
            let _ = Command::new(system.join("taskkill.exe"))
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        // Then the job, which kills every process in it.
        drop(job);
        if let Some(unit) = &unit {
            unit.stop();
        }
        close_master(&master);
    }
}
