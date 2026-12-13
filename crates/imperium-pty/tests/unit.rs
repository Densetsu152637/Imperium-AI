//! The terminal's unit (resource-caps stage 7): the shell is adopted into an uncapped `terminal`
//! unit (S2) that ends it, a terminal outside the desktop gate gets `command` caps in place
//! (L13), and on Linux the supervisor ends a stubborn tree with `cgroup.kill` where the unit is
//! a delegated cgroup (L8).

mod common;

use std::sync::Arc;

use common::{spawn_pty, wait_for, work_dir};
use imperium_limits::{Caps, Config, Limits};
use imperium_pty::{Pty, Spec, UnitRequest};

#[cfg(unix)]
const SHELL: &str = "/bin/sh";

#[cfg(windows)]
fn cmd() -> std::path::PathBuf {
    common::system32("cmd.exe")
}

/// The host's units. `None` when a Linux test has no delegated subtree and may skip.
fn make_limits() -> Option<Arc<Limits>> {
    #[cfg(target_os = "linux")]
    {
        let Some(parent) = std::env::var_os("IMPERIUM_TEST_CGROUP") else {
            assert!(
                std::env::var("IMPERIUM_REQUIRE_CGROUP").as_deref() != Ok("1"),
                "IMPERIUM_REQUIRE_CGROUP=1 but IMPERIUM_TEST_CGROUP is not set"
            );
            return None;
        };
        let root = imperium_limits::cgroup::prepare_child(std::path::Path::new(&parent), "pty")
            .expect("the test's cgroup root");
        Some(Arc::new(
            Limits::new(Config {
                cgroup_root: Some(root),
                // Adopting does not start a process through the launcher.
                launcher: Some(imperium_limits::Launcher {
                    program: "/bin/false".into(),
                    args: Vec::new(),
                }),
                ..Config::default()
            })
            .expect("limits on the delegated subtree"),
        ))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Some(Arc::new(Limits::new(Config::default()).expect("limits")))
    }
}

fn with_unit(mut spec: Spec, limits: &Arc<Limits>) -> Spec {
    spec.limits = Some(UnitRequest {
        limits: Arc::clone(limits),
        session: Some("s1".to_owned()),
        label: "terminal".to_owned(),
    });
    spec
}

#[cfg(unix)]
fn shell_spec(dir: &std::path::Path) -> Spec {
    common::spec(SHELL, &[], dir)
}

#[cfg(windows)]
fn shell_spec(dir: &std::path::Path) -> Spec {
    common::spec(cmd(), &[], dir)
}

#[cfg(unix)]
const NEWLINE: &str = "\n";
#[cfg(windows)]
const NEWLINE: &str = "\r\n";

#[test]
fn a_terminal_runs_in_an_uncapped_unit_that_ends_everything_in_it() {
    let Some(limits) = make_limits() else { return };
    let dir = work_dir();
    let pty = spawn_pty(with_unit(shell_spec(dir.path()), &limits));
    let unit = pty.unit().expect("the terminal has a unit");
    assert!(!unit.is_capped(), "a gated terminal has no caps (S2)");
    assert!(limits.adopted_capped("s1").is_empty());
    #[cfg(unix)]
    {
        pty.write(b"sleep 60 & echo JOB:$!:END\n").unwrap();
        let job = common::wait_for_number(&pty, "JOB:", ":END");
        assert!(common::alive(job));
        pty.end();
        common::wait_gone("the background job", job);
    }
    #[cfg(windows)]
    {
        pty.write(b"start /b ping -n 63 127.0.0.1 > nul\r\n")
            .unwrap();
        common::wait_until("the ping to start", || !common::ping_pids("63").is_empty());
        pty.end();
        common::wait_until("the ping to end", || common::ping_pids("63").is_empty());
    }
}

#[test]
fn a_terminal_outside_the_gate_gets_command_caps_where_it_is() {
    let Some(limits) = make_limits() else { return };
    let dir = work_dir();
    let pty = spawn_pty(with_unit(shell_spec(dir.path()), &limits));
    assert!(limits.adopted_capped("s1").is_empty());
    let caps = Caps {
        memory_bytes: Some(2 << 30),
        ..Caps::default()
    };
    assert!(pty.set_caps(caps).expect("the caps are set"));
    let unit = pty.unit().expect("a unit");
    assert!(unit.is_capped());
    assert_eq!(limits.adopted_capped("s1").len(), 1);
    // The terminal is the same one: the shell still answers, nothing was moved or restarted.
    #[cfg(unix)]
    let (typed, expected) = ("echo sw-$((6*7))", "sw-42");
    #[cfg(windows)]
    let (typed, expected) = ("echo sw-%OS%", "sw-Windows_NT");
    pty.write(format!("{typed}{NEWLINE}").as_bytes()).unwrap();
    wait_for(&pty, expected);
    pty.end();
}

#[test]
fn a_terminal_without_a_unit_has_none_and_takes_no_caps() {
    let dir = work_dir();
    let pty: Arc<Pty> = spawn_pty(shell_spec(dir.path()));
    assert!(pty.unit().is_none());
    assert!(!pty.set_caps(Caps::default()).expect("no unit, no error"));
    pty.end();
}

/// L8: a descendant that ignores `SIGHUP` outlives the supervisor's polite step, and the
/// supervisor ends it with `cgroup.kill` of the unit; the shell's own exit is still reported.
#[cfg(target_os = "linux")]
#[test]
fn the_supervisor_ends_a_stubborn_tree_with_cgroup_kill_in_a_delegated_unit() {
    let Some(limits) = make_limits() else { return };
    let dir = work_dir();
    let trace = dir.path().join("trace.txt");
    let spec = with_unit(
        common::spec_with_flags(
            SHELL,
            &["-c", "trap '' HUP; sleep 60 & echo JOB:$!:END; sleep 60"],
            dir.path(),
            &["--test-trace", trace.to_str().unwrap()],
        ),
        &limits,
    );
    let pty = Pty::spawn(spec).expect("the terminal starts");
    let job = common::wait_for_number(&pty, "JOB:", ":END");
    assert!(common::alive(job));
    pty.end();
    common::wait_gone("the stubborn descendant", job);
    let trace = std::fs::read_to_string(&trace).unwrap_or_default();
    assert!(
        trace.lines().any(|line| line == "cgroup kill"),
        "the supervisor walked the tree instead of using cgroup.kill: {trace:?}"
    );
}
