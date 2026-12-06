//! Commands run in cap units: `run_command` (foreground and background) through the tools
//! crate, with the bounded probes of this crate as the workload. Every probe has a hard ceiling
//! of its own, so a cap that fails to hold fails the test rather than exhausting the runner.
//!
//! Like `caps.rs`, the Linux tests need a delegated subtree named by `IMPERIUM_TEST_CGROUP`
//! (CI's `limits` job makes one) and are skipped without it, unless `IMPERIUM_REQUIRE_CGROUP=1`.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use imperium_limits::{Caps, Config, Limits};
use imperium_tools::{CapClass, CapScope, CapSource, Invocation, LimitNotice, Plan, Workspace};

const PROBE: &str = env!("CARGO_BIN_EXE_limit_probe");
const MIB: u64 = 1 << 20;

/// One probe at a time: they are sized against the runner, not against each other.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A stand-in for the daemon: the caps are whatever the test set.
struct Source {
    limits: Arc<Limits>,
    caps: Mutex<Caps>,
    session: Mutex<Option<Caps>>,
    warn: Mutex<bool>,
    notices: Mutex<Vec<LimitNotice>>,
    known_sessions: Mutex<Vec<String>>,
}

impl CapSource for Source {
    fn plan(&self, class: CapClass, scope: &CapScope) -> Option<Plan> {
        assert_eq!(class, CapClass::Command);
        if let (Some(session), Some(caps)) = (
            &scope.session,
            *self.session.lock().unwrap_or_else(PoisonError::into_inner),
        ) {
            let mut known = self
                .known_sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !known.contains(session) {
                self.limits.set_session(session, caps).expect("the session");
                known.push(session.clone());
            }
        }
        Some(Plan {
            limits: Arc::clone(&self.limits),
            caps: *self.caps.lock().unwrap_or_else(PoisonError::into_inner),
            warn: *self.warn.lock().unwrap_or_else(PoisonError::into_inner),
            session_memory_bytes: None,
        })
    }

    fn notice(&self, notice: LimitNotice) {
        self.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(notice);
    }
}

#[cfg(target_os = "linux")]
fn launcher() -> imperium_limits::Launcher {
    imperium_limits::Launcher {
        program: PROBE.into(),
        args: vec!["launch".into()],
    }
}

/// The host's units, as the daemon would make them. `None` when a Linux test has no delegated
/// subtree and may skip.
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
        let root =
            imperium_limits::cgroup::prepare_child(std::path::Path::new(&parent), "commands")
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

/// The one installed source (the tools crate keeps one per process), or `None` to skip.
fn source() -> Option<&'static Arc<Source>> {
    static SOURCE: OnceLock<Option<Arc<Source>>> = OnceLock::new();
    SOURCE
        .get_or_init(|| {
            let limits = make_limits()?;
            let source = Arc::new(Source {
                limits: Arc::new(limits),
                caps: Mutex::default(),
                session: Mutex::default(),
                warn: Mutex::default(),
                notices: Mutex::default(),
                known_sessions: Mutex::default(),
            });
            imperium_tools::install_cap_source(Arc::clone(&source) as Arc<dyn CapSource>);
            Some(source)
        })
        .as_ref()
}

impl Source {
    fn set(&self, caps: Caps) {
        *self.caps.lock().unwrap_or_else(PoisonError::into_inner) = caps;
        *self.session.lock().unwrap_or_else(PoisonError::into_inner) = None;
        *self.warn.lock().unwrap_or_else(PoisonError::into_inner) = false;
        self.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    fn notices(&self) -> Vec<LimitNotice> {
        self.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn probe(args: &str) -> String {
    // A path with spaces needs quotes; cmd keeps them when they are the only two in the line.
    if PROBE.contains(' ') {
        format!("\"{PROBE}\" {args}")
    } else {
        format!("{PROBE} {args}")
    }
}

async fn run(workspace: &Workspace, command: &str) -> String {
    let call = serde_json::json!({ "command": command, "timeout_s": 120 }).to_string();
    Invocation::parse("run_command", &call)
        .expect("a valid call")
        .execute(workspace)
        .await
        .expect("the command ran")
}

fn workspace(dir: &tempfile::TempDir, session: &str) -> Workspace {
    Workspace::new(dir.path())
        .unwrap()
        .with_cap_scope(Some(session.to_owned()), None)
}

fn memory_caps(cap: u64) -> Caps {
    Caps {
        memory_bytes: Some(cap),
        ..Caps::default()
    }
}

/// An allocation bomb under a command cap is stopped, and the agent is told which cap, its
/// value and which setting raises it. The interface gets the same.
#[tokio::test]
async fn a_foreground_command_past_its_memory_cap_is_stopped_and_the_agent_is_told() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(memory_caps(256 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-mem");

    let result = run(&workspace, &probe("alloc 64 1024 --pause-ms 50")).await;

    assert!(
        result.starts_with("stopped: memory limit 256 MiB reached"),
        "{result}"
    );
    assert!(result.contains("limits.commands.memory_mb"), "{result}");
    assert!(result.contains("cannot be raised from here"), "{result}");
    assert!(result.contains("do not retry"), "{result}");
    assert!(
        !result.contains("CEILING"),
        "the probe reached its own ceiling: {result}"
    );
    let notices = source.notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].action, "stopped");
    assert_eq!(notices[0].limit, "memory");
    assert_eq!(notices[0].class, "command");
    assert_eq!(notices[0].value, 256 * MIB);
    assert_eq!(notices[0].setting, "limits.commands.memory_mb");
    assert_eq!(notices[0].session_id.as_deref(), Some("s-mem"));
}

/// A fork bomb under a command cap is stopped at the process (or task) cap.
#[tokio::test]
async fn a_fork_bomb_in_a_command_is_stopped_at_its_cap() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    let (caps, ceiling, word) = if cfg!(target_os = "linux") {
        (
            Caps {
                tasks: Some(256),
                ..Caps::default()
            },
            "1024",
            "task limit 256",
        )
    } else {
        (
            Caps {
                processes: Some(32),
                ..Caps::default()
            },
            "128",
            "process limit 32",
        )
    };
    source.set(caps);
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-fork");

    let result = run(&workspace, &probe(&format!("fork {ceiling}"))).await;

    assert!(
        result.starts_with(&format!("stopped: {word} reached")),
        "{result}"
    );
    assert!(result.contains("limits.commands.processes"), "{result}");
    assert!(!result.contains("CEILING"), "{result}");
    let notices = source.notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].setting, "limits.commands.processes");
}

