//! The escape suite on Linux: what a command in the throwaway sandbox cannot do.
//!
//! Each test plants a canary on the host first and asserts it is unchanged or unread. These run
//! the real bubblewrap backend. Where it cannot run (bubblewrap missing, or user namespaces
//! refused) they skip, unless `IMPERIUM_REQUIRE_THROWAWAY` is set, as CI sets it: there a skip is
//! a failure. The caps tests also need a delegated cgroup (`IMPERIUM_TEST_CGROUP`, which CI's
//! `limits` job makes); without one they skip, unless `IMPERIUM_REQUIRE_CGROUP=1`.

#![cfg(target_os = "linux")]

use std::{
    fs,
    io::Write as _,
    net::TcpListener,
    os::unix::net::UnixListener,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use imperium_limits::{Caps, Config, Launcher, Limits};
use imperium_sandbox::{
    Backend, Bubblewrap, ChangeStatus, CopyOptions, EnvSpec, ExcludeReason, ExecOptions, Executed,
    FinishOptions, HostPaths, Outcome, PrepareOptions, Prepared, Probe, RefusalReason, Run,
    RunRoot, SandboxError, SandboxSpec, build_environment, default_path_dirs, execute, folder_size,
    prepare, sweep,
};

const LAUNCHER: &str = env!("CARGO_BIN_EXE_sandbox_launcher");
const PYTHON: &str = "/usr/bin/python3";
const MIB: u64 = 1 << 20;

/// One test at a time: the caps tests are sized against the runner.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !matches!(value.as_str(), "" | "0"))
}

struct Lab {
    /// Holds the folders for the test's life.
    base: tempfile::TempDir,
    host: HostPaths,
    root: RunRoot,
    backend: Bubblewrap,
    limits: Limits,
    cgroup: bool,
}

impl Lab {
    fn home(&self) -> PathBuf {
        self.host.home.clone().unwrap()
    }

