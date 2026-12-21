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
    // No time limit of its own: the helper's callers bound it (or never did).
    run_unit(class, command, label, None, None).await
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
    match output_in_unit(class, &mut command, label, None, None) {
        Some(result) => result,
        None => command.output(),
    }
}

/// Runs `command` in a unit when the daemon has caps and its runtime can supervise the unit
/// (`input` is written to its standard input; the whole tree is stopped after `timeout`, an
/// [`io::ErrorKind::TimedOut`] error). `None` when it cannot: the caller then runs `command` as
/// it always did, and `command` is untouched. When it runs, `command` is spent (the unit took its
/// program, arguments and environment), so a caller keeps whatever it needs to report from it.
///
/// # Errors
/// As [`output`].
pub fn output_in_unit(
    class: CapClass,
    command: &mut std::process::Command,
    label: &str,
    input: Option<&[u8]>,
    timeout: Option<Duration>,
) -> Option<io::Result<Output>> {
    let runtime = RUNTIME.get().filter(|runtime| {
        runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
            && crate::caps::has_source()
    })?;
    let program = command.get_program().to_owned();
    let command = tokio::process::Command::from(std::mem::replace(
        command,
        std::process::Command::new(program),
    ));
    // The unit's supervisor runs on the daemon's runtime, which this thread may be one of the
    // workers of, so the work goes to a thread of its own and this one waits for it.
    Some(std::thread::scope(|scope| {
        scope
            .spawn(|| runtime.block_on(run_unit(class, command, label, input, timeout)))
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the helper's thread panicked")))
    }))
}

async fn run_unit(
    class: CapClass,
    command: tokio::process::Command,
    label: &str,
    input: Option<&[u8]>,
    timeout: Option<Duration>,
) -> io::Result<Output> {
    let scope = CapScope::default();
    let spec = RunSpec::new(class, label, &scope, None);
    let done = run_capped(command, spec, input, timeout.unwrap_or(Duration::MAX))
        .await
        .map_err(|error| match error {
            ToolError::Timeout(_) => io::Error::new(io::ErrorKind::TimedOut, error.to_string()),
            other => into_io(other),
        })?;
    if let Some(text) = done.limited {
        return Err(io::Error::other(text));
    }
    // No exit code and no cap: it was stopped (or ended by a signal). That is not an exit status:
    // the caller reads status 1 as an answer ("conflicts"), never as "did not finish".
    let Some(code) = done.code else {
        return Err(io::Error::other(
            "the helper was stopped before it finished",
        ));
    };
    Ok(Output {
        status: exit_status(code),
        stdout: done.stdout,
        stderr: done.stderr,
    })
}

fn into_io(error: ToolError) -> io::Error {
    io::Error::other(error.to_string())
}

/// An exit status with `code`.
fn exit_status(code: i32) -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        // Normal exits are the code in the second byte.
        std::process::ExitStatus::from_raw((code & 0xff) << 8)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt as _;
        std::process::ExitStatus::from_raw(code.cast_unsigned())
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
