//! Finding a sandbox program on the host, and running a probe of it that cannot hang.
//!
//! Every part of the workspace that runs bubblewrap finds it with [`bubblewrap_program`]: the OS
//! tier and its probe, the confinement of managed runtimes and the throwaway sandbox.

use std::{
    io::{self, Read},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    time::{Duration, Instant},
};

/// Where bubblewrap is looked for, in order: fixed system locations only, never `PATH`, which a
/// command, a project or a session's environment could point at a program of its own.
pub const BWRAP_FIXED_PATHS: [&str; 3] = ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"];

/// How long a sandbox probe may take. One that takes longer has failed: a sandbox that hangs on
/// `true` would hang every command, and a probe with no limit would hang the daemon's start.
pub const PROBE_TIME_LIMIT: Duration = Duration::from_secs(10);

/// How often a running probe is looked at.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The most a probe's output is read, for each of its two streams.
const OUTPUT_LIMIT: u64 = 64 * 1024;

/// The bubblewrap program of this host: the first of [`BWRAP_FIXED_PATHS`] that
/// [`trusted_program`] accepts.
#[must_use]
pub fn bubblewrap_program() -> Option<PathBuf> {
    trusted_program(&BWRAP_FIXED_PATHS)
}

/// The first of `candidates` that is a regular file owned by root, in folders owned by root, none
/// of them writable by group or others: a program no other user could have put or changed there.
/// Its resolved path, so no link is followed again at spawn.
#[cfg(unix)]
#[must_use]
pub fn trusted_program(candidates: &[&str]) -> Option<PathBuf> {
    use std::{os::unix::fs::MetadataExt as _, path::Path};
    let root_owned = |path: &Path, file: bool| {
        std::fs::metadata(path).is_ok_and(|metadata| {
            metadata.uid() == 0
                && metadata.mode() & 0o022 == 0
                && if file {
                    metadata.is_file()
                } else {
                    metadata.is_dir()
                }
        })
    };
    candidates.iter().find_map(|candidate| {
        let resolved = std::fs::canonicalize(candidate).ok()?;
        (root_owned(&resolved, true)
            && resolved
                .ancestors()
                .skip(1)
                .all(|folder| root_owned(folder, false)))
        .then_some(resolved)
    })
}

/// There is no root-owned program to trust on this system.
#[cfg(not(unix))]
#[must_use]
pub fn trusted_program(_candidates: &[&str]) -> Option<PathBuf> {
    None
}

/// Runs `command` with no input and returns its output, giving up after `limit`: the process is
/// then killed and the error's kind is [`io::ErrorKind::TimedOut`]. The limit also covers output
/// a descendant keeps open after the process itself has ended.
///
/// # Errors
/// When the command cannot be started or waited for, or is not done within `limit`.
pub fn output_within(command: &mut Command, limit: Duration) -> io::Result<Output> {
    let deadline = Instant::now() + limit;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    collect(&mut child, deadline)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("it did not finish within {limit:?}"),
                )
            } else {
                error
            }
        })
        .inspect_err(|_| stop(child))
}

/// The output of `child`, once it has ended and closed its streams, or `TimedOut` at `deadline`.
fn collect(child: &mut Child, deadline: Instant) -> io::Result<Output> {
    let stdout = read_in_background(child.stdout.take())?;
    let stderr = read_in_background(child.stderr.take())?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(left.min(POLL_INTERVAL));
    };
    Ok(Output {
        status,
        stdout: receive(&stdout, deadline)?,
        stderr: receive(&stderr, deadline)?,
    })
}

/// Reads `stream` on a thread of its own, since a read of a pipe cannot be given a time limit.
fn read_in_background(
    stream: Option<impl Read + Send + 'static>,
) -> io::Result<Receiver<io::Result<Vec<u8>>>> {
    let (sender, receiver) = channel();
    std::thread::Builder::new()
        .name("sandbox-probe-output".to_owned())
        .spawn(move || {
            let mut bytes = Vec::new();
            let read = stream.map_or(Ok(0), |stream| {
                stream.take(OUTPUT_LIMIT).read_to_end(&mut bytes)
            });
            // Nobody listens any more once the probe has timed out.
            let _ = sender.send(read.map(|_| bytes));
        })?;
    Ok(receiver)
}

fn receive(output: &Receiver<io::Result<Vec<u8>>>, deadline: Instant) -> io::Result<Vec<u8>> {
    let left = deadline.saturating_duration_since(Instant::now());
    match output.recv_timeout(left) {
        Ok(read) => read,
        Err(RecvTimeoutError::Timeout) => Err(io::ErrorKind::TimedOut.into()),
        Err(RecvTimeoutError::Disconnected) => {
            Err(io::Error::other("the probe's output could not be read"))
        }
    }
}

/// Kills `child` and reaps it on a thread, so a process the kernel cannot end yet (one stuck in a
/// file system call) does not hold the caller. Best effort: the probe has failed either way.
fn stop(mut child: Child) {
    let _ = child.kill();
    let _ = std::thread::Builder::new()
        .name("sandbox-probe-reaper".to_owned())
        .spawn(move || child.wait());
}

#[cfg(test)]
mod tests {
    #![cfg(unix)]

    use super::*;
    use std::path::Path;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_probe_may_take_ten_seconds() {
        assert_eq!(PROBE_TIME_LIMIT, Duration::from_secs(10));
    }

    #[test]
    fn a_process_that_ends_in_time_gives_its_output_and_status() {
        let output = output_within(
            &mut shell("echo out; echo err >&2; exit 3"),
            PROBE_TIME_LIMIT,
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
    }

    #[test]
    fn a_process_that_hangs_is_given_up_at_the_limit() {
        let started = Instant::now();
        let error =
            output_within(&mut shell("exec sleep 60"), Duration::from_millis(200)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("200ms"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn a_descendant_that_keeps_the_output_open_does_not_outlast_the_limit() {
        let started = Instant::now();
        let error =
            output_within(&mut shell("sleep 60 & exit 0"), Duration::from_millis(500)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn a_program_that_is_not_there_is_its_own_error() {
        let error = output_within(
            &mut Command::new("/nonexistent/imperium/bwrap"),
            PROBE_TIME_LIMIT,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn programs_are_taken_only_from_fixed_root_owned_paths() {
        use std::os::unix::fs::PermissionsExt as _;
        assert!(
            BWRAP_FIXED_PATHS
                .iter()
                .all(|path| Path::new(path).is_absolute())
        );
        assert_eq!(trusted_program(&["/nonexistent/imperium/bwrap"]), None);
        // A program anyone may change, or one in a folder anyone may write, is refused.
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        let fake = dir.path().join("bwrap");
        std::fs::write(&fake, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o777)).unwrap();
        let fake = fake.display().to_string();
        assert_eq!(trusted_program(&[fake.as_str()]), None);
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(trusted_program(&[fake.as_str()]), None);
        // The system's shell passes, by its resolved path.
        let shell = trusted_program(&[fake.as_str(), "/bin/sh"]);
        assert!(shell.is_some_and(|shell| shell.is_absolute() && !shell.starts_with(dir.path())));
    }
}