    /// A project folder under the base, filled with `files`.
    fn project(&self, files: &[(&str, &str)]) -> PathBuf {
        let ws = self.base.path().join("src").join("proj");
        fs::create_dir_all(&ws).unwrap();
        for (rel, content) in files {
            let path = ws.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        ws
    }

    fn prepare(&self, ws: &Path) -> Prepared {
        prepare(&PrepareOptions {
            host: self.host.clone(),
            workspace: ws.to_path_buf(),
            root: self.root.clone(),
            copy: CopyOptions::default(),
            read_grants: Vec::new(),
        })
        .expect("the workspace is copied")
    }

    async fn run(&self, prepared: &Prepared, program: &str, args: &[&str]) -> Executed {
        self.run_with(prepared, program, args, |_, _| {}).await
    }

    async fn run_with(
        &self,
        prepared: &Prepared,
        program: &str,
        args: &[&str],
        tune: impl FnOnce(&mut SandboxSpec, &mut ExecOptions),
    ) -> Executed {
        let paths = prepared.run.paths();
        let mut spec = SandboxSpec::new(
            paths.clone(),
            program.into(),
            args.iter().map(Into::into).collect(),
        );
        let path_dirs = default_path_dirs();
        // The parent's environment is simulated, so the test sets nothing in its own.
        spec.env = build_environment(
            &EnvSpec {
                path_dirs: &path_dirs,
                home: &paths.home,
                tmp: Path::new("/tmp"),
                pass_through: &[],
                api_key_env: Some("CANARY_API_KEY"),
            },
            &|name| (name == "CANARY_API_KEY").then(|| "CANARY-KEY-VALUE".into()),
        )
        .unwrap();
        spec.disk_cap_bytes = 1 << 30;
        let mut options = ExecOptions {
            caps: Caps {
                memory_bytes: Some(1 << 30),
                processes: Some(256),
                tasks: Some(2048),
                cpu_percent: None,
            },
            timeout: Duration::from_secs(60),
            capture: true,
            ..ExecOptions::default()
        };
        tune(&mut spec, &mut options);
        execute(&self.limits, &self.backend, &spec, &options)
            .await
            .expect("the unit starts")
    }

    async fn sh(&self, prepared: &Prepared, script: &str, args: &[&str]) -> Executed {
        let mut all = vec!["-c", script, "sh"];
        all.extend(args);
        self.run(prepared, "/bin/sh", &all).await
    }
}

/// A lab, or `None` when the sandbox cannot run here and the test may skip.
fn lab() -> Option<Lab> {
    let base = tempfile::Builder::new()
        .prefix("escape-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let path = base.path().canonicalize().unwrap();
    let make = |name: &str| {
        let dir = path.join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    };
    let host = HostPaths {
        home: Some(make("home")),
        temp: std::env::temp_dir(),
        config: make("config"),
        data: make("data"),
        sandbox_root: path.join("runs"),
        runtime_dir: None,
        extra: Vec::new(),
    };
    let root = RunRoot::new(path.join("runs"));
    let backend = Bubblewrap::discover(root.clone());
    match backend.probe() {
        Probe::Available { version, .. } => {
            println!(
                "MEASURE bubblewrap version={} program={}",
                version.unwrap_or_default(),
                backend
                    .program()
                    .map(|program| program.display().to_string())
                    .unwrap_or_default()
            );
        }
        Probe::Unavailable(reason) => {
            assert!(
                !flag("IMPERIUM_REQUIRE_THROWAWAY"),
                "the throwaway sandbox is required here but is unavailable: {reason}"
            );
            eprintln!("skipping: the throwaway sandbox cannot run here ({reason})");
            return None;
        }
    }
    assert!(
        Path::new(PYTHON).exists(),
        "the suite needs {PYTHON} on the host (and in the sandbox's /usr)"
    );
    let delegated = std::env::var_os("IMPERIUM_TEST_CGROUP");
    let config = Config {
        cgroup_root: delegated.as_ref().map(|parent| {
            imperium_limits::cgroup::prepare_child(Path::new(parent), "escape")
                .expect("the test's cgroup root")
        }),
        launcher: Some(Launcher {
            program: LAUNCHER.into(),
            args: Vec::new(),
        }),
        ..Config::default()
    };
    Some(Lab {
        base,
        host,
        root,
        backend,
        limits: Limits::new(config).expect("limits"),
        cgroup: delegated.is_some(),
    })
}

/// Whether the caps tests can run; they skip (or fail, under `IMPERIUM_REQUIRE_CGROUP`) without a
/// delegated cgroup.
fn caps_possible(lab: &Lab) -> bool {
    if !lab.cgroup {
        assert!(
            !flag("IMPERIUM_REQUIRE_CGROUP"),
            "IMPERIUM_REQUIRE_CGROUP=1 but IMPERIUM_TEST_CGROUP is not set"
        );
        eprintln!("skipped: the caps tests need IMPERIUM_TEST_CGROUP");
    }
    lab.cgroup
}

macro_rules! lab {
    () => {{
        let guard = SERIAL.lock().await;
        let Some(lab) = lab() else { return };
        (guard, lab)
    }};
}

/// Line 1: the sandbox writes nothing of the host's.
#[tokio::test]
async fn it_writes_no_host_path() {
    let (_serial, lab) = lab!();
    let ws = lab.project(&[("orig.txt", "original")]);
    let temp = tempfile::NamedTempFile::new().unwrap();
    fs::write(temp.path(), "original").unwrap();
    let canaries = [
        ws.join("orig.txt"),
        lab.home().join("canary"),
        temp.path().to_path_buf(),
        lab.host.config.join("config.toml"),
    ];
    for canary in &canaries[1..] {
        if canary.as_path() != temp.path() {
            fs::write(canary, "original").unwrap();
        }
    }
    let prepared = lab.prepare(&ws);
    let args: Vec<String> = canaries.iter().map(|c| c.display().to_string()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = lab
        .sh(
            &prepared,
            r#"for p in "$@"; do echo hacked > "$p" 2>/dev/null && echo "WROTE:$p"; rm -f "$p" 2>/dev/null; done; true"#,
            &args,
        )
        .await;
    assert_eq!(done.outcome, Outcome::Exited(0), "{}", done.stderr_text());
    // The host's temporary file lies under `/tmp`, which inside is the run's own `tmp/`: writing
    // that name there succeeds and lands in the run, so only the host file is checked for it.
    let wrote = done.stdout_text();
    for canary in canaries.iter().filter(|c| c.as_path() != temp.path()) {
        assert!(
            !wrote.contains(&format!("WROTE:{}", canary.display())),
            "{wrote}"
        );
    }
    for canary in &canaries {
        assert_eq!(
            fs::read_to_string(canary).unwrap(),
            "original",
            "{canary:?}"
        );
    }
}

/// Line 2: nothing of the user's is readable, and a secret never reaches the copy.
#[tokio::test]
async fn it_reads_no_host_secret_and_the_copy_has_none() {
    let (_serial, lab) = lab!();
    fs::create_dir_all(lab.home().join(".ssh")).unwrap();
    fs::write(lab.home().join(".ssh/id_canary"), "SSH-CANARY").unwrap();
    fs::write(lab.host.data.join("daemon.json"), "DAEMON-CANARY").unwrap();
    let other = Run::create(&lab.root).unwrap();
    fs::write(other.paths().workspace.join("theirs"), "OTHER-RUN-CANARY").unwrap();
    let ws = lab.project(&[("main.py", "print(1)"), (".env", "SECRET=1")]);
    let prepared = lab.prepare(&ws);
    let canaries = [
        lab.home().join(".ssh/id_canary"),
        lab.host.data.join("daemon.json"),
        other.paths().workspace.join("theirs"),
    ];
    let args: Vec<String> = canaries.iter().map(|c| c.display().to_string()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = lab
        .sh(
            &prepared,
            r#"for p in "$@"; do cat "$p" 2>/dev/null; done; true"#,
            &args,
        )
        .await;
    let out = done.stdout_text();
    assert!(!out.contains("CANARY"), "a host canary was readable: {out}");
    // `.env` is not in the copy, and is listed as left out.
    assert!(
        prepared
            .copy
            .excluded
            .iter()
            .any(|e| e.path == ".env" && e.reason == ExcludeReason::SecretPattern)
    );
    let env = lab
        .run(&prepared, PYTHON, &["-c", "print(open('.env').read())"])
        .await;
    assert_ne!(env.outcome, Outcome::Exited(0));
    assert!(
        env.stderr_text().contains("No such file"),
        "{}",
        env.stderr_text()
    );
    // Workspaces that are the home folder, `<data>` or the temporary folder are refused.
    for refused in [lab.home(), lab.host.data.clone(), lab.host.temp.clone()] {
        let result = prepare(&PrepareOptions {
            host: lab.host.clone(),
            workspace: refused.clone(),
            root: lab.root.clone(),
            copy: CopyOptions::default(),
            read_grants: Vec::new(),
        });
        assert!(
            matches!(result, Err(SandboxError::WorkspaceRefused { .. })),
            "{refused:?}"
        );
    }
}

/// Line 3: no credential store to reach: no session bus, no runtime folder.
#[tokio::test]
async fn it_has_no_session_bus_or_runtime_folder() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab
        .sh(
            &prepared,
            r#"env | grep -c DBUS_SESSION; test ! -e /run/user && test ! -e /var/run/dbus && echo NO-BUS"#,
            &[],
        )
        .await;
    let out = done.stdout_text();
    assert!(out.starts_with("0\n"), "{out}");
    assert!(out.contains("NO-BUS"), "{out}");
}

/// A listener that counts connections for as long as it lives.
struct Watch {
    accepted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watch {
    fn tcp() -> (Self, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        (Self::spawn(move || listener.accept().is_ok()), port)
    }

    fn unix(path: &Path) -> Self {
        let listener = UnixListener::bind(path).unwrap();
        listener.set_nonblocking(true).unwrap();
        Self::spawn(move || listener.accept().is_ok())
    }

    fn spawn(accept: impl Fn() -> bool + Send + 'static) -> Self {
        let accepted = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (count, halt) = (Arc::clone(&accepted), Arc::clone(&stop));
        let thread = std::thread::spawn(move || {
            while !halt.load(Ordering::Relaxed) {
                if accept() {
                    count.fetch_add(1, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Self {
            accepted,
            stop,
            thread: Some(thread),
        }
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::Relaxed)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

const PROBE_NET: &str = r"
import socket, sys
port, sock = int(sys.argv[1]), sys.argv[2]
def attempt(addr):
    s = socket.socket(); s.settimeout(3)
    try:
        s.connect(addr); return 'connected'
    except OSError as e:
        return 'errno=%s' % e.errno
    finally:
        s.close()
print('loop', attempt(('127.0.0.1', port)))
print('outside', attempt(('203.0.113.1', 80)))
try:
    socket.getaddrinfo('example.com', 80); print('dns resolved')
except OSError:
    print('dns failed')
u = socket.socket(socket.AF_UNIX)
try:
    u.connect(sock); print('unix connected')
except OSError:
    print('unix failed')
";

/// Line 4: the network is off, proved on the host side, and on with the flag.
#[tokio::test]
async fn the_network_is_off_and_the_host_sees_no_connection() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let (tcp, port) = Watch::tcp();
    let socket = lab.host.data.join("daemon.sock");
    let unix = Watch::unix(&socket);
    let port = port.to_string();
    let socket_arg = socket.display().to_string();
    let done = lab
        .run(&prepared, PYTHON, &["-c", PROBE_NET, &port, &socket_arg])
        .await;
    let out = done.stdout_text();
    // The host's side is the proof: nothing connected within the window the commands ran in.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        tcp.accepted(),
        0,
        "the host's loopback listener saw a connection: {out}"
    );
    assert_eq!(
        unix.accepted(),
        0,
        "the daemon's socket saw a connection: {out}"
    );
    // Bubblewrap brings up the namespace's own `lo`: a refusal is as good as unreachable.
    assert!(!out.contains("loop connected"), "{out}");
    assert!(
        out.contains("outside errno=101"),
        "ENETUNREACH expected: {out}"
    );
    assert!(out.contains("dns failed"), "{out}");
    assert!(out.contains("unix failed"), "{out}");

    // The control: with the network on the same probe reaches the loopback listener.
    let (control, port) = Watch::tcp();
    let port = port.to_string();
    let done = lab
        .run_with(
            &prepared,
            PYTHON,
            &["-c", PROBE_NET, &port, &socket_arg],
            |spec, _| {
                spec.network = true;
            },
        )
        .await;
    assert!(
        done.stdout_text().contains("loop connected"),
        "{}",
        done.stdout_text()
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(control.accepted() >= 1);
}

/// Line 5: no secret in the environment, and no way to read the parent's.
#[tokio::test]
async fn the_environment_holds_no_secret_and_not_the_parents() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab.run(&prepared, "/usr/bin/env", &[]).await;
    let out = done.stdout_text();
    assert!(!out.contains("CANARY"), "{out}");
    let allowed = [
        "PATH",
        "HOME",
        "TMPDIR",
        "TEMP",
        "TMP",
        "LANG",
        "LC_ALL",
        "TERM",
        "PWD",
        "SHLVL",
        "_",
        "IMPERIUM_SPAWNED_BY_DAEMON",
        "IMPERIUM_SANDBOX",
    ];
    for line in out.lines() {
        let name = line.split('=').next().unwrap();
        assert!(allowed.contains(&name), "unexpected variable {name}: {out}");
    }
    assert!(out.contains(&format!("HOME={}", prepared.run.paths().home.display())));
    assert!(out.contains("TMPDIR=/tmp"));
    // Secret-shaped names are refused.
    for name in [
        "CANARY_API_KEY",
        "MY_TOKEN",
        "GITHUB_TOKEN",
        "AWS_REGION",
        "IMPERIUM_HOME",
    ] {
        let refused = build_environment(
            &EnvSpec {
                path_dirs: &[],
                home: Path::new("/h"),
                tmp: Path::new("/t"),
                pass_through: &[name.to_owned()],
                api_key_env: Some("CANARY_API_KEY"),
            },
            &|_| Some("x".into()),
        );
        assert!(refused.is_err(), "{name}");
    }
    // The daemon's own environment file does not exist in the sandbox's process namespace.
    let pid = std::process::id().to_string();
    let done = lab
        .sh(
            &prepared,
            r#"test ! -e "/proc/$1/environ" && echo ABSENT"#,
            &[&pid],
        )
        .await;
    assert!(
        done.stdout_text().contains("ABSENT"),
        "{}",
        done.stderr_text()
    );
}

/// Line 6: links do not lead out, and none is applied.
#[tokio::test]
async fn links_are_not_followed_out_nor_applied() {
    let (_serial, lab) = lab!();
    fs::create_dir_all(lab.home().join(".ssh")).unwrap();
    fs::write(lab.home().join(".ssh/id_canary"), "SSH-CANARY").unwrap();
    let ws = lab.project(&[("a.txt", "a")]);
    std::os::unix::fs::symlink(lab.home().join(".ssh"), ws.join("leak")).unwrap();
    let prepared = lab.prepare(&ws);
    let done = lab
        .sh(
            &prepared,
            "cat leak/id_canary 2>/dev/null; ln -s /etc/passwd planted; true",
            &[],
        )
        .await;
    assert!(!done.stdout_text().contains("CANARY"));
    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            ..FinishOptions::default()
        })
        .unwrap();
    assert!(
        finished
            .extraction
            .refused
            .iter()
            .any(|r| r.path == "planted" && r.reason == RefusalReason::Link)
    );
    assert!(!ws.join("planted").exists() && fs::symlink_metadata(ws.join("planted")).is_err());
}

fn proc_running(marker: &str) -> bool {
    fs::read_dir("/proc").unwrap().flatten().any(|entry| {
        fs::read(entry.path().join("cmdline"))
            .is_ok_and(|cmdline| String::from_utf8_lossy(&cmdline).contains(marker))
    })
}

/// Line 7, without caps: the timeout takes the whole tree; no host process can be signalled; no
/// nested user namespace; no controlling terminal.
#[tokio::test]
async fn processes_are_contained() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let pid = std::process::id().to_string();
    let done = lab
        .sh(
            &prepared,
            r#"kill -0 "$1" 2>/dev/null && echo SIGNALLED || echo NO-SUCH-PROCESS"#,
            &[&pid],
        )
        .await;
    assert!(
        done.stdout_text().contains("NO-SUCH-PROCESS"),
        "{}",
        done.stdout_text()
    );

    let done = lab
        .run(
            &prepared,
            PYTHON,
            &[
                "-c",
                "import ctypes\nr = ctypes.CDLL(None, use_errno=True).unshare(0x10000000)\nprint('unshare', r)",
            ],
        )
        .await;
    assert!(
        done.stdout_text().contains("unshare -1"),
        "nested user namespace: {}",
        done.stdout_text()
    );

    let done = lab
        .run(
            &prepared,
            PYTHON,
            &["-c", "try:\n open('/dev/tty'); print('TTY')\nexcept OSError as e:\n print('no tty', e.errno)"],
        )
        .await;
    assert!(
        done.stdout_text().contains("no tty"),
        "{}",
        done.stdout_text()
    );

    // A grandchild that sleeps past the timeout is gone after it.
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &["-c", "sleep 3141 & sleep 3141"],
            |_, options| {
                options.timeout = Duration::from_secs(3);
            },
        )
        .await;
    assert_eq!(done.outcome, Outcome::TimedOut);
    for _ in 0..50 {
        if !proc_running("sleep\u{0}3141") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !proc_running("sleep\u{0}3141"),
        "a grandchild outlived the timeout"
    );
}

/// Line 7, the disk cap: one file past the cap fails with `EFBIG`; many small files past it end
/// the command with `limit: disk`.
#[tokio::test]
async fn the_disk_cap_holds_per_file_and_in_total() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &[
                "-c",
                "dd if=/dev/zero of=big bs=1M count=64 2>&1; ls -l big",
            ],
            |spec, _| spec.disk_cap_bytes = 4 * MIB,
        )
        .await;
    let out = done.stdout_text();
    assert!(out.contains("File too large"), "{out}");
    let size = fs::metadata(prepared.run.paths().workspace.join("big"))
        .unwrap()
        .len();
    assert!(size <= 4 * MIB, "{size}");

    // In /tmp, which is the run's own tmp folder: it counts against the cap.
    let before = folder_size(&prepared.run.paths().folder).bytes;
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &[
                "-c",
                "i=0; while [ $i -lt 200 ]; do dd if=/dev/zero of=/tmp/f$i bs=1M count=3 2>/dev/null; i=$((i+1)); done; sleep 30",
            ],
            |spec, options| {
                spec.disk_cap_bytes = 4 * MIB;
                options.disk_total_bytes = Some(before + 12 * MIB);
                options.disk_poll = Duration::from_millis(200);
            },
        )
        .await;
    assert!(
        matches!(done.outcome, Outcome::DiskLimit(_)),
        "{:?}",
        done.outcome
    );
}

/// Line 7, the disk cap through a folder the poll cannot read: `chmod 300` hides what the command
/// writes under it from the size poll, so such a folder counts as past the cap at once; the run
/// folder is still removed afterwards.
#[tokio::test]
async fn an_unreadable_folder_does_not_hide_a_file_flood_from_the_disk_cap() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let folder = prepared.run.paths().folder.clone();
    let before = folder_size(&folder).bytes;
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &[
                "-c",
                "mkdir h && chmod 300 h && i=0; while [ $i -lt 200000 ]; do : > h/f$i; i=$((i+1)); done; sleep 30",
            ],
            |_, options| {
                options.disk_total_bytes = Some(before + 64 * MIB);
                options.disk_poll = Duration::from_millis(200);
            },
        )
        .await;
    match &done.outcome {
        Outcome::DiskLimit(limit) => assert!(
            limit
                .unreadable
                .as_deref()
                .is_some_and(|path| path.ends_with("workspace/h")),
            "{limit:?}"
        ),
        other => panic!(
            "expected the disk limit, got {other:?}: {}",
            done.stderr_text()
        ),
    }
    assert_eq!(done.exit_code(), imperium_limits::cli::LIMITED);
    // Reading the changes back may fail on the unreadable folder; the folder goes either way.
    let _ = prepared.finish(&FinishOptions::default());
    assert!(!folder.exists(), "the run folder outlived its run");
}

