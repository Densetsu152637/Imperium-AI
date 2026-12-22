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
}

impl CapSource for Source {
    fn plan(&self, class: CapClass, scope: &CapScope) -> Option<Plan> {
        assert_eq!(class, CapClass::Command);
        Some(Plan {
            limits: Arc::clone(&self.limits),
            caps: *self.caps.lock().unwrap_or_else(PoisonError::into_inner),
            warn: *self.warn.lock().unwrap_or_else(PoisonError::into_inner),
            session: scope
                .session
                .as_ref()
                .and(*self.session.lock().unwrap_or_else(PoisonError::into_inner)),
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

    /// What the caps did, without the `near_limit` notices (a cap crossed in steps may pass
    /// 80% on the way, or not, depending on when the watcher looked).
    fn notices(&self) -> Vec<LimitNotice> {
        self.all_notices()
            .into_iter()
            .filter(|notice| notice.action != "near_limit")
            .collect()
    }

    fn all_notices(&self) -> Vec<LimitNotice> {
        self.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_session(&self, caps: Option<Caps>) {
        *self.session.lock().unwrap_or_else(PoisonError::into_inner) = caps;
    }

    fn set_warn(&self, warn: bool) {
        *self.warn.lock().unwrap_or_else(PoisonError::into_inner) = warn;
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
    source.set_session(Some(memory_caps(320 * MIB)));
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

/// A command at 80% of its memory cap, still under it, gives one `near_limit` notice and is not
/// stopped.
#[tokio::test]
async fn a_command_near_its_memory_cap_gives_a_near_limit_notice() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(memory_caps(256 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-near");

    let result = run(&workspace, &probe("alloc 32 224 --pause-ms 1 --hold 3")).await;

    assert!(!result.starts_with("stopped:"), "{result}");
    let near: Vec<_> = source
        .all_notices()
        .into_iter()
        .filter(|notice| notice.action == "near_limit")
        .collect();
    assert_eq!(near.len(), 1, "{near:?}");
    assert_eq!(near[0].limit, "memory");
    assert_eq!(near[0].value, 256 * MIB);
    assert_eq!(near[0].setting, "limits.commands.memory_mb");
    assert!(source.notices().is_empty(), "{:?}", source.notices());
}

/// Warn mode enforces nothing, the session's aggregate included: two commands whose sum passes
/// the session's cap both keep running, and a `warned` notice names the session's cap.
#[tokio::test]
async fn in_warn_mode_the_session_aggregate_only_warns() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    if !source.limits.not_enforced_groups().is_empty() || cfg!(target_os = "macos") {
        // No session aggregate to lift here.
        return;
    }
    source.set(memory_caps(256 * MIB));
    source.set_session(Some(memory_caps(320 * MIB)));
    source.set_warn(true);
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-warn");

    let first = workspace
        .processes()
        .start(&workspace, &probe("alloc 32 192 --hold 60"))
        .expect("started");
    let second = workspace
        .processes()
        .start(&workspace, &probe("alloc 32 192 --hold 60"))
        .expect("started");
    assert_eq!(
        source.limits.group_caps(&format!(
            "session:{}",
            imperium_tools::cap_group_key("s-warn")
        )),
        Some(Caps::default()),
        "warn mode leaves the session's aggregate without an enforced cap"
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let warned = loop {
        let found = source
            .notices()
            .into_iter()
            .find(|notice| notice.limit == "session_memory");
        if let Some(found) = found {
            break found;
        }
        assert!(Instant::now() < deadline, "no session warning");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(warned.action, "warned", "{warned:?}");
    assert_eq!(warned.setting, "limits.session.memory_mb");
    assert!(
        source
            .notices()
            .iter()
            .all(|notice| notice.action == "warned"),
        "{:?}",
        source.notices()
    );
    assert_eq!(workspace.processes().running(), 2, "both survive");

    // Leaving warn mode restores the aggregate at once.
    source.set_warn(false);
    imperium_tools::cap_groups_changed(false, memory_caps(320 * MIB));
    assert_eq!(
        source.limits.group_caps(&format!(
            "session:{}",
            imperium_tools::cap_group_key("s-warn")
        )),
        Some(memory_caps(320 * MIB))
    );
    workspace.processes().stop_all();
    let _ = (first, second);
    source.set_warn(false);
}

/// A foreground command that runs past its timeout is stopped with everything it started: a
/// process it left in the background never gets to write its file.
#[cfg(unix)]
#[tokio::test]
async fn a_foreground_timeout_stops_the_whole_tree() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(memory_caps(512 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-timeout");
    let marker = dir.path().join("late");

    let call = serde_json::json!({
        "command": format!("(sleep 3; echo late > '{}') & sleep 60", marker.display()),
        "timeout_s": 1,
    })
    .to_string();
    let result = Invocation::parse("run_command", &call)
        .unwrap()
        .execute(&workspace)
        .await;
    assert!(
        result
            .as_ref()
            .is_err_and(|error| error.to_string().contains("timed out")),
        "{result:?}"
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(
        !marker.exists(),
        "a process of the timed-out command lived on"
    );
}

/// Linux: Landlock is required where the CI says so, else its tests may skip.
#[cfg(target_os = "linux")]
fn landlock_required() -> bool {
    std::env::var("IMPERIUM_REQUIRE_LANDLOCK").as_deref() == Ok("1")
}

/// The Landlock tier in a cap unit: the launcher joins the unit and then confines the command,
/// so a write outside the workspace fails while the command is still capped (it runs in its
/// unit's cgroup).
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_landlock_command_in_a_unit_is_confined_and_capped() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(memory_caps(256 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-landlock")
        .with_sandbox(imperium_tools::Sandbox::OsLandlock { network: true });
    let escaped = outside.path().join("escaped");

    let call = serde_json::json!({
        "command": format!(
            "echo in > inside; echo out > '{}'; echo rc=$?; cat /proc/self/cgroup",
            escaped.display()
        ),
    })
    .to_string();
    let result = Invocation::parse("run_command", &call)
        .unwrap()
        .execute(&workspace)
        .await;
    let result = match result {
        Ok(result) => result,
        // A host with the user's session sockets on it, whose kernel's Landlock cannot keep a
        // command from them, refuses the command before it runs: the fail-closed outcome.
        Err(error) if error.to_string().contains("session sockets") => {
            assert!(!dir.path().join("inside").exists(), "{error}");
            eprintln!("refused, as it must be on this kernel: {error}");
            return;
        }
        Err(error) => {
            assert!(!landlock_required(), "Landlock is required here: {error}");
            eprintln!("skipped: {error}");
            return;
        }
    };
    assert!(dir.path().join("inside").exists(), "{result}");
    assert!(
        !escaped.exists(),
        "the write outside the workspace went through: {result}"
    );
    assert!(!result.contains("rc=0"), "{result}");
    assert!(result.contains("/u-command-"), "not in its unit: {result}");
}

/// L9: an OS-tier (bubblewrap) command cannot write its own unit's cgroup files, which the
/// sandbox mounts read-only.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_os_tier_command_cannot_write_its_units_cgroup_files() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(memory_caps(256 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let workspace =
        workspace(&dir, "s-l9").with_sandbox(imperium_tools::Sandbox::Os { network: true });

    let result = run(
        &workspace,
        "p=$(sed -n 's/^0:://p' /proc/self/cgroup); echo \"in $p\"; \
         for f in memory.max pids.max cgroup.procs; do \
         (echo max > \"/sys/fs/cgroup$p/$f\") 2>/dev/null && echo \"WROTE $f\"; done; true",
    )
    .await;
    if result.contains("bwrap")
        && std::env::var("IMPERIUM_REQUIRE_OS_SANDBOX").as_deref() != Ok("1")
    {
        eprintln!("skipped: {result}");
        return;
    }
    assert!(result.contains("/u-command-"), "not in its unit: {result}");
    assert!(!result.contains("WROTE"), "{result}");
}

/// Linux: whether `docker` runs here; with `IMPERIUM_REQUIRE_DOCKER=1` (the CI's Linux limits
/// job) it must.
#[cfg(target_os = "linux")]
fn docker() -> bool {
    let ok = std::process::Command::new("docker")
        .args(["pull", "-q", IMAGE])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    assert!(
        ok || std::env::var("IMPERIUM_REQUIRE_DOCKER").as_deref() != Ok("1"),
        "IMPERIUM_REQUIRE_DOCKER=1 but docker cannot pull {IMAGE}"
    );
    ok
}

#[cfg(target_os = "linux")]
const IMAGE: &str = "busybox:1.36";

#[cfg(target_os = "linux")]
fn container_workspace(dir: &tempfile::TempDir, session: &str) -> Workspace {
    workspace(dir, session).with_sandbox(imperium_tools::Sandbox::Container {
        runtime: "docker".into(),
        image: IMAGE.into(),
        network: false,
    })
}

/// Containers of this image still running.
#[cfg(target_os = "linux")]
fn running_containers() -> usize {
    let output = std::process::Command::new("docker")
        .args(["ps", "-q", "--filter", &format!("ancestor={IMAGE}")])
        .output()
        .expect("docker ps");
    String::from_utf8_lossy(&output.stdout).lines().count()
}

/// The container tier gets the command caps as its own `--memory` and `--pids-limit`.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_container_command_gets_the_caps_as_its_own_flags() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    if !docker() {
        return;
    }
    source.set(Caps {
        memory_bytes: Some(256 * MIB),
        tasks: Some(128),
        ..Caps::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let workspace = container_workspace(&dir, "s-flags");

    let result = run(
        &workspace,
        "cat /sys/fs/cgroup/memory.max /sys/fs/cgroup/pids.max",
    )
    .await;

    assert!(result.contains(&(256 * MIB).to_string()), "{result}");
    assert!(result.contains("128"), "{result}");
}

/// S6: a running container counts against its session at its cap. A second whose cap does not
/// fit is refused with the reason, the session's own cap is lowered while the first runs, and
/// both come back once it is gone.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn containers_are_admitted_against_the_session_and_lower_its_cap() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    if !docker() {
        return;
    }
    source.set(memory_caps(256 * MIB));
    source.set_session(Some(memory_caps(400 * MIB)));
    let dir = tempfile::tempdir().unwrap();
    let workspace = container_workspace(&dir, "s-admit");

    let first = workspace
        .processes()
        .start(&workspace, "sleep 60")
        .expect("the first container fits");
    assert_eq!(
        source.limits.group_caps(&format!(
            "session:{}",
            imperium_tools::cap_group_key("s-admit")
        )),
        Some(memory_caps(144 * MIB)),
        "the session's units have what the container does not hold"
    );
    let call = serde_json::json!({ "command": "true" }).to_string();
    let refused = Invocation::parse("run_command", &call)
        .unwrap()
        .execute(&workspace)
        .await
        .expect_err("a second container does not fit");
    assert!(
        refused.to_string().starts_with("refused_start"),
        "{refused}"
    );
    let notices = source.notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].action, "refused_start");
    assert_eq!(notices[0].limit, "session_memory");

    workspace.processes().stop(&first).await.expect("stopped");
    let deadline = Instant::now() + Duration::from_secs(30);
    let key = format!("session:{}", imperium_tools::cap_group_key("s-admit"));
    while source.limits.group_caps(&key) != Some(memory_caps(400 * MIB)) {
        assert!(
            Instant::now() < deadline,
            "the reservation was never given back"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(running_containers(), 0, "the stopped container is gone");
    source.set_session(None);
}

/// A container command that times out is removed by its ID, not left running.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_timed_out_container_is_removed() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    if !docker() {
        return;
    }
    source.set(memory_caps(256 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let workspace = container_workspace(&dir, "s-container-timeout");

    let call = serde_json::json!({ "command": "sleep 60", "timeout_s": 3 }).to_string();
    let result = Invocation::parse("run_command", &call)
        .unwrap()
        .execute(&workspace)
        .await;
    assert!(result.is_err(), "{result:?}");
    let deadline = Instant::now() + Duration::from_secs(30);
    while running_containers() > 0 {
        assert!(
            Instant::now() < deadline,
            "the container outlived its command"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// A session loaded again right after its old workspace went away gets a group of its own: the
/// old owner's removal (on Linux an asynchronous `cgroup.kill` and `rmdir`) cannot reach the new
/// one's commands.
#[tokio::test]
async fn a_resumed_session_keeps_its_group_when_the_old_one_is_removed() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(memory_caps(256 * MIB));
    source.set_session(Some(memory_caps(512 * MIB)));
    let dir = tempfile::tempdir().unwrap();
    let old = workspace(&dir, "s-resume");
    let ran = run(&old, &probe("sleep 0")).await;
    assert!(ran.starts_with("exit code 0"), "{ran}");
    let old_key = imperium_tools::cap_group_key("s-resume");
    // The old workspace goes, and the session is loaded again at once.
    drop(old);
    let new = workspace(&dir, "s-resume");
    let id = new
        .processes()
        .start(&new, &probe("sleep 5"))
        .expect("started");
    let new_key = imperium_tools::cap_group_key("s-resume");
    assert_ne!(old_key, new_key);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        new.processes().running(),
        1,
        "the old removal reached the new group"
    );
    if source.limits.not_enforced_groups().is_empty() && !cfg!(target_os = "macos") {
        assert_eq!(
            source.limits.group_caps(&format!("session:{new_key}")),
            Some(memory_caps(512 * MIB))
        );
        assert!(
            source.limits.session_memory(&new_key).is_some(),
            "the new group's cgroup or job is there"
        );
    }
    new.processes().stop(&id).await.expect("stopped");
    source.set_session(None);
}

/// A quick command that leaves nothing running is not reported as leaving processes behind
/// (the pilot saw "1 process(es) it started are still running: ?" after `git status`: the job's
/// count of active processes still held the main process a moment after it exited).
#[tokio::test]
async fn a_quick_command_that_leaves_nothing_running_reports_no_leftovers() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    source.set(memory_caps(512 * MIB));
    let dir = tempfile::tempdir().unwrap();
    let workspace = workspace(&dir, "s-quick");
    for _ in 0..40 {
        let result = run(&workspace, "git --version").await;
        assert!(result.starts_with("exit code 0"), "{result}");
        assert!(!result.contains("still running"), "{result}");
    }
}