/// A command that stays under its cap is not touched, and nothing is reported.
#[tokio::test]
async fn a_command_under_its_caps_runs_as_before() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(memory_caps(512 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-ok");

    let result = run(&workspace, &probe("alloc 16 64 --pause-ms 1 --hold 0")).await;

    assert!(!result.starts_with("stopped:"), "{result}");
    assert!(source.notices().is_empty(), "{:?}", source.notices());
}

/// A background command stopped at its cap says so in its completion notice, which names the
/// cap and the setting like the foreground result does.
#[tokio::test]
async fn a_background_command_stopped_at_its_cap_gives_its_completion_notice() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(memory_caps(256 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-bg");

    let id = workspace
        .processes()
        .start(&workspace, &probe("alloc 64 1024 --pause-ms 50"))
        .expect("started");
    let deadline = Instant::now() + Duration::from_secs(60);
    let finished = loop {
        let mut finished = workspace.processes().take_finished(None, true);
        if let Some(found) = finished.pop() {
            break found;
        }
        assert!(Instant::now() < deadline, "no completion notice");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    assert_eq!(finished.id, id);
    let notice = finished.notice();
    assert!(
        notice.contains("ended: memory limit 256 MiB reached"),
        "{notice}"
    );
    assert!(notice.contains("limits.commands.memory_mb"), "{notice}");
    assert_eq!(workspace.processes().running(), 0);
    let notices = source.notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].action, "stopped");
}

/// Stopping a background command stops everything it started, and a command that left
/// processes behind keeps counting until they are gone.
#[tokio::test]
async fn stopping_a_background_command_ends_its_whole_tree() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(Caps {
        memory_bytes: Some(512 * MIB),
        processes: Some(64),
        tasks: Some(512),
        ..Caps::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-stop");

    let id = workspace
        .processes()
        .start(&workspace, &probe("sleep 60"))
        .expect("started");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(workspace.processes().running(), 1);
    let stopped = workspace.processes().stop(&id).await.expect("stopped");
    assert!(stopped.contains("stopped"), "{stopped}");
    let deadline = Instant::now() + Duration::from_secs(20);
    while workspace.processes().running() > 0 {
        assert!(Instant::now() < deadline, "the unit never emptied");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Two commands of one session whose sum passes the session's cap: the larger is stopped with a
/// `session memory` notice. Skipped where the host cannot enforce a session cap.
#[tokio::test]
async fn the_session_aggregate_stops_the_larger_command() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    if !source.limits.not_enforced_groups().is_empty() || cfg!(target_os = "macos") {
        return;
    }
    // Each command may take 256 MiB; the session only 320 MiB.
    source.set(memory_caps(256 * MIB));
    *source
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(memory_caps(320 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-aggregate");

    let first = workspace
        .processes()
        .start(&workspace, &probe("alloc 32 192 --hold 60"))
        .expect("started");
    let second = workspace
        .processes()
        .start(&workspace, &probe("alloc 32 192 --hold 60"))
        .expect("started");
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut notices;
    loop {
        notices = source.notices();
        if !notices.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "the session cap never acted");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(notices[0].limit, "session_memory", "{notices:?}");
    assert_eq!(notices[0].setting, "limits.session.memory_mb");
    workspace.processes().stop_all();
    let _ = (first, second);
}