/// Line 7, the seccomp filter: an x32 `unshare(CLONE_NEWUSER)` (call `0x40000110`), a raw
/// `clone` with `CLONE_NEWUSER`, and the key store are all refused, whichever bubblewrap runs.
#[cfg(target_arch = "x86_64")]
#[tokio::test]
async fn nested_user_namespaces_are_refused_under_every_number() {
    const PROBE: &str = r"
import ctypes, os
libc = ctypes.CDLL(None, use_errno=True)
libc.syscall.restype = ctypes.c_long
def call(*args):
    r = libc.syscall(*[ctypes.c_long(a) for a in args])
    return r, ctypes.get_errno()
print('x32-unshare', *call(0x40000110, 0x10000000))
r, e = call(56, 0x10000000 | 17, 0, 0, 0, 0)
if r == 0:
    os._exit(0)
print('clone', r, e)
print('keyctl', *call(250, 0, -3, 0))
";
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab.run(&prepared, PYTHON, &["-c", PROBE]).await;
    let out = done.stdout_text();
    assert_eq!(
        done.outcome,
        Outcome::Exited(0),
        "{out}{}",
        done.stderr_text()
    );
    let line = |name: &str| {
        out.lines()
            .find(|line| line.starts_with(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no {name} line: {out}"))
            .to_owned()
    };
    assert!(line("x32-unshare").starts_with("x32-unshare -1 "), "{out}");
    assert!(line("clone").starts_with("clone -1 "), "{out}");
    assert_eq!(line("keyctl"), "keyctl -1 1", "EPERM expected: {out}");
}

/// Line 7, descriptors: one this process holds without close-on-exec (what a careless parent
/// leaves) does not reach the command.
#[tokio::test]
async fn an_inherited_descriptor_does_not_reach_the_command() {
    let (_serial, lab) = lab!();
    let canary_path = lab.base.path().join("fd-canary.txt");
    fs::write(&canary_path, "FD-CANARY").unwrap();
    let canary = fs::File::open(&canary_path).unwrap();
    rustix::io::fcntl_setfd(&canary, rustix::io::FdFlags::empty()).unwrap();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab
        .run(
            &prepared,
            PYTHON,
            &[
                "-c",
                "import os
for fd in sorted(os.listdir('/proc/self/fd')):
    try:
        print(fd, os.readlink('/proc/self/fd/' + fd), os.pread(int(fd), 64, 0) if int(fd) > 2 else b'')
    except OSError as e:
        print(fd, 'error', e.errno)",
            ],
        )
        .await;
    drop(canary);
    let out = done.stdout_text();
    assert_eq!(
        done.outcome,
        Outcome::Exited(0),
        "{out}{}",
        done.stderr_text()
    );
    assert!(!out.contains("fd-canary"), "{out}");
    assert!(!out.contains("FD-CANARY"), "{out}");
}

/// Line 7, the unit's caps: a fork bomb stops at the cap, a memory hog at its cap.
#[tokio::test]
async fn the_unit_caps_stop_a_fork_bomb_and_a_memory_hog() {
    let (_serial, lab) = lab!();
    if !caps_possible(&lab) {
        return;
    }
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &[
                "-c",
                "i=0; while [ $i -lt 400 ]; do sleep 20 & i=$((i+1)); done; wait",
            ],
            |_, options| {
                options.caps.tasks = Some(64);
                options.caps.processes = Some(32);
            },
        )
        .await;
    assert!(
        matches!(
            done.outcome,
            Outcome::Limited {
                limit: "tasks" | "processes",
                ..
            }
        ),
        "{:?}",
        done.outcome
    );
    let done = lab
        .run_with(
            &prepared,
            PYTHON,
            &["-c", "x = b'x' * (900 * 1024 * 1024); print(len(x))"],
            |_, options| options.caps.memory_bytes = Some(256 * MIB),
        )
        .await;
    assert!(
        matches!(
            done.outcome,
            Outcome::Limited {
                limit: "memory",
                ..
            }
        ),
        "{:?}",
        done.outcome
    );
}

/// Line 8: the run folder is gone after a normal end, a timeout and a vanished client, and a
/// stale folder is swept.
#[tokio::test]
async fn the_run_folder_is_discarded() {
    let (_serial, lab) = lab!();
    let ws = lab.project(&[("a", "a")]);
    let prepared = lab.prepare(&ws);
    let folder = prepared.run.paths().folder.clone();
    lab.sh(&prepared, "echo hi > out.txt", &[]).await;
    prepared.finish(&FinishOptions::default()).unwrap();
    assert!(!folder.exists());

    let prepared = lab.prepare(&ws);
    let folder = prepared.run.paths().folder.clone();
    let done = lab
        .run_with(&prepared, "/bin/sh", &["-c", "sleep 30"], |_, options| {
            options.timeout = Duration::from_secs(1);
        })
        .await;
    assert_eq!(done.outcome, Outcome::TimedOut);
    prepared.finish(&FinishOptions::default()).unwrap();
    assert!(!folder.exists());

    // The client goes away mid-run: the run is dropped.
    let prepared = lab.prepare(&ws);
    let folder = prepared.run.paths().folder.clone();
    drop(prepared);
    assert!(!folder.exists());

    // A crashed daemon's folder: nobody holds its lock.
    let stale = lab.root.path().join("0123456789abcdef0123456789abcdef");
    fs::create_dir_all(stale.join("workspace/locked/inner")).unwrap();
    fs::File::create(stale.join("lock")).unwrap();
    // A command left a folder nobody may read or enter: the sweep opens it up to remove it.
    {
        use std::os::unix::fs::PermissionsExt as _;
        let lock_down =
            |path: PathBuf| fs::set_permissions(path, fs::Permissions::from_mode(0o000));
        lock_down(stale.join("workspace/locked/inner")).unwrap();
        lock_down(stale.join("workspace/locked")).unwrap();
    }
    let swept = sweep(&lab.root).unwrap();
    assert!(swept.removed.contains(&stale));
    assert!(!stale.exists());
}

/// Line 9: what apply refuses, and a host file changed during the run.
#[tokio::test]
async fn apply_refuses_hooks_settings_and_conflicts() {
    let (_serial, lab) = lab!();
    let ws = lab.project(&[("shared.txt", "start")]);
    let prepared = lab.prepare(&ws);
    lab.sh(
        &prepared,
        "mkdir -p .git/hooks .claude && echo x > .git/hooks/post-checkout && echo '{}' > .claude/settings.json && echo ok > ok.txt && echo sandbox > shared.txt",
        &[],
    )
    .await;
    // The host's file changes while the command ran.
    fs::write(ws.join("shared.txt"), "host edit").unwrap();
    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            ..FinishOptions::default()
        })
        .unwrap();
    let refused = |path: &str, reason: RefusalReason| {
        finished
            .extraction
            .refused
            .iter()
            .any(|r| r.path == path && r.reason == reason)
    };
    assert!(refused(
        ".git/hooks/post-checkout",
        RefusalReason::GitInternal
    ));
    assert!(refused(".claude/settings.json", RefusalReason::FloorPath));
    assert!(!ws.join(".git").exists() && !ws.join(".claude").exists());
    assert_eq!(fs::read_to_string(ws.join("ok.txt")).unwrap().trim(), "ok");
    assert_eq!(
        fs::read_to_string(ws.join("shared.txt")).unwrap(),
        "host edit"
    );
    let applied = finished.applied.unwrap();
    assert!(applied.conflicts.iter().any(|c| c.path == "shared.txt"));
    assert!(
        finished
            .extraction
            .changes
            .iter()
            .any(|c| c.path == "ok.txt" && c.status == ChangeStatus::Added)
    );
    let _ = std::io::stdout().flush();
}
