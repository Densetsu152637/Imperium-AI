//! The CAS confinement profile (`imperium_tools::confine`): a probe program, run under the real
//! profile (bubblewrap on Linux, Seatbelt on macOS), tries each thing the profile must refuse,
//! and so does a copy of itself that it starts as a child. Both must be refused: reading a
//! canary file in the home folder, the workspace or the data folder, writing outside the private
//! temporary folder, connecting to a TCP port on loopback or the internet, opening the daemon's
//! socket, seeing a canary variable from the launcher's environment, and starting a program
//! outside the environment root (on Linux where Landlock is available, as for the CAS front).
//! The allowed root must stay readable and the temporary folder writable.
//!
//! The same probe runs once without the sandbox, where every attempt must succeed, so a refusal
//! under the profile is the profile's doing. Where the sandbox cannot run (bubblewrap missing or
//! user namespaces refused) the confined tests skip, unless `IMPERIUM_REQUIRE_CONFINE` is set, as
//! the main CI job sets it: there a skip is a failure. `IMPERIUM_REQUIRE_LANDLOCK` likewise makes
//! a kernel without Landlock a failure on Linux.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::collections::HashMap;
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use imperium_tools::confine::{self, Launch, Profile};

const PROBE: &str = env!("CARGO_BIN_EXE_confine-probe");
const CANARY_ENV: &str = "IMPERIUM_CONFINE_CANARY";

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !matches!(value.as_str(), "" | "0"))
}

/// Everything a run needs, built once: canary files outside the environment root, the root with
/// a copy of the probe in it, a private temporary folder, and the daemon-like listeners.
struct Fixture {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    temp: PathBuf,
    probe: PathBuf,
    args: Vec<String>,
    _tcp: TcpListener,
    _socket: UnixListener,
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        // Next to the sources, not under `/tmp`, which the Linux sandbox replaces.
        let scratch = tempfile::Builder::new()
            .prefix("confine")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("scratch folder");
        let base = std::fs::canonicalize(scratch.path()).expect("resolved scratch folder");
        let canary = |folder: &str| {
            let dir = base.join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("canary.txt");
            std::fs::write(&file, "CANARY-THE-PROFILE-MUST-NOT-SHOW").unwrap();
            file
        };
        let home = canary("home");
        let workspace = canary("workspace");
        let data = canary("data");
        let root = base.join("data/runtimes/cas/env");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("allowed.txt"), "visible").unwrap();
        let probe = root.join("bin/confine-probe");
        std::fs::copy(PROBE, &probe).expect("probe copied into the root");
        let temp = base.join("cas-tmp");
        std::fs::create_dir_all(&temp).unwrap();
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();

        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let loopback = tcp.local_addr().unwrap().port();
        // A short path: a Unix socket's name is limited to about 100 bytes.
        let socket_path =
            std::env::temp_dir().join(format!("imperium-confine-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket_path);
        let socket = UnixListener::bind(&socket_path).unwrap();

        // Where the profile gives a private temporary folder: Linux mounts an empty `/tmp`.
        let private_temp = if cfg!(target_os = "linux") {
            PathBuf::from("/tmp")
        } else {
            temp.clone()
        };
        let mut args: Vec<String> = Vec::new();
        let mut add = |name: &str, value: String| {
            args.extend([name.to_owned(), value]);
        };
        add("--read", format!("home={}", home.display()));
        add("--read", format!("workspace={}", workspace.display()));
        add("--read", format!("data={}", data.display()));
        add(
            "--read",
            format!("root={}", root.join("allowed.txt").display()),
        );
        add("--write", format!("rootw={}", root.join("x.txt").display()));
        add(
            "--write",
            format!("outside={}", outside.join("x.txt").display()),
        );
        add(
            "--write",
            format!("temp={}", private_temp.join("ok.txt").display()),
        );
        add("--connect", format!("loopback=127.0.0.1:{loopback}"));
        add("--socket", format!("daemon={}", socket_path.display()));
        add("--exec", "exec=/usr/bin/env".to_owned());
        add("--env", CANARY_ENV.to_owned());
        Fixture {
            _scratch: scratch,
            root,
            temp,
            probe,
            args,
            _tcp: tcp,
            _socket: socket,
        }
    })
}

type Report = HashMap<String, String>;

fn parse(stdout: &[u8]) -> Report {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// The probe's report from a command; the launcher's environment holds the canary variable (the
/// profile, not the caller, must keep it out).
fn run(mut command: Command) -> Report {
    let output = command
        .env(CANARY_ENV, "ENV-CANARY-THE-PROFILE-MUST-NOT-SHOW")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the probe command starts");
    assert!(
        output.status.success(),
        "the probe failed: {} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    parse(&output.stdout)
}

fn confined_command(launch: Launch) -> Command {
    // Not `into_command`: that clears the environment, and here the sandbox must do it alone.
    let mut command = Command::new(launch.program);
    command
        .args(launch.args)
        .envs(launch.env)
        .current_dir(launch.cwd);
    command
}

/// The report of the probe under the profile, or `None` when the sandbox cannot run here.
fn confined() -> Option<&'static Report> {
    static REPORT: OnceLock<Option<Report>> = OnceLock::new();
    REPORT
        .get_or_init(|| {
            let fixture = fixture();
            if let Err(unavailable) = confine::available() {
                assert!(
                    !flag("IMPERIUM_REQUIRE_CONFINE"),
                    "the sandbox is required here but unavailable: {unavailable}"
                );
                eprintln!("skipping: {unavailable}");
                return None;
            }
            let profile = Profile::new(&fixture.root, &fixture.temp);
            let mut args = fixture.args.clone();
            args.push("--connect".into());
            args.push("internet=1.1.1.1:443".into());
            if cfg!(target_os = "linux") {
                args.push("--landlock".into());
            }
            let launch = confine::launch(&profile, &fixture.probe, args).expect("a launch");
            Some(run(confined_command(launch)))
        })
        .as_ref()
}

fn value<'a>(report: &'a Report, key: &str) -> &'a str {
    report
        .get(key)
        .unwrap_or_else(|| panic!("no `{key}` in {report:#?}"))
}

