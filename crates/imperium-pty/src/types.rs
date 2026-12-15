//! The values a terminal is described by and reports: what to run ([`Spec`]), why it did not start
//! ([`SpawnError`]), and what a subscriber is told ([`Event`], [`Exit`]).

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use imperium_limits::{LimitError, Limits};

/// What to run and how.
#[derive(Debug, Clone)]
pub struct Spec {
    /// The program, an absolute path chosen by the caller (the shell choice is not this crate's).
    pub program: OsString,
    /// The program's arguments after `argv[0]`.
    pub args: Vec<OsString>,
    /// The working folder; it must exist.
    pub cwd: PathBuf,
    /// The child's whole environment (nothing is inherited).
    pub env: Vec<(OsString, OsString)>,
    /// The terminal's width in columns; it must not be zero.
    pub cols: u16,
    /// The terminal's height in rows; it must not be zero.
    pub rows: u16,
    /// Linux: how the supervisor is started. `None` re-runs this process's own executable
    /// (through `/proc/self/exe`, so a replaced file on disk cannot change what runs) with
    /// [`crate::supervisor::SUBCOMMAND`]. **Never fill this from protocol input, a setting a repository
    /// can write or any other untrusted source**: it names a program that runs with the user's
    /// rights. It exists for tests.
    pub supervisor: Option<Supervisor>,
    /// Linux: the process whose death ends the terminal. `None` is this process. **Never fill
    /// this from untrusted input** either; it exists for tests.
    pub daemon: Option<DaemonRef>,
    /// The terminal's unit. `Some`: the shell is adopted into a `terminal` unit with no caps (S2)
    /// right after it starts, the unit ends it (the Job Object on Windows, `cgroup.kill` on Linux
    /// where it is delegated), and a terminal that cannot be adopted is refused. `None`: the
    /// terminal keeps its own Job Object on Windows and the supervisor's walk on Linux (the
    /// crate's tests and standalone use).
    pub limits: Option<UnitRequest>,
}

/// Where a terminal's unit comes from.
#[derive(Debug, Clone)]
pub struct UnitRequest {
    /// The limits the unit is created under.
    pub limits: Arc<Limits>,
    /// The session whose aggregate the terminal counts in once it has caps (L13).
    pub session: Option<String>,
    /// A short description for notices (cut and cleaned by the caller).
    pub label: String,
}

impl Spec {
    /// A terminal of 80 columns by 24 rows with an empty environment.
    pub fn new(program: impl Into<OsString>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.into(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
            supervisor: None,
            daemon: None,
            limits: None,
        }
    }
}

/// How to start the Linux supervisor: `<exe> <args> --daemon <pid>:<start> <flags> -- <program>`.
#[derive(Debug, Clone)]
pub struct Supervisor {
    /// The supervisor's executable.
    pub exe: PathBuf,
    /// Before `--daemon` (the daemon's executable gets [`crate::supervisor::SUBCOMMAND`] here).
    pub args: Vec<OsString>,
    /// After `--daemon` (the supervisor's test-support flags).
    pub flags: Vec<OsString>,
}

/// A process the supervisor watches: its pid and its start time (field 22 of `/proc/<pid>/stat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonRef {
    /// The process id.
    pub pid: u32,
    /// The process's start time, field 22 of `/proc/<pid>/stat`.
    pub start_time: u64,
}

/// Why a terminal could not start.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    /// The requested size has no columns or no rows.
    #[error("a terminal needs at least one column and one row")]
    BadSize,
    /// The working folder does not exist or is not a folder.
    #[error("the working folder {0} is not a folder")]
    NotAFolder(PathBuf),
    /// The host refuses a syscall the Linux supervisor needs; the terminal is refused here.
    #[error("this host refuses {syscall} ({reason}); terminals need it, so none can start here")]
    MissingSyscall {
        /// The syscall the host refuses.
        syscall: &'static str,
        /// Why the host refuses it.
        reason: String,
    },
    /// The pseudo terminal, the program or one of the terminal's threads could not be started.
    #[error("could not start the terminal: {0}")]
    Start(String),
    /// The terminal could not be placed in its unit, so it was ended before it ran for long.
    #[error("{0}")]
    Unit(#[from] LimitError),
    /// The spawner thread that starts terminals has ended.
    #[error("the thread that starts terminals is gone")]
    SpawnerGone,
}

/// Why input was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WriteError {
    /// The input queue holds [`crate::WRITE_QUEUE_CAPACITY`] bytes already.
    #[error("the input queue is full")]
    QueueFull,
    /// The terminal has ended, so it takes no more input.
    #[error("the terminal has ended")]
    Closed,
}

/// How the terminal's process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    /// The exit code; `1` when the wait itself failed.
    pub code: u32,
    /// The signal that ended it, when `portable-pty` names one.
    pub signal: Option<String>,
}

/// What a subscriber is told.
#[derive(Debug)]
pub enum Event<'a> {
    /// Output: its `seq` (the running byte offset of its first byte) and the bytes. A multi-byte
    /// character is never split between two events.
    Data {
        /// The running byte offset of the first byte.
        seq: u64,
        /// The output.
        bytes: &'a [u8],
    },
    /// The shell ended. Output that was still in flight is delivered before it, up to a second.
    Exited(&'a Exit),
}

/// A subscription's handle, for [`crate::Pty::unsubscribe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionId(pub(crate) u64);

pub(crate) type Callback = dyn Fn(Event<'_>) + Send + Sync;
