//! The daemon's own helper processes (git, `gh`, extension installs) in cap units.
//!
//! A helper runs to completion and its output is collected: [`output`] for async callers,
//! [`output_blocking`] for the code that has always waited on a [`std::process::Command`]. Both
//! return a [`std::process::Output`], so a call site changes only where it starts the process.
//!
//! Without a daemon's caps (a library user, a test) both run the process as they always did, with
//! no unit. A cap that stops a helper is an error whose text says which cap and where its
//! setting is, never an exit status, so a stopped `git` is not mistaken for a failed one.

use std::io;
use std::process::Output;
use std::sync::OnceLock;
use std::time::Duration;

use crate::{CapClass, CapScope, RunSpec, ToolError, run_capped};

/// The runtime the daemon's cap units supervise their processes on, kept when the daemon installs
/// its cap source: a blocking caller on a thread of its own starts its helper there.
static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// Remembers the runtime the caller runs on (the daemon's, when it installs its cap source).
pub(crate) fn remember_runtime() {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let _ = RUNTIME.set(handle);
    }
}

/// Runs `command` in a unit of `class` to its end and collects its output. `label` says what it
/// is, for notices.
///
/// # Errors
/// When it cannot start, or a cap stopped it (the error's text is for the user and the agent).
pub async fn output(
    class: CapClass,
    command: tokio::process::Command,
    label: &str,
) -> io::Result<Output> {
    let scope = CapScope::default();
    let spec = RunSpec::new(class, label, &scope, None);
    // No time limit of its own: the helper's callers bound it (or never did).
    let done = run_capped(command, spec, None, Duration::MAX)
        .await
        .map_err(into_io)?;
    if let Some(text) = done.limited {
        return Err(io::Error::other(text));
    }
    Ok(Output {
        status: exit_status(done.code),
        stdout: done.stdout,
        stderr: done.stderr,
    })
}

/// [`output`] for a caller that waits on a thread: runs `command` in a unit when the daemon has
/// caps and its runtime can supervise the unit, else as [`std::process::Command::output`] does.
///
/// # Errors
/// As [`output`].
pub fn output_blocking(
    class: CapClass,
    command: std::process::Command,
    label: &str,
) -> io::Result<Output> {
    let mut command = command;
    let Some(runtime) = RUNTIME.get().filter(|runtime| {
        runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
            && crate::caps::has_source()
    }) else {
        return command.output();
    };
    let command = tokio::process::Command::from(command);
    // The unit's supervisor runs on the daemon's runtime, which this thread may be one of the
    // workers of, so the work goes to a thread of its own and this one waits for it.
    std::thread::scope(|scope| {
        scope
            .spawn(|| runtime.block_on(output(class, command, label)))
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the helper's thread panicked")))
    })
}

fn into_io(error: ToolError) -> io::Error {
    io::Error::other(error.to_string())
}

/// An exit status with `code` (`None`: it ended by a signal, reported as a failure).
fn exit_status(code: Option<i32>) -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        // Normal exits are the code in the second byte; a signal is the low bits.
        std::process::ExitStatus::from_raw(code.map_or(9, |code| (code & 0xff) << 8))
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt as _;
        std::process::ExitStatus::from_raw(code.map_or(1, |code| code.cast_unsigned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_caps_a_helper_runs_as_it_always_did() {
        let mut command = std::process::Command::new(if cfg!(windows) { "cmd" } else { "sh" });
        command.args(if cfg!(windows) {
            ["/C", "echo hi & exit 3"]
        } else {
            ["-c", "echo hi; exit 3"]
        });
        let output = output_blocking(CapClass::Internal, command, "echo").unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&output.stdout).contains("hi"));
    }

    #[tokio::test]
    async fn an_async_helper_collects_its_output_and_its_exit_code() {
        let mut command = tokio::process::Command::new(if cfg!(windows) { "cmd" } else { "sh" });
        command.args(if cfg!(windows) {
            ["/C", "echo hi & exit 2"]
        } else {
            ["-c", "echo hi; exit 2"]
        });
        let output = output(CapClass::Internal, command, "echo").await.unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("hi"));
    }
}
