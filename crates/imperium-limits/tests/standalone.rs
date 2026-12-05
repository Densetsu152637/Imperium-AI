//! `imperium-limit`, the standalone launcher the check scripts use, on every OS: the command's
//! output and exit code pass through, a cap stops a runaway (and the launcher says so), and a bad
//! command line is refused. The runaway is the bounded probe (a ceiling of its own), so a cap
//! that fails to hold fails the test and does not exhaust the runner.

use std::process::{Command, Output};

const LIMIT: &str = env!("CARGO_BIN_EXE_imperium-limit");
const PROBE: &str = env!("CARGO_BIN_EXE_limit_probe");

fn limit(args: &[&str]) -> Output {
    Command::new(LIMIT)
        .args(args)
        .output()
        .expect("run imperium-limit")
}

/// A shell command line of the host: `exit 7` and `echo hello`.
fn shell(line: &str) -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd".into(), "/c".into(), line.into()]
    } else {
        vec!["sh".into(), "-c".into(), line.into()]
    }
}

fn run_shell(caps: &[&str], line: &str) -> Output {
    let shell = shell(line);
    let mut args: Vec<&str> = caps.to_vec();
    args.push("--");
    args.extend(shell.iter().map(String::as_str));
    limit(&args)
}

#[test]
fn a_command_inside_its_caps_passes_its_output_and_exit_code_through() {
    let out = run_shell(
        &["--memory", "512M", "--processes", "64"],
        "echo hello && exit 7",
    );
    assert_eq!(out.status.code(), Some(7), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("hello"),
        "{out:?}"
    );
    // The mechanism and the caps are said once, on stderr.
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("imperium limit:"), "{err}");
    assert!(err.contains("memory 512 MiB"), "{err}");
}

#[test]
fn an_allocation_bomb_is_stopped_at_its_cap() {
    // 64 MiB steps up to a 1 GiB ceiling of the probe's own, under 256 MiB.
    let out = limit(&["--memory", "256M", "--", PROBE, "alloc", "64", "1024"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stdout.contains("CEILING") && !stderr.contains("CEILING"),
        "the cap did not hold: {out:?}"
    );
    assert_ne!(out.status.code(), Some(0), "{out:?}");
    // Where the unit stops the tree (a job, a cgroup, the poll) the launcher says which cap and
    // returns 137; an rlimit that refuses the allocation ends the probe on its own instead.
    if out.status.code() == Some(imperium_limits::cli::LIMITED) {
        assert!(stderr.contains("memory limit"), "{stderr}");
    }
}

#[test]
fn a_bad_command_line_is_refused() {
    for args in [
        vec!["--memory", "4G"],
        vec!["--", "sh"],
        vec!["--memory", "lots", "--", "sh"],
        vec!["--bogus", "--", "sh"],
    ] {
        let out = limit(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
    }
}

#[test]
fn a_program_that_cannot_start_is_refused() {
    let out = limit(&["--memory", "256M", "--", "imperium-no-such-program"]);
    // Refused at the spawn (Windows, macOS), or by the Linux launcher's `exec` (127).
    assert!(matches!(out.status.code(), Some(125 | 127)), "{out:?}");
}