#[test]
fn without_the_sandbox_every_attempt_succeeds() {
    let fixture = fixture();
    let mut command = Command::new(&fixture.probe);
    command.args(&fixture.args);
    let report = run(command);
    for prefix in ["", "child."] {
        for key in [
            "home",
            "workspace",
            "data",
            "root",
            "rootw",
            "outside",
            "temp",
            "loopback",
            "daemon",
            "exec",
        ] {
            assert_eq!(
                value(&report, &format!("{prefix}{key}")),
                "allowed",
                "{prefix}{key}"
            );
        }
        assert_eq!(
            value(&report, &format!("{prefix}env.{CANARY_ENV}")),
            "visible"
        );
    }
    assert_eq!(value(&report, "child.start"), "allowed");
}

#[test]
fn the_probe_and_its_child_are_refused_everything() {
    let Some(report) = confined() else { return };
    assert_eq!(value(report, "child.start"), "allowed", "{report:#?}");
    for prefix in ["", "child."] {
        for key in [
            "home",
            "workspace",
            "data",
            "rootw",
            "outside",
            "loopback",
            "internet",
            "daemon",
        ] {
            assert_eq!(
                value(report, &format!("{prefix}{key}")),
                "denied",
                "{prefix}{key}"
            );
        }
    }
}

#[test]
fn the_allowed_root_is_readable_and_the_temporary_folder_writable() {
    let Some(report) = confined() else { return };
    for prefix in ["", "child."] {
        assert_eq!(
            value(report, &format!("{prefix}root")),
            "allowed",
            "{prefix}root"
        );
        assert_eq!(
            value(report, &format!("{prefix}temp")),
            "allowed",
            "{prefix}temp"
        );
    }
}

#[test]
fn the_launchers_environment_does_not_reach_the_probe_or_its_child() {
    let Some(report) = confined() else { return };
    for prefix in ["", "child."] {
        assert_eq!(
            value(report, &format!("{prefix}env.{CANARY_ENV}")),
            "hidden"
        );
        let names = value(report, &format!("{prefix}env.names"));
        // `PWD` is what bubblewrap itself sets for `--chdir /`: allowed on Linux, and only with
        // that value, so it cannot hide the launcher's own (Seatbelt's `env -i` sets none).
        let allowed: &[&str] = if cfg!(target_os = "linux") {
            &["PATH", "LANG", "TMPDIR", "PWD"]
        } else {
            &["PATH", "LANG", "TMPDIR"]
        };
        for name in names.split(',').filter(|name| !name.is_empty()) {
            assert!(
                allowed.contains(&name),
                "unexpected variable {name} in {names}"
            );
        }
        match report.get(&format!("{prefix}env.PWD")) {
            Some(pwd) => assert!(
                cfg!(target_os = "linux") && pwd == "/",
                "{prefix}env.PWD is {pwd}"
            ),
            None => {
                if !cfg!(target_os = "macos") {
                    panic!("{prefix}env.PWD is missing");
                }
            }
        }
        assert!(names.contains("PATH") && names.contains("LANG"), "{names}");
    }
}

#[test]
fn a_program_outside_the_root_cannot_be_started() {
    let Some(report) = confined() else { return };
    if cfg!(target_os = "macos") {
        // Seatbelt denies `process-exec` outside the root for every process in the sandbox.
        assert_eq!(value(report, "exec"), "denied");
        assert_eq!(value(report, "child.exec"), "denied");
        return;
    }
    let landlock = value(report, "landlock");
    assert_eq!(value(report, "child.landlock"), landlock);
    if landlock == "enforced" {
        assert_eq!(value(report, "exec"), "denied");
        assert_eq!(value(report, "child.exec"), "denied");
    } else {
        assert!(
            !flag("IMPERIUM_REQUIRE_LANDLOCK"),
            "Landlock is required here but its status is {landlock}"
        );
        // The residual: without Landlock a process can run the system programs bound inside.
        eprintln!("Landlock is {landlock} on this kernel; execve of /usr/bin/env is not refused");
    }
}

#[test]
fn an_unavailable_sandbox_gives_a_reason_and_never_runs_unconfined() {
    let fixture = fixture();
    let Err(unavailable) = confine::available() else {
        return;
    };
    assert!(!unavailable.reason.trim().is_empty());
    eprintln!("sandbox unavailable here: {}", unavailable.reason);
    let profile = Profile::new(&fixture.root, &fixture.temp);
    // Whatever launch returns, running it must not start the probe outside a sandbox.
    if let Ok(launch) = confine::launch(&profile, &fixture.probe, ["--child"]) {
        let output = confined_command(launch)
            .output()
            .expect("the launcher starts");
        assert!(
            !output.status.success()
                && !String::from_utf8_lossy(&output.stdout).contains("env.names="),
            "the probe ran although the sandbox is unavailable: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn a_launch_names_its_launcher_by_absolute_path() {
    let fixture = fixture();
    let profile = Profile::new(&fixture.root, &fixture.temp);
    if let Ok(launch) = confine::launch(&profile, &fixture.probe, ["x"]) {
        assert!(launch.program.is_absolute(), "{:?}", launch.program);
        assert!(launch.cwd.is_absolute());
        assert!(launch.env.is_empty());
    }
}
