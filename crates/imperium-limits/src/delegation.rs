//! Where a daemon's units live, decided once at start, before it takes its single-instance lock
//! and writes `daemon.json`: so a daemon that fails here has published nothing.
//!
//! Windows has its jobs and macOS its poll, and need nothing. Linux needs a delegated cgroup v2
//! subtree, found in this order, each step falling back cleanly (nothing is executed again, and
//! a failure leaves the daemon where it was):
//!
//! 1. the cgroup the daemon is already in, when it passes the checks (a systemd unit with
//!    `Delegate=yes`);
//! 2. a transient scope the user's systemd manager moves the daemon into, over D-Bus (`busctl`);
//! 3. `IMPERIUM_CGROUP_ROOT`, a subtree an administrator delegated, only for a daemon that was
//!    not started on demand (the caller passes it only then);
//! 4. none: rlimits and the poll.
//!
//! A daemon already inside an Imperium unit (an ancestor holds both an `imperium-daemon` and a
//! `total` child) does not move. Whatever happens, the outcome says which mechanism and which
//! root, and why each earlier step was not used.

use std::path::PathBuf;

use crate::Mechanism;

/// How the subtree was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Via {
    /// The daemon's own cgroup was already delegated.
    Delegated,
    /// A transient scope the user's systemd manager made (its name).
    Scope(String),
    /// `IMPERIUM_CGROUP_ROOT`.
    Configured,
}

/// What [`bootstrap`] decided.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub mechanism: Mechanism,
    /// Linux: the delegated subtree the units live under (the daemon sits in its
    /// `imperium-daemon` leaf).
    pub root: Option<PathBuf>,
    pub via: Option<Via>,
    /// Why each step before the one used (or all of them, in fallback) was not used.
    pub reasons: Vec<String>,
}

/// [`bootstrap`] on Linux (with the value of `IMPERIUM_CGROUP_ROOT` for a daemon that honours
/// it); on the other systems the argument is ignored.
#[cfg(target_os = "linux")]
#[must_use]
pub fn bootstrap_for(configured_root: Option<PathBuf>) -> Outcome {
    bootstrap(configured_root)
}

/// Windows: jobs. macOS: the poll. Nothing to set up.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn bootstrap_for(_configured_root: Option<PathBuf>) -> Outcome {
    Outcome {
        mechanism: if cfg!(windows) {
            Mechanism::Job
        } else {
            Mechanism::Poll
        },
        root: None,
        via: None,
        reasons: Vec::new(),
    }
}

