//! What the driver is configured with and what it reports: limits, errors, calls and events.

use monty_types::MontyObject;
use std::time::Duration;

/// The largest event frame the driver accepts. A program's printed output and call arguments are
/// far below it; anything bigger is a misbehaving worker.
pub(super) const MAX_EVENT_BYTES: u32 = 16 * 1024 * 1024;

/// Allocation ceiling for decoding one event.
pub(super) const DECODE_BUDGET: usize = 64 * 1024 * 1024;

/// `Ping`s answered in one turn before the worker counts as misbehaving.
pub(super) const MAX_PINGS: u32 = 64;

/// The most stderr text kept for a failure reason.
pub(super) const STDERR_KEEP: usize = 4096;

/// Per-program limits. The interpreter's own limits travel to the worker in
/// `Configure`; the driver enforces the rest.
#[derive(Debug, Clone)]
pub struct Limits {
    /// `script_memory_mb`: the interpreter's memory limit; the OS backstop is twice this.
    pub memory_mb: u64,
    /// `script_exec_secs`: interpreter time per program (paused while the host answers).
    pub exec: Duration,
    /// `script_suspensions`: suspensions of any kind (calls, name lookups, OS calls) allowed.
    pub suspensions: usize,
    /// Added to `exec` for the fixed `request_timeout` (5 s).
    pub request_slack: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_mb: 256,
            exec: Duration::from_secs(10),
            suspensions: 200,
            request_slack: Duration::from_secs(5),
        }
    }
}

impl Limits {
    /// How long the worker may take from a request to its next event.
    #[must_use]
    pub fn request_timeout(&self) -> Duration {
        self.exec.saturating_add(self.request_slack)
    }

    /// The OS memory backstop: twice `memory_mb` (the job on Windows, `RLIMIT_DATA` and the
    /// delegated cgroup on Linux, the memory (physical footprint) watchdog on macOS).
    #[must_use]
    pub fn os_memory_bytes(&self) -> u64 {
        self.memory_mb.saturating_mul(2 * 1024 * 1024)
    }
}

/// Why a program or its worker did not finish normally.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScriptError {
    /// The worker could not be started or confined; no program ran.
    #[error("code mode is unavailable: {0}")]
    Unavailable(String),
    /// The program was refused before any worker started (it names `eval` or `exec`).
    #[error("{0}")]
    Refused(String),
    /// The program raised (including its time and memory budgets as the interpreter reports them).
    #[error("{rendered}")]
    Program {
        /// The exception type name, such as `NameError`.
        exc_type: String,
        /// The exception message.
        message: String,
        /// The Python traceback text.
        rendered: String,
    },
    /// The worker's memory ceiling ended it.
    #[error("the program ran out of memory")]
    OutOfMemory,
    /// The program made more requests than `script_suspensions`.
    #[error("the program made too many requests")]
    TooManyRequests,
    /// The worker sent an event outside the allowlist or an undecodable frame; it was killed.
    #[error("the interpreter misbehaved: {0}")]
    Misbehaved(String),
    /// The worker exited without finishing.
    #[error("the program's interpreter stopped unexpectedly: {0}")]
    Crashed(String),
    /// The program used up its wall-clock budget while the driver waited for the worker; it was
    /// killed.
    #[error("the program ran out of time")]
    WallBudget,
    /// The worker did not answer within `request_timeout`; it was killed.
    #[error("the program's interpreter did not answer in time")]
    Unresponsive,
    /// The caller used the run wrongly (answering nothing, answering twice).
    #[error("{0}")]
    Misuse(String),
}

/// A call from the program to a host function.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// The function name the program called. The worker is untrusted: check it again at call
    /// time ([`crate::HandleTable::admit`]).
    pub function: String,
    /// Positional arguments.
    pub args: Vec<MontyObject>,
    /// Keyword arguments as `(key, value)`; keys are usually strings.
    pub kwargs: Vec<(MontyObject, MontyObject)>,
}

/// What a running program does next.
#[derive(Debug)]
pub enum ScriptEvent {
    /// Printed text (stdout and stderr, in order).
    Print(String),
    /// The program read a name it has not defined; answer with `resume_name`.
    NameLookup(String),
    /// The program called a host function; answer with `resume_value` or `resume_error`.
    Call(Call),
    /// The program ended and its worker is gone.
    Done(Result<(), ScriptError>),
}
