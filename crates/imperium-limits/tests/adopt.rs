//! `Limits::adopt` (resource-caps stage 7): a terminal's shell is put in a `terminal` unit with
//! no caps (S2), a terminal reached from outside the desktop gate gets the `command` caps in
//! place (L13), and only that one counts in its session's aggregate.
//!
//! The "shell" is the bounded probe, started the way the pty crate starts a terminal's child
//! (a plain process the daemon did not start through a unit), so the tests run on every OS.

use std::{
    io::{BufRead as _, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use imperium_limits::{Adopted, Caps, Class, Config, Limit, Limits, UnitSpec};

const PROBE: &str = env!("CARGO_BIN_EXE_limit_probe");
const MIB: u64 = 1 << 20;
const BOUND: Duration = Duration::from_secs(20);

#[cfg(target_os = "linux")]
fn launcher() -> imperium_limits::Launcher {
    imperium_limits::Launcher {
        program: PROBE.into(),
        args: vec!["launch".into()],
    }
}

/// The host's units, as the daemon would make them; `None` when a Linux test has no delegated
/// subtree and may skip (the fallback is covered by the stage-1 tests).
fn make_limits() -> Option<Limits> {
    #[cfg(target_os = "linux")]
    {
        let Some(parent) = std::env::var_os("IMPERIUM_TEST_CGROUP") else {
            assert!(
                std::env::var("IMPERIUM_REQUIRE_CGROUP").as_deref() != Ok("1"),
                "IMPERIUM_REQUIRE_CGROUP=1 but IMPERIUM_TEST_CGROUP is not set"
            );
            return None;
        };
        let root = imperium_limits::cgroup::prepare_child(std::path::Path::new(&parent), "adopt")
            .expect("the test's cgroup root");
        Some(
            Limits::new(Config {
                cgroup_root: Some(root),
                launcher: Some(launcher()),
                ..Config::default()
            })
            .expect("limits on the delegated subtree"),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        Some(Limits::new(Config::default()).expect("limits"))
    }
}

fn spec(class: Class, session: &str) -> UnitSpec {
    UnitSpec {
        class,
        caps: Caps::default(),
        session: Some(session.to_owned()),
        label: "terminal".to_owned(),
    }
}

/// The probe's lines, read on a thread so a wait is bounded.
struct Probe {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Probe {
    /// Starts `limit_probe alloc` (the stand-in for a shell that allocates).
    fn alloc(step_mib: u32, ceiling_mib: u32, extra: &[&str]) -> Self {
        let mut command = Command::new(PROBE);
        command
            .args(["alloc", &step_mib.to_string(), &ceiling_mib.to_string()])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // A terminal's shell leads its own process group (`setsid`); the macOS poll adopts the
        // group named by the pid, so the stand-in must lead one too.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn().expect("start the probe");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn wait_for(&self, prefix: &str) -> String {
        let deadline = Instant::now() + BOUND;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.starts_with(prefix) => return line,
                Ok(_) => {}
                Err(_) => panic!("timed out waiting for {prefix:?}"),
            }
        }
    }

    /// Waits for the process to end; `true` if it ended in time.
    fn ended(&mut self) -> bool {
        let deadline = Instant::now() + BOUND;
        while Instant::now() < deadline {
            if self.child.try_wait().expect("try_wait").is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn command_caps(bytes: u64) -> Caps {
    Caps {
        memory_bytes: Some(bytes),
        ..Caps::default()
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + BOUND;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn adopt(limits: &Limits, class: Class, session: &str, probe: &Probe) -> Adopted {
    limits
        .adopt(spec(class, session), probe.child.id())
        .expect("adopt the probe")
}

#[test]
fn a_terminal_past_the_command_cap_is_not_stopped_and_is_not_counted() {
    let Some(limits) = make_limits() else { return };
    // 192 MiB is far past the 128 MiB the same shell gets as a command (below).
    let mut probe = Probe::alloc(16, 192, &["--hold", "30", "--pause-ms", "10"]);
    let unit = adopt(&limits, Class::Terminal, "s1", &probe);
    probe.wait_for("holding 192");
    assert!(!unit.is_capped());
    assert_eq!(
        unit.limited(),
        None,
        "an uncapped terminal is never stopped"
    );
    assert!(
        !probe.ended(),
        "the terminal's process went on past the command cap"
    );
    assert!(
        limits.adopted_capped("s1").is_empty(),
        "a gated terminal is outside the session aggregate"
    );
    assert_eq!(limits.adopted_session_memory("s1"), 0);
    // The unit still gives the stop and the reading of the tree.
    if matches!(
        limits.mechanism(),
        imperium_limits::Mechanism::Job | imperium_limits::Mechanism::Cgroup
    ) {
        assert!(unit.usage().memory_bytes >= 128 * MIB);
    }
    unit.stop();
    assert!(probe.ended(), "stopping the unit ends its process");
}

#[test]
fn a_terminal_switched_to_command_caps_is_stopped_at_the_cap() {
    let Some(limits) = make_limits() else { return };
    let mut probe = Probe::alloc(16, 600, &["--pause-ms", "40"]);
    let unit = adopt(&limits, Class::Terminal, "s1", &probe);
    probe.wait_for("allocated 64");
    assert!(!unit.is_capped());
    // The L13 switch: the caps are set where the unit is; the process is not moved.
    unit.set_caps(command_caps(160 * MIB))
        .expect("set the caps");
    assert!(unit.is_capped());
    assert!(probe.ended(), "the capped terminal ran on past its cap");
    wait_until("the limit to be recorded", || unit.limited().is_some());
    let (limit, value) = unit.limited().expect("limited");
    assert_eq!(limit, Limit::Memory);
    assert_eq!(value, 160 * MIB);
}

#[test]
fn a_capped_terminal_counts_in_its_session_and_a_gated_one_does_not() {
    let Some(limits) = make_limits() else { return };
    let gated = Probe::alloc(16, 64, &["--hold", "30", "--pause-ms", "5"]);
    let outside = Probe::alloc(16, 64, &["--hold", "30", "--pause-ms", "5"]);
    let other = Probe::alloc(16, 64, &["--hold", "30", "--pause-ms", "5"]);
    let gated_unit = adopt(&limits, Class::Terminal, "s1", &gated);
    let outside_unit = adopt(&limits, Class::Terminal, "s1", &outside);
    let other_unit = adopt(&limits, Class::Terminal, "s2", &other);
    for probe in [&gated, &outside, &other] {
        probe.wait_for("holding 64");
    }
    outside_unit
        .set_caps(command_caps(1024 * MIB))
        .expect("set the caps");
    other_unit
        .set_caps(command_caps(1024 * MIB))
        .expect("set the caps");
    let capped = limits.adopted_capped("s1");
    assert_eq!(capped.len(), 1, "only the terminal outside the gate counts");
    assert_eq!(capped[0].id(), outside_unit.id());
    assert_eq!(capped[0].class(), Class::Terminal);
    // Its memory is the daemon's to add to the session (the OS does not hold it in the session).
    wait_until("the capped terminal's memory", || {
        limits.adopted_session_memory("s1") >= 48 * MIB
    });
    assert!(
        limits.adopted_session_memory("s1") < 2 * 64 * MIB,
        "the gated terminal's memory was counted too"
    );
    assert!(!gated_unit.is_capped());
}

#[test]
fn dropping_the_unit_ends_the_terminal() {
    let Some(limits) = make_limits() else { return };
    let mut probe = Probe::alloc(8, 16, &["--hold", "30"]);
    let unit = adopt(&limits, Class::Terminal, "s1", &probe);
    probe.wait_for("holding 16");
    drop(unit);
    assert!(
        probe.ended(),
        "kill-on-close: the unit's process outlived it"
    );
}