#[cfg(target_os = "linux")]
pub use linux::{Options, bootstrap, bootstrap_with};

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        path::{Path, PathBuf},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    use super::{Outcome, Via};
    use crate::{
        Caps, Mechanism,
        cgroup::{Checks, Tree, adopt_daemon, inside_unit, own_path},
    };

    const MOUNT: &str = "/sys/fs/cgroup";
    /// The whole D-Bus step (the call and the wait for the move) and, after it, the stop of a
    /// scope that did not come in time: together well under a tenth of the clients' 20 s wait
    /// for `daemon.json`.
    const SCOPE_BUDGET: Duration = Duration::from_millis(1500);
    const STOP_BUDGET: Duration = Duration::from_millis(300);

    /// What a start may use; [`Options::default`] is the real thing.
    #[derive(Clone, Debug)]
    pub struct Options {
        /// The cgroup2 mount.
        pub mount: PathBuf,
        /// `IMPERIUM_CGROUP_ROOT`, passed only by a daemon not started on demand.
        pub configured_root: Option<PathBuf>,
        /// Where to look for `busctl`, in order.
        pub busctl: Vec<PathBuf>,
        /// The time the D-Bus step may take.
        pub scope_budget: Duration,
        /// Whether to turn the D-Bus step off (a test of the other steps).
        pub dbus: bool,
        pub(crate) checks: Checks,
    }

    impl Default for Options {
        fn default() -> Self {
            Self {
                mount: MOUNT.into(),
                configured_root: None,
                busctl: vec!["/usr/bin/busctl".into(), "/bin/busctl".into()],
                scope_budget: SCOPE_BUDGET,
                dbus: true,
                checks: Checks::REAL,
            }
        }
    }

    /// [`bootstrap_with`] with the real options and `configured_root` (the value of
    /// `IMPERIUM_CGROUP_ROOT` for a daemon that honours it).
    #[must_use]
    pub fn bootstrap(configured_root: Option<PathBuf>) -> Outcome {
        bootstrap_with(&Options {
            configured_root,
            ..Options::default()
        })
    }

    /// Finds and takes the daemon's subtree.
    #[must_use]
    pub fn bootstrap_with(options: &Options) -> Outcome {
        let mut reasons = Vec::new();
        let fallback = |reasons: Vec<String>| Outcome {
            mechanism: Mechanism::RlimitPoll,
            root: None,
            via: None,
            reasons,
        };
        let pid = std::process::id();
        let uid = rustix::process::geteuid().as_raw();
        let Some(own) = std::fs::read_to_string("/proc/self/cgroup")
            .ok()
            .and_then(|text| own_path(&options.mount, &text))
        else {
            reasons.push("the daemon is not in a cgroup v2 hierarchy".to_owned());
            return fallback(reasons);
        };
        if inside_unit(&options.mount, &own) {
            reasons.push(
                "the daemon was started inside an Imperium unit, so it stays inside that unit's \
                 caps"
                    .to_owned(),
            );
            return fallback(reasons);
        }
        // 1. Already delegated.
        let take = |base: &Path, holds_daemon: bool| {
            adopt_daemon(&options.mount, base, pid, uid, holds_daemon, options.checks)
                .and_then(|root| verify(&root).map(|()| root))
        };
        match take(&own, true) {
            Ok(root) => return used(root, Via::Delegated, reasons),
            Err(why) => reasons.push(format!("its own cgroup: {why}")),
        }
        // 2. A transient scope over D-Bus.
        if options.dbus {
            match scope(options, pid) {
                Ok((name, scope_dir)) => match take(&scope_dir, true) {
                    Ok(root) => return used(root, Via::Scope(name), reasons),
                    Err(why) => reasons.push(format!("the scope {name}: {why}")),
                },
                Err(why) => reasons.push(format!("a transient scope: {why}")),
            }
        }
        // 3. A subtree the administrator delegated.
        if let Some(root) = &options.configured_root {
            match take(root, false) {
                Ok(root) => return used(root, Via::Configured, reasons),
                Err(why) => reasons.push(format!("IMPERIUM_CGROUP_ROOT: {why}")),
            }
        }
        // 4. None.
        fallback(reasons)
    }

    fn used(root: PathBuf, via: Via, reasons: Vec<String>) -> Outcome {
        Outcome {
            mechanism: Mechanism::Cgroup,
            root: Some(root),
            via: Some(via),
            reasons,
        }
    }

    /// The units' tree opens under `root` (the controllers turn on for its children), so the
    /// mechanism reported is the one that works.
    fn verify(root: &Path) -> Result<(), String> {
        Tree::open(root, &Caps::default()).map(|_| ())
    }

    /// Asks the user's systemd manager to move this process into a new delegated scope. Decides
    /// once: on a timeout the scope is stopped, and `/proc/self/cgroup` read once more; a move
    /// that happened after all is used.
    fn scope(options: &Options, pid: u32) -> Result<(String, PathBuf), String> {
        let busctl = options
            .busctl
            .iter()
            .find(|path| path.is_file())
            .ok_or("busctl was not found")?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let name = format!("imperium-core-{pid}-{nanos:x}.scope");
        let deadline = Instant::now() + options.scope_budget;
        let pid_text = pid.to_string();
        let result = run(
            busctl,
            &[
                "--user",
                "call",
                "org.freedesktop.systemd1",
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
                "StartTransientUnit",
                "ssa(sv)a(sa(sv))",
                &name,
                "fail",
                "3",
                "PIDs",
                "au",
                "1",
                &pid_text,
                "Delegate",
                "b",
                "true",
                "CollectMode",
                "s",
                "inactive-or-failed",
                "0",
            ],
            deadline,
        );
        let moved = |_: ()| -> Option<PathBuf> {
            let own = std::fs::read_to_string("/proc/self/cgroup").ok()?;
            let path = own_path(&options.mount, &own)?;
            (path.file_name()? == name.as_str()).then_some(path)
        };
        if result.is_ok() {
            while Instant::now() < deadline {
                if let Some(path) = moved(()) {
                    return Ok((name, path));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // Fall through to the stop below: the move did not come in time.
        }
        // A start that is still queued is cancelled by the stop; one that has just finished is
        // seen by the read after it.
        let stop_deadline = Instant::now() + STOP_BUDGET;
        let _ = run(
            busctl,
            &[
                "--user",
                "call",
                "org.freedesktop.systemd1",
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
                "StopUnit",
                "ss",
                &name,
                "fail",
            ],
            stop_deadline,
        );
        if let Some(path) = moved(()) {
            return Ok((name, path));
        }
        match result {
            Err(why) => Err(why),
            Ok(()) => Err("the manager did not move the daemon in time".to_owned()),
        }
    }

    /// Runs `program` with `args` until `deadline`; a late one is killed.
    fn run(program: &Path, args: &[&str], deadline: Instant) -> Result<(), String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("{}: {err}", program.display()))?;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => {
                    let mut text = String::new();
                    if let Some(mut stderr) = child.stderr.take() {
                        let _ = std::io::Read::read_to_string(&mut stderr, &mut text);
                    }
                    return Err(format!("busctl {status}: {}", text.trim()));
                }
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("busctl did not answer in time".to_owned());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(err) => return Err(err.to_string()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::{fs, os::unix::fs::PermissionsExt as _};

        use super::*;

        fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        }

        /// Runs `scope`, retrying while the fresh script is "Text file busy": another test
        /// thread may fork while the script's write handle is still open, and the forked
        /// child holds it until it execs.
        fn scope_settled(options: &Options, pid: u32) -> Result<(String, PathBuf), String> {
            for _ in 0..40 {
                match scope(options, pid) {
                    Err(err) if err.contains("Text file busy") => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    other => return other,
                }
            }
            scope(options, pid)
        }

        #[test]
        fn a_slow_busctl_is_stopped_inside_the_budget() {
            let dir = tempfile::tempdir().unwrap();
            let slow = script(dir.path(), "busctl", "sleep 30");
            let options = Options {
                busctl: vec![slow],
                scope_budget: Duration::from_millis(400),
                ..Options::default()
            };
            let started = Instant::now();
            let err = scope_settled(&options, std::process::id()).unwrap_err();
            assert!(err.contains("did not answer in time"), "{err}");
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "the step took {:?}",
                started.elapsed()
            );
        }

        #[test]
        fn a_busctl_that_fails_or_is_missing_gives_a_reason() {
            let dir = tempfile::tempdir().unwrap();
            let failing = script(dir.path(), "busctl", "echo no bus >&2; exit 1");
            let options = Options {
                busctl: vec![failing],
                ..Options::default()
            };
            assert!(
                scope_settled(&options, 1).unwrap_err().contains("no bus"),
                "the manager's message is kept"
            );
            let options = Options {
                busctl: vec![dir.path().join("absent")],
                ..Options::default()
            };
            assert_eq!(
                scope_settled(&options, 1).unwrap_err(),
                "busctl was not found"
            );
        }

        #[test]
        fn a_busctl_that_succeeds_without_a_move_is_not_taken() {
            let dir = tempfile::tempdir().unwrap();
            let lazy = script(dir.path(), "busctl", "exit 0");
            let options = Options {
                busctl: vec![lazy],
                scope_budget: Duration::from_millis(200),
                ..Options::default()
            };
            assert!(
                scope_settled(&options, std::process::id())
                    .unwrap_err()
                    .contains("did not move the daemon in time")
            );
        }

        #[test]
        fn no_cgroup_and_no_dbus_is_the_fallback_with_its_reasons() {
            let dir = tempfile::tempdir().unwrap();
            let options = Options {
                mount: dir.path().to_owned(),
                dbus: false,
                configured_root: Some(dir.path().join("elsewhere")),
                ..Options::default()
            };
            let outcome = bootstrap_with(&options);
            assert_eq!(outcome.mechanism, Mechanism::RlimitPoll);
            assert!(outcome.root.is_none());
            assert!(!outcome.reasons.is_empty());
        }
    }
}
