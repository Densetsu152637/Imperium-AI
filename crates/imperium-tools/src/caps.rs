//! Resource caps on the commands the tools start.
//!
//! A command (a foreground or background `run_command`, a scheduled or auto-fix command, an
//! environment runtime's client) starts inside a cap unit from `imperium-limits`: a memory cap, a
//! process cap and an optional CPU cap for the whole process tree, enforced by the OS where it
//! can and by a poll where it cannot. The daemon decides the caps and tells the interface; this
//! module only asks it (a [`CapSource`], installed at start), keeps each session's aggregate in
//! step with the mode and its containers, and reports what a cap did.
//!
//! Without a source (a library user, a test) commands start as they always did, with no unit.
//! With `limits.mode = "off"` the source has no plan either. In `warn` mode nothing is enforced
//! anywhere: the unit is made with no cap (so the tree is still stopped as one), the session's
//! aggregate has none either, a container gets no flags, and a crossing is only reported.
//!
//! A container's memory is the container runtime's, not the unit's: its caps become `run`
//! flags, it is counted against its session at its cap while it runs (admission against the
//! session's units and its other containers, and the session's own cap lowered by as much), and
//! it is removed by the ID in its `--cidfile` whenever its client did not end on its own.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

pub(crate) use crate::sandbox_landlock::Confinement;
use imperium_limits::{Caps, Class, Ending, Limit, Limits, Unit, UnitHandle, UnitSpec};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

use crate::ToolError;

/// How long a command's output is read after its main process ended: processes it started may
/// still hold the pipes.
const DRAIN: Duration = Duration::from_secs(2);
/// Longest label a notice carries, in characters.
const LABEL_CHARS: usize = 200;
/// How long a unit's count of leftover processes may lag the processes that are really there.
const SETTLE: Duration = Duration::from_millis(500);
const SETTLE_POLL: Duration = Duration::from_millis(10);
/// How often a unit's use is compared with its caps (`near_limit`, and `warned` in warn mode).
const WATCH_POLL: Duration = Duration::from_millis(500);
/// How often a container whose caps are not enforced is polled with `stats`.
const STATS_POLL: Duration = Duration::from_secs(10);
/// Longest wait for a stopped unit's main process to end.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// Longest wait for a container runtime's `info`.
const INFO_WAIT: Duration = Duration::from_secs(10);
/// The share of a cap, in percent, at which `near_limit` is reported.
const NEAR_PERCENT: u64 = 80;
const MIB: u64 = 1 << 20;

/// What a command's caps count against: its session's aggregate and its environment's own
/// command cap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapScope {
    pub session: Option<String>,
    pub environment: Option<String>,
    /// The MCP server a unit of the `mcp` class runs, by name: a server's own caps are the
    /// user's setting for that name.
    pub server: Option<String>,
}

tokio::task_local! {
    /// The scope of the remote-runtime calls made inside it ([`with_scope`]): a
    /// [`crate::Runner`] has no workspace to ask.
    static SCOPE: CapScope;
}

/// Runs `future` with `scope` as the cap scope of the runtime clients it starts.
pub(crate) async fn with_scope<F: std::future::Future>(scope: CapScope, future: F) -> F::Output {
    SCOPE.scope(scope, future).await
}

/// [`with_scope`] for code that does not wait: runs `work` with `scope` as the cap scope of the
/// runtime clients it starts (a background command's client is started this way).
pub(crate) fn with_scope_sync<R>(scope: CapScope, work: impl FnOnce() -> R) -> R {
    SCOPE.sync_scope(scope, work)
}

/// The scope [`with_scope`] set, or none.
pub(crate) fn current_scope() -> CapScope {
    SCOPE.try_with(Clone::clone).unwrap_or_default()
}

/// The class of unit a command runs as.
pub type CapClass = Class;

/// What the daemon decided for one unit.
#[derive(Clone)]
pub struct Plan {
    /// The daemon's units.
    pub limits: Arc<Limits>,
    /// The unit's caps.
    pub caps: Caps,
    /// `warn` mode: nothing is enforced, a crossing is reported.
    pub warn: bool,
    /// The caps of the unit's session aggregate, when the scope names a session. Applied here,
    /// lifted in `warn` mode, and lowered by what the session's containers hold.
    pub session: Option<Caps>,
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("caps", &self.caps)
            .field("warn", &self.warn)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

/// One thing a cap did, for the interface (`resource.limited`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitNotice {
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub class: &'static str,
    pub unit: String,
    pub limit: &'static str,
    pub value: u64,
    pub peak: u64,
    /// `stopped`, `refused_start`, `near_limit` or `warned`.
    pub action: &'static str,
    pub setting: String,
    pub message: String,
}

/// Where the daemon's decisions come from.
pub trait CapSource: Send + Sync {
    /// The caps for a unit of `class`; `None` is no unit (`limits.mode = "off"`).
    fn plan(&self, class: CapClass, scope: &CapScope) -> Option<Plan>;
    /// Reports what a cap did.
    fn notice(&self, notice: LimitNotice);
}

static SOURCE: OnceLock<Arc<dyn CapSource>> = OnceLock::new();

/// Installs the daemon's source. Only the first call counts. Called on the daemon's runtime,
/// which then supervises the units of the helper processes that wait on threads of their own.
pub fn install(source: Arc<dyn CapSource>) {
    crate::internal::remember_runtime();
    let _ = SOURCE.set(source);
}

/// Whether the daemon has installed its source.
pub(crate) fn has_source() -> bool {
    SOURCE.get().is_some()
}

fn source() -> Option<&'static Arc<dyn CapSource>> {
    SOURCE.get()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A session's aggregate as this module keeps it.
struct Group {
    limits: Arc<Limits>,
    /// The name of its job or cgroup in `limits`: the session's id and its owner's claim
    /// ([`SessionClaim`]), so a session loaded again gets a group of its own, which nothing done
    /// to the old one (an asynchronous kill and removal) can reach.
    key: String,
    /// Keys of earlier owners' groups, removed when the session's current owner goes away (or
    /// at once when their own owner does).
    retired: Vec<String>,
    /// The caps the settings give it.
    caps: Caps,
    warn: bool,
    /// What the session's job or cgroup carries now (`None`: not set yet, or it failed).
    applied: Option<Caps>,
    /// Memory the session's running containers hold (their caps).
    reserved: u64,
    /// A warn-mode crossing of the session's memory cap was reported.
    warned: bool,
}

impl Group {
    /// The caps the session's job or cgroup should carry: none in `warn` mode, and the memory
    /// its containers hold taken off its memory cap (their memory is not in it).
    fn wanted(&self) -> Caps {
        if self.warn {
            return Caps::default();
        }
        let mut caps = self.caps;
        caps.memory_bytes = caps
            .memory_bytes
            .map(|bytes| bytes.saturating_sub(self.reserved).max(MIB));
        caps
    }

    /// Applies [`Group::wanted`] when it changed. A failure leaves it to the next command.
    fn sync(&mut self) {
        let wanted = self.wanted();
        if self.applied == Some(wanted) {
            return;
        }
        self.applied = self
            .limits
            .set_session(&self.key, wanted)
            .ok()
            .map(|()| wanted);
    }
}

/// The sessions whose aggregates commands have used.
fn groups() -> &'static Mutex<HashMap<String, Group>> {
    static GROUPS: OnceLock<Mutex<HashMap<String, Group>>> = OnceLock::new();
    GROUPS.get_or_init(Mutex::default)
}

/// The name `session`'s group has in the units' host: the session's id and its current owner's
/// claim, or the bare id when no owner has claimed it (a scheduled command has no session at
/// all; a library user may have no owner).
pub fn group_key(session: &str) -> String {
    match lock(claims()).get(session) {
        Some(token) => format!("{session}-{token}"),
        None => session.to_owned(),
    }
}

/// Brings `session`'s aggregate in line with `plan` (its caps and the mode) before a unit of it
/// starts, and returns the name its group has in the units' host.
fn enter(plan: &Plan, session: &str) -> String {
    // Lock order: claims, then groups (released before groups is taken here).
    let key = group_key(session);
    let mut table = lock(groups());
    let group = table.entry(session.to_owned()).or_insert_with(|| Group {
        limits: Arc::clone(&plan.limits),
        key: key.clone(),
        retired: Vec::new(),
        caps: Caps::default(),
        warn: plan.warn,
        applied: None,
        reserved: 0,
        warned: false,
    });
    if !Arc::ptr_eq(&group.limits, &plan.limits) {
        group.limits = Arc::clone(&plan.limits);
        group.applied = None;
    }
    if group.key != key {
        // Loaded again: a group of its own; the old one goes with its owner.
        let old = std::mem::replace(&mut group.key, key.clone());
        group.retired.push(old);
        group.applied = None;
        group.warned = false;
    }
    group.caps = plan.session.unwrap_or_default();
    group.warn = plan.warn;
    group.sync();
    key
}

/// `limits.mode` or the session caps changed while the daemon ran: every session's aggregate
/// is set again at once (lifted in `warn` mode, restored when it ends), not only at its next
/// command.
pub fn groups_changed(warn: bool, session: Caps) {
    let mut table = lock(groups());
    for group in table.values_mut() {
        group.warn = warn;
        group.caps = session;
        if !warn {
            group.warned = false;
        }
        group.sync();
    }
}

/// Which owner (a session's background-process table) holds each session's aggregate. A
/// session that is unloaded and loaded again gets a new table, which claims the aggregate anew:
/// the old table going away later must not tear down the group the new one uses.
fn claims() -> &'static Mutex<HashMap<String, u64>> {
    static CLAIMS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    CLAIMS.get_or_init(Mutex::default)
}

/// One owner's hold on a session's aggregate. Dropping it ends the session's aggregate (its
/// job or cgroup is removed, and what is left in it stopped), unless a newer owner has claimed
/// the session since.
#[derive(Debug)]
pub(crate) struct SessionClaim {
    session: String,
    token: u64,
}

impl SessionClaim {
    /// Claims `session`'s aggregate for a new owner, superseding any earlier claim.
    pub(crate) fn new(session: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        lock(claims()).insert(session.to_owned(), token);
        Self {
            session: session.to_owned(),
            token,
        }
    }

    pub(crate) fn session(&self) -> &str {
        &self.session
    }
}

impl Drop for SessionClaim {
    fn drop(&mut self) {
        // Held throughout, so no new claim (and no new group key) can come between the check
        // and the removal. Lock order: claims, then groups.
        let mut claims = lock(claims());
        let current = claims.get(&self.session) == Some(&self.token);
        let mine = format!("{}-{}", self.session, self.token);
        let mut groups = lock(groups());
        if current {
            claims.remove(&self.session);
            if let Some(group) = groups.remove(&self.session) {
                group.limits.remove_session(&group.key);
                for old in &group.retired {
                    group.limits.remove_session(old);
                }
            }
        } else if let Some(group) = groups.get_mut(&self.session)
            && let Some(at) = group.retired.iter().position(|old| *old == mine)
        {
            // A newer owner holds the session: only this owner's own old group goes.
            group.retired.remove(at);
            group.limits.remove_session(&mine);
        }
    }
}

/// A running container's share of its session's memory, released when it is dropped.
#[derive(Debug)]
pub(crate) struct Reservation {
    session: String,
    bytes: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut table = lock(groups());
        if let Some(group) = table.get_mut(&self.session) {
            group.reserved = group.reserved.saturating_sub(self.bytes);
            group.sync();
        }
    }
}

/// One container run: its `run` flags (the caps, unless they are not enforced, and the
/// `--cidfile`) and what removes it afterwards.
#[derive(Debug)]
pub(crate) struct ContainerRun {
    pub(crate) flags: Vec<String>,
    /// The runtime cannot enforce the caps (a rootless runtime without a delegated cgroup): the
    /// flags were dropped and the container is polled instead.
    pub(crate) unenforced: bool,
    pub(crate) guard: ContainerGuard,
}

/// Removes a container by the ID its run wrote, unless its client ended on its own (`--rm` then
/// removed it), and only then gives back its session's memory. Dropping it does both, in the
/// background.
#[derive(Debug)]
pub(crate) struct ContainerGuard {
    runtime: String,
    cidfile: PathBuf,
    /// Its client did not end on its own (a timeout, a cap, a stop): remove the container.
    remove: bool,
    reservation: Option<Reservation>,
    poll: Option<tokio::task::JoinHandle<()>>,
}

impl ContainerGuard {
    /// The file its run writes the container's ID to.
    pub(crate) fn cidfile(&self) -> &std::path::Path {
        &self.cidfile
    }

    /// The client exited 0: `--rm` removed the container.
    pub(crate) fn ended_on_its_own(&mut self) {
        self.remove = false;
    }

    /// The container's ID, once its run has written it.
    fn id(cidfile: &std::path::Path) -> Option<String> {
        let id = std::fs::read_to_string(cidfile).ok()?;
        let id = id.trim();
        (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())).then(|| id.to_owned())
    }
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        if let Some(poll) = self.poll.take() {
            poll.abort();
        }
        let runtime = std::mem::take(&mut self.runtime);
        let cidfile = std::mem::take(&mut self.cidfile);
        let remove = self.remove;
        let reservation = self.reservation.take();
        let clean = move || {
            if remove && let Some(id) = Self::id(&cidfile) {
                quietly(&runtime, &["rm", "-f", &id]);
            }
            let _ = std::fs::remove_file(&cidfile);
            // Held until the container is gone.
            drop(reservation);
        };
        // Without a thread nothing is removed, and the memory is given back now.
        if let Ok(handle) = std::thread::Builder::new()
            .name("imperium-container-rm".into())
            .spawn(clean)
        {
            let mut pending = lock(pending_removals());
            pending.retain(|handle| !handle.is_finished());
            pending.push(handle);
        }
    }
}

/// Container removals still running in the background.
fn pending_removals() -> &'static Mutex<Vec<std::thread::JoinHandle<()>>> {
    static PENDING: OnceLock<Mutex<Vec<std::thread::JoinHandle<()>>>> = OnceLock::new();
    PENDING.get_or_init(Mutex::default)
}

/// Waits up to `bound` for the container removals still running (the daemon shutting down), and
/// then removes this daemon's container ID folder. Returns how many were still running.
pub fn flush_container_removals(bound: Duration) -> usize {
    let deadline = std::time::Instant::now() + bound;
    let mut pending = std::mem::take(&mut *lock(pending_removals()));
    while !pending.is_empty() && std::time::Instant::now() < deadline {
        pending.retain(|handle| !handle.is_finished());
        std::thread::sleep(Duration::from_millis(20));
    }
    pending.retain(|handle| !handle.is_finished());
    if pending.is_empty()
        && let Some(folder) = lock(&CID_FOLDER).take()
    {
        let _ = std::fs::remove_dir_all(folder);
    }
    pending.len()
}

/// Runs a short helper program and waits for it, ignoring its output.
pub(crate) fn quietly(program: &str, args: &[&str]) -> bool {
    std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// This daemon's folder for container ID files, once made.
static CID_FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// This daemon's folder for container ID files: a fresh one with a random name, private to the
/// user (0700 on Unix), under `$XDG_RUNTIME_DIR` or the temporary folder. A failure is not kept:
/// the next container run tries again.
fn cid_folder() -> Result<PathBuf, ToolError> {
    let mut folder = lock(&CID_FOLDER);
    if let Some(path) = folder.as_ref() {
        return Ok(path.clone());
    }
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    let made = tempfile::Builder::new()
        .prefix("imperium-cid-")
        .tempdir_in(&base)
        .map_err(|error| {
            ToolError::Io(format!(
                "cannot make the container ID folder in {}: {error}",
                base.display()
            ))
        })?
        .keep();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&made, std::fs::Permissions::from_mode(0o700)).map_err(
            |error| ToolError::Io(format!("cannot make {} private: {error}", made.display())),
        )?;
    }
    *folder = Some(made.clone());
    Ok(made)
}

/// A fresh `--cidfile` path in [`cid_folder`]: the runtime refuses one that exists.
fn cidfile() -> Result<PathBuf, ToolError> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(cid_folder()?.join(format!("run-{serial}.cid")))
}

/// Whether a container runtime's `info` (as JSON) says it enforces memory and process caps:
/// Docker's `MemoryLimit` and `PidsLimit`, Podman's delegated `cgroupControllers`. An answer it
/// does not give counts as yes.
fn info_enforces(info: &serde_json::Value) -> bool {
    let flag = |key: &str| info.get(key).and_then(serde_json::Value::as_bool);
    if let (Some(memory), Some(pids)) = (flag("MemoryLimit"), flag("PidsLimit")) {
        return memory && pids;
    }
    if let Some(controllers) = info
        .pointer("/host/cgroupControllers")
        .and_then(serde_json::Value::as_array)
    {
        let has = |name: &str| controllers.iter().any(|item| item.as_str() == Some(name));
        return has("memory") && has("pids");
    }
    true
}

/// Whether `runtime` enforces `--memory` and `--pids-limit` (a rootless one may not), asked once
/// per runtime. A runtime that does not answer in time is assumed to, and asked again next time.
fn runtime_enforces(runtime: &str) -> bool {
    static KNOWN: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Mutex::default);
    if let Some(&answer) = lock(known).get(runtime) {
        return answer;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let program = runtime.to_owned();
    let asked = std::thread::Builder::new()
        .name("imperium-runtime-info".into())
        .spawn(move || {
            let output = std::process::Command::new(&program)
                .args(["info", "--format", "{{json .}}"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output();
            let _ = tx.send(output);
        });
    if asked.is_err() {
        return true;
    }
    let answer = match rx.recv_timeout(INFO_WAIT) {
        Ok(Ok(output)) if output.status.success() => match serde_json::from_slice(&output.stdout) {
            Ok(info) => info_enforces(&info),
            Err(_) => true,
        },
        // It ran and failed (no daemon, say): the run fails on its own.
        Ok(_) => true,
        Err(_) => return true,
    };
    lock(known).insert(runtime.to_owned(), answer);
    answer
}

/// The container tier's run for a command in `scope` on `runtime`: its flags and its guard.
///
/// # Errors
/// `refused_start`: the container's cap does not fit in what its session has left (its units'
/// use and its other containers' caps).
pub(crate) fn container_run(
    runtime: &str,
    scope: &CapScope,
    owner: Option<&str>,
    label: &str,
) -> Result<ContainerRun, ToolError> {
    let cidfile = cidfile()?;
    let mut run = ContainerRun {
        flags: vec![format!("--cidfile={}", cidfile.display())],
        unenforced: false,
        guard: ContainerGuard {
            runtime: runtime.to_owned(),
            cidfile,
            remove: true,
            reservation: None,
            poll: None,
        },
    };
    let Some(source) = source() else {
        return Ok(run);
    };
    let Some(plan) = source.plan(Class::Command, scope) else {
        return Ok(run);
    };
    let report = Report {
        source,
        session: scope.session.clone(),
        agent: owner.map(str::to_owned),
        class: "command",
        label: clean_label(label),
    };
    if let Some(session) = &scope.session {
        enter(&plan, session);
    }
    let enforced = !plan.warn && runtime_enforces(runtime);
    if enforced {
        run.flags.extend(cap_flags(&plan.caps));
    } else {
        run.unenforced = !plan.warn;
        // Warn mode, or caps the runtime cannot hold: the container is polled instead.
        if let Some(cap) = plan.caps.memory_bytes {
            run.guard.poll = Some(tokio::spawn(poll_stats(
                runtime.to_owned(),
                run.guard.cidfile.clone(),
                cap,
                plan.warn,
                report.clone(),
            )));
        }
    }
    // Admission (enforced caps only: warn mode refuses nothing).
    let (Some(session), Some(bytes), true) = (&scope.session, plan.caps.memory_bytes, !plan.warn)
    else {
        return Ok(run);
    };
    let Some(allowed) = plan.session.and_then(|caps| caps.memory_bytes) else {
        return Ok(run);
    };
    let mut table = lock(groups());
    let Some(group) = table.get_mut(session) else {
        return Ok(run);
    };
    let used = group.limits.session_memory(&group.key).unwrap_or(0);
    let held = group.reserved;
    if used.saturating_add(held).saturating_add(bytes) > allowed {
        drop(table);
        let message = format!(
            "refused_start: the container's memory cap ({}) does not fit in what this session's \
             memory cap ({}) has left ({} used by its commands, {} held by its other \
             containers). The caps are the user's settings (limits.commands.memory_mb, \
             limits.session.memory_mb); they cannot be raised from here.",
            gib(bytes),
            gib(allowed),
            gib(used),
            gib(held)
        );
        report.notice(
            Limit::SessionMemory,
            allowed,
            used.saturating_add(held).saturating_add(bytes),
            "refused_start",
            message.clone(),
        );
        // Nothing ran: there is no container to remove.
        run.guard.remove = false;
        return Err(ToolError::Io(message));
    }
    group.reserved = held.saturating_add(bytes);
    // Its memory is not in the session's units: what they may use shrinks by as much.
    group.sync();
    drop(table);
    run.guard.reservation = Some(Reservation {
        session: session.clone(),
        bytes,
    });
    Ok(run)
}

/// The `run` flags for `caps`: `--memory` with no swap, `--pids-limit`, `--cpus`.
fn cap_flags(caps: &Caps) -> Vec<String> {
    let mut flags = Vec::new();
    if let Some(bytes) = caps.memory_bytes {
        // A swap limit equal to the memory limit means no swap.
        flags.push(format!("--memory={bytes}"));
        flags.push(format!("--memory-swap={bytes}"));
    }
    if let Some(tasks) = caps.tasks.or(caps.processes) {
        flags.push(format!("--pids-limit={tasks}"));
    }
    if let Some(percent) = caps.cpu_percent {
        // The percentage is of the whole machine; `--cpus` counts cores.
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        flags.push(format!(
            "--cpus={:.2}",
            cores as f64 * f64::from(percent) / 100.0
        ));
    }
    flags
}

/// Bytes from a `stats` memory figure (`12.5MiB`, `1.2GB`, `512kB`).
fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale: f64 = match unit.trim() {
        "B" | "" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((number * scale) as u64)
}

/// Polls a container whose caps are not enforced (`warn` mode, or a runtime that cannot) with
/// `stats` every 10 s: `near_limit` at 80% of its memory cap and, past it, `warned`.
async fn poll_stats(runtime: String, cidfile: PathBuf, cap: u64, warn: bool, report: Report) {
    let mut near = false;
    loop {
        tokio::time::sleep(STATS_POLL).await;
        let Some(id) = ContainerGuard::id(&cidfile) else {
            continue;
        };
        let output = tokio::time::timeout(
            STATS_POLL,
            Command::new(&runtime)
                .args(["stats", "--no-stream", "--format", "{{.MemUsage}}", &id])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await;
        let Ok(Ok(output)) = output else { continue };
        let text = String::from_utf8_lossy(&output.stdout);
        let Some(used) = text.split('/').next().and_then(parse_size) else {
            continue;
        };
        if used > cap {
            let why = if warn {
                "limits.mode is \"warn\""
            } else {
                "the container runtime does not enforce limits"
            };
            report.notice(
                Limit::Memory,
                cap,
                used,
                "warned",
                format!(
                    "{}; {why}, so nothing was stopped.",
                    what(Limit::Memory, cap, used)
                ),
            );
            return;
        }
        if !near && used.saturating_mul(100) >= cap.saturating_mul(NEAR_PERCENT) {
            near = true;
            report.notice(Limit::Memory, cap, used, "near_limit", near_text(cap, used));
        }
    }
}

/// The `near_limit` text.
fn near_text(cap: u64, used: u64) -> String {
    format!(
        "near its memory limit: {} of {} in use ({NEAR_PERCENT}% or more)",
        gib(used),
        gib(cap)
    )
}

/// Memory as `16 GiB` or `512 MiB`.
fn gib(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    if bytes >= GIB {
        if bytes.is_multiple_of(GIB) {
            format!("{} GiB", bytes / GIB)
        } else {
            format!("{:.1} GiB", bytes as f64 / GIB as f64)
        }
    } else {
        format!("{} MiB", bytes.div_ceil(MIB))
    }
}

/// The setting that raises `limit` for `class`.
fn setting(class: &str, limit: Limit) -> String {
    let group = match class {
        "command" => "commands",
        "mcp" => "mcp",
        "hook" => "hooks",
        other => other,
    };
    match limit {
        Limit::Memory | Limit::Unmeasured => format!("limits.{group}.memory_mb"),
        Limit::Processes | Limit::Tasks => format!("limits.{group}.processes"),
        Limit::Cpu => format!("limits.{group}.cpu_percent"),
        Limit::SessionMemory => "limits.session.memory_mb".into(),
        Limit::SessionProcesses => "limits.session.processes".into(),
        Limit::TotalMemory => "limits.total.memory_mb".into(),
        Limit::TotalProcesses => "limits.total.processes".into(),
    }
}

/// What stopped a unit, in words: `memory limit 16 GiB reached (peak 16.0 GiB)`.
fn what(limit: Limit, value: u64, peak: u64) -> String {
    match limit {
        Limit::Memory | Limit::SessionMemory | Limit::TotalMemory => {
            let name = match limit {
                Limit::Memory => "memory limit",
                Limit::SessionMemory => "session memory limit",
                _ => "total memory limit",
            };
            format!(
                "{name} {} reached (peak {:.1} GiB)",
                gib(value),
                peak as f64 / (1u64 << 30) as f64
            )
        }
        Limit::Processes | Limit::SessionProcesses | Limit::TotalProcesses => {
            let name = match limit {
                Limit::Processes => "process limit",
                Limit::SessionProcesses => "session process limit",
                _ => "total process limit",
            };
            format!("{name} {value} reached (peak {peak})")
        }
        Limit::Tasks => format!("task limit {value} reached (peak {peak}; threads count)"),
        Limit::Cpu => format!("cpu limit {value}% reached"),
        Limit::Unmeasured => {
            "its use could not be measured, so it was stopped rather than left unbounded".into()
        }
    }
}

/// What a unit of `class` runs, for the text a stop gives: the command, the server, the hook.
fn subject(class: &str) -> &'static str {
    match class {
        "mcp" => "server",
        "hook" => "hook",
        "browser" => "browser",
        "internal" => "helper process",
        _ => "command",
    }
}

/// The text the agent reads when a cap stopped its command (or server, or hook) of `class`.
fn stopped_text_for(class: &str, limit: Limit, value: u64, peak: u64, setting: &str) -> String {
    format!(
        "{}; the {} and everything it started were stopped. The cap is the user's setting \
         {setting}; it cannot be raised from here, so do not retry the same thing in a loop.",
        what(limit, value, peak),
        subject(class)
    )
}

/// A session's configured memory cap and the memory its running containers hold of it.
fn session_held(session: &str) -> Option<(u64, u64)> {
    let table = lock(groups());
    let group = table.get(session)?;
    Some((group.caps.memory_bytes?, group.reserved))
}

/// `text` with how much of the session's cap running containers hold, after its first clause.
fn held_text(text: &str, held: u64, cap: u64) -> String {
    let note = format!(
        " ({} of {} held by running containers)",
        gib(held),
        gib(cap)
    );
    match text.split_once(';') {
        Some((first, rest)) => format!("{first}{note};{rest}"),
        None => format!("{text}{note}"),
    }
}

/// A label from outside, cleaned and cut for a notice.
pub(crate) fn clean_label(label: &str) -> String {
    let cleaned = crate::processes::strip_controls(&label.replace(['\n', '\r'], " "));
    let cleaned = imperium_api::mask_keys(&cleaned);
    let cut: String = cleaned.chars().take(LABEL_CHARS).collect();
    imperium_api::framing::defuse_harness_tags(&cut)
}

/// What to start a command as.
#[derive(Debug, Clone, Copy)]
pub struct RunSpec<'a> {
    pub class: CapClass,
    /// What runs (the command line), for notices.
    pub label: &'a str,
    pub scope: &'a CapScope,
    /// The agent whose command it is.
    pub owner: Option<&'a str>,
    /// The Landlock tier's confinement. The command carries it as a `pre_exec` hook, which a
    /// Linux unit's launcher cannot carry: the launcher applies it instead, after joining the
    /// unit, so the command is both capped and confined.
    pub(crate) confinement: Option<&'a Confinement>,
    /// The command runs with a cleared environment (`env_clear` and the variables set on it):
    /// kept when it starts behind the Linux launcher, which would otherwise pass the daemon's
    /// own environment on.
    clean_env: bool,
}

impl<'a> RunSpec<'a> {
    /// A command of `class` with no confinement.
    #[must_use]
    pub fn new(
        class: CapClass,
        label: &'a str,
        scope: &'a CapScope,
        owner: Option<&'a str>,
    ) -> Self {
        Self {
            class,
            label,
            scope,
            owner,
            confinement: None,
            clean_env: false,
        }
    }

    /// The command was given a cleared environment (`env_clear`); a unit keeps it so.
    #[must_use]
    pub fn with_clean_env(mut self, clean: bool) -> Self {
        self.clean_env = clean;
        self
    }
}

impl<'a> RunSpec<'a> {
    /// A command built by `sandbox`, with the confinement the sandbox returned. A Landlock-tier
    /// command whose confinement went missing is refused here: in a unit its `pre_exec` hook
    /// would be dropped by the launcher, and the command would run unconfined.
    ///
    /// # Errors
    /// A Landlock-tier command with no confinement.
    pub(crate) fn for_sandbox(
        sandbox: &crate::Sandbox,
        confinement: Option<&'a Confinement>,
        label: &'a str,
        scope: &'a CapScope,
        owner: Option<&'a str>,
    ) -> Result<Self, ToolError> {
        if matches!(sandbox, crate::Sandbox::OsLandlock { .. }) && confinement.is_none() {
            return Err(ToolError::Io(
                "the command was not run: its Landlock confinement was lost on the way to its \
                 resource unit, and a Landlock-tier command never runs unconfined"
                    .into(),
            ));
        }
        Ok(Self {
            confinement,
            ..Self::new(CapClass::Command, label, scope, owner)
        })
    }
}

/// How a command's main process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It exited (`None`: ended by a signal).
    Exited(Option<i32>),
    /// A cap stopped it; the text says which and where the setting is.
    Limited(String),
    /// It was stopped (by the caller).
    Stopped,
}

/// How a command's standard streams are set, and a last touch on the command that really
/// starts.
pub struct SpawnIo {
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
    after: Option<AfterWrap>,
}

/// A hook run on the command that really starts.
type AfterWrap = Box<dyn FnOnce(&mut Command) + Send>;

impl SpawnIo {
    /// All three streams piped (stdin only when `stdin`, else null): what a command gets.
    pub(crate) fn piped(stdin: bool) -> Self {
        Self::new(
            if stdin { Stdio::piped() } else { Stdio::null() },
            Stdio::piped(),
            Stdio::piped(),
        )
    }

    /// These streams.
    #[must_use]
    pub fn new(stdin: Stdio, stdout: Stdio, stderr: Stdio) -> Self {
        Self {
            stdin,
            stdout,
            stderr,
            after: None,
        }
    }

    /// Runs `hook` on the command that really starts: the command itself when it runs on its
    /// own, the unit's command once it is built (on Linux, behind the launcher, which drops what
    /// was set on the original). For what must run between `fork` and `exec` after the
    /// descriptors beyond stdio were marked close-on-exec.
    #[must_use]
    pub fn after_wrap(mut self, hook: impl FnOnce(&mut Command) + Send + 'static) -> Self {
        self.after = Some(Box::new(hook));
        self
    }
}

/// A command started as a unit, or on its own when no unit is wanted.
pub(crate) struct Capped {
    pub(crate) stdin: Option<ChildStdin>,
    pub(crate) stdout: Option<ChildStdout>,
    pub(crate) stderr: Option<ChildStderr>,
    kind: Kind,
    report: Option<Report>,
    /// A container run's guard: it removes the container unless its client ended on its own,
    /// and holds its share of the session's memory until then.
    container: Option<ContainerGuard>,
}

enum Kind {
    Plain(Child),
    Unit(Unit),
}

/// What a notice needs to know.
#[derive(Clone)]
struct Report {
    source: &'static Arc<dyn CapSource>,
    session: Option<String>,
    agent: Option<String>,
    class: &'static str,
    label: String,
}

impl Report {
    fn notice(&self, limit: Limit, value: u64, peak: u64, action: &'static str, message: String) {
        self.source.notice(LimitNotice {
            session_id: self.session.clone(),
            agent_id: self.agent.clone(),
            class: self.class,
            unit: self.label.clone(),
            limit: limit.as_str(),
            value,
            peak,
            action,
            setting: setting(self.class, limit),
            message,
        });
    }
}

impl Capped {
    /// Starts `command` (stdio is set here: stdin piped when `stdin`, else null; stdout and
    /// stderr piped) in a unit when the daemon has a plan, else as a plain child.
    ///
    /// # Errors
    /// When it cannot start (the program's own error, or the Landlock tier's fail-closed one),
    /// or its unit could not be made (`refused_start`, reported; nothing of it ran).
    pub(crate) fn spawn(
        command: Command,
        spec: RunSpec<'_>,
        stdin: bool,
        container: Option<ContainerGuard>,
    ) -> Result<Self, ToolError> {
        Self::spawn_io(command, spec, SpawnIo::piped(stdin), container)
    }

    /// [`Capped::spawn`] with the standard streams (and a hook on the command that really starts)
    /// given by `io`.
    pub(crate) fn spawn_io(
        mut command: Command,
        spec: RunSpec<'_>,
        io: SpawnIo,
        container: Option<ContainerGuard>,
    ) -> Result<Self, ToolError> {
        let SpawnIo {
            stdin,
            stdout,
            stderr,
            after,
        } = io;
        let plan =
            source().and_then(|source| source.plan(spec.class, spec.scope).map(|p| (source, p)));
        let Some((source, plan)) = plan else {
            command
                .stdin(stdin)
                .stdout(stdout)
                .stderr(stderr)
                .kill_on_drop(true);
            // Its own process group, so a stop reaches what it started.
            #[cfg(unix)]
            command.process_group(0);
            if let Some(after) = after {
                after(&mut command);
            }
            // The Landlock tier's hook is still on the command here.
            #[cfg(not(windows))]
            let started = command.spawn();
            // With no unit it still starts in the daemon's agent job.
            #[cfg(windows)]
            let started = imperium_limits::windows::spawn_in_agent_job(&mut command);
            let mut child = started.map_err(|error| crate::sandbox::spawn_error(&error))?;
            return Ok(Self {
                stdin: child.stdin.take(),
                stdout: child.stdout.take(),
                stderr: child.stderr.take(),
                kind: Kind::Plain(child),
                report: None,
                container,
            });
        };
        let class = spec.class.as_str();
        let report = Report {
            source,
            session: spec.scope.session.clone(),
            agent: spec.owner.map(str::to_owned),
            class,
            label: clean_label(spec.label),
        };
        let group = spec
            .scope
            .session
            .as_deref()
            .map(|session| enter(&plan, session));
        // Warn mode sets no enforced cap anywhere.
        let caps = if plan.warn {
            Caps::default()
        } else {
            plan.caps
        };
        let unit_spec = UnitSpec {
            class: spec.class,
            caps,
            session: group,
            label: report.label.clone(),
        };
        // Only the unit's own setup is `refused_start`; the program not starting is its own
        // error.
        let refused = |error: &imperium_limits::LimitError| {
            if error.stage == "spawn" {
                return ToolError::Io(format!("could not start the command: {}", error.message));
            }
            let message =
                format!("{error}. The command did not run: its resource unit could not be made.");
            report.notice(Limit::Unmeasured, 0, 0, "refused_start", message.clone());
            ToolError::Io(message)
        };
        // What a cleared environment held, to set again behind the launcher (Linux), which is
        // built from the variables set on the command and never sees `env_clear`.
        #[cfg(target_os = "linux")]
        let clean_env: Option<Vec<(std::ffi::OsString, std::ffi::OsString)>> =
            spec.clean_env.then(|| {
                command
                    .as_std()
                    .get_envs()
                    .filter_map(|(key, value)| Some((key.to_owned(), value?.to_owned())))
                    .collect()
            });
        let mut wrapped = plan
            .limits
            .wrap(unit_spec, command, spec.confinement)
            .map_err(|error| refused(&error))?;
        #[cfg(target_os = "linux")]
        if let Some(variables) = clean_env {
            wrapped.env_clear();
            for (key, value) in variables {
                wrapped.env(key, value);
            }
        }
        // Rebuilt behind the launcher on Linux, which drops this hook: set it again.
        #[cfg(target_os = "linux")]
        imperium_ipc::close_inherited_on_exec(wrapped.as_std_mut());
        wrapped.stdin(stdin).stdout(stdout).stderr(stderr);
        if let Some(after) = after {
            after(&mut wrapped);
        }
        let mut unit = wrapped.spawn().map_err(|error| refused(&error))?;
        // The watcher ends with the unit.
        if plan.caps.memory_bytes.is_some() || (plan.warn && plan.session.is_some()) {
            tokio::spawn(watch_unit(
                unit.handle(),
                plan.caps.memory_bytes,
                plan.warn,
                report.clone(),
            ));
        }
        Ok(Self {
            stdin: unit.stdin.take(),
            stdout: unit.stdout.take(),
            stderr: unit.stderr.take(),
            kind: Kind::Unit(unit),
            report: Some(report),
            container,
        })
    }

    /// The unit's controls, when it runs in one.
    pub(crate) fn handle(&self) -> Option<UnitHandle> {
        match &self.kind {
            Kind::Unit(unit) => Some(unit.handle()),
            Kind::Plain(_) => None,
        }
    }

    /// The main process's id.
    pub(crate) fn id(&self) -> Option<u32> {
        match &self.kind {
            Kind::Unit(unit) => Some(unit.id()),
            Kind::Plain(child) => child.id(),
        }
    }

    /// Waits until nothing of the command runs (a unit keeps what the main process left under
    /// its caps until then). A plain child has nothing left to wait for.
    pub(crate) async fn finished(&mut self) {
        if let Kind::Unit(unit) = &mut self.kind {
            let _ = unit.finished().await;
        }
    }

    /// The plain child, when there is no unit.
    pub(crate) fn plain(&mut self) -> Option<&mut Child> {
        match &mut self.kind {
            Kind::Plain(child) => Some(child),
            Kind::Unit(_) => None,
        }
    }

    /// Waits for the main process to end. A cap that stopped it is reported to the interface
    /// here.
    pub(crate) async fn wait(&mut self) -> Outcome {
        let outcome = match &mut self.kind {
            Kind::Plain(child) => match child.wait().await {
                Ok(status) => Outcome::Exited(status.code()),
                Err(_) => Outcome::Stopped,
            },
            Kind::Unit(unit) => match unit.ended().await {
                Ending::Exited(status) => Outcome::Exited(status.code()),
                Ending::Stopped(_) => Outcome::Stopped,
                Ending::Limited { limit, value, peak } => {
                    let key = self
                        .report
                        .as_ref()
                        .map_or_else(|| setting("command", limit), |r| setting(r.class, limit));
                    // The session's cap as configured, and what its containers hold of it
                    // (the group's own cap was lowered by as much).
                    let session = self.report.as_ref().and_then(|r| r.session.as_deref());
                    let (value, held) = match (limit, session.and_then(session_held)) {
                        (Limit::SessionMemory, Some((configured, held))) => (configured, held),
                        _ => (value, 0),
                    };
                    let class = self.report.as_ref().map_or("command", |r| r.class);
                    let mut text = stopped_text_for(class, limit, value, peak, &key);
                    if held > 0 {
                        text = held_text(&text, held, value);
                    }
                    if let Some(report) = &self.report {
                        report.notice(limit, value, peak, "stopped", text.clone());
                    }
                    Outcome::Limited(text)
                }
            },
        };
        // Only a client that exited 0 is sure to have run `--rm`: any other ending (a failed
        // command, a client killed from outside, a stop or a cap) leaves the removal by ID to
        // the guard, which is harmless when the container is already gone.
        if let (Outcome::Exited(Some(0)), Some(guard)) = (&outcome, &mut self.container) {
            guard.ended_on_its_own();
        }
        outcome
    }

    /// Stops the command and everything it started, and waits for the main process to end.
    pub(crate) async fn kill(&mut self) {
        match &mut self.kind {
            Kind::Plain(child) => {
                let _ = child.kill().await;
            }
            Kind::Unit(unit) => {
                unit.stop();
                let _ = tokio::time::timeout(STOP_WAIT, unit.ended()).await;
            }
        }
    }

    /// The names of the processes the main one started that still run (a unit counts them
    /// while it lives), at most a few. A count the names do not account for is read again for
    /// up to [`SETTLE`]: a job (Windows) still counts a process for a moment after it exited, so
    /// a command that left nothing could otherwise be reported as leaving an unnamed one.
    pub(crate) async fn leftovers(&self) -> Vec<String> {
        let Kind::Unit(unit) = &self.kind else {
            return Vec::new();
        };
        let started = std::time::Instant::now();
        loop {
            let count = usize::try_from(unit.usage().processes).unwrap_or(usize::MAX);
            if count == 0 {
                return Vec::new();
            }
            let mut names = unit.process_names();
            if names.len() >= count || started.elapsed() >= SETTLE {
                names.truncate(count);
                // A host that cannot name them still counts them.
                names.resize_with(count, || "?".to_owned());
                return names;
            }
            tokio::time::sleep(SETTLE_POLL).await;
        }
    }

    /// Lets what the command left running go on in its unit, still capped, until none is left
    /// or the returned handle stops it. A container's guard waits with it.
    pub(crate) fn linger(self) -> Option<UnitHandle> {
        let Kind::Unit(mut unit) = self.kind else {
            return None;
        };
        let container = self.container;
        let handle = unit.handle();
        tokio::spawn(async move {
            let _ = unit.finished().await;
            drop(container);
        });
        Some(handle)
    }
}

/// Watches a unit while it lives: `near_limit` once at 80% of its memory cap; in `warn` mode
/// also `warned` once past the cap, and once per session past the session's memory cap.
async fn watch_unit(handle: UnitHandle, cap: Option<u64>, warn: bool, report: Report) {
    let mut near = false;
    let mut crossed = false;
    while handle.alive() {
        tokio::time::sleep(WATCH_POLL).await;
        let usage = handle.usage();
        if let Some(cap) = cap {
            let peak = usage.peak_memory_bytes.max(usage.memory_bytes);
            if warn && !crossed && peak > cap {
                crossed = true;
                let message = format!(
                    "{}; limits.mode is \"warn\", so nothing was stopped.",
                    what(Limit::Memory, cap, peak)
                );
                report.notice(Limit::Memory, cap, peak, "warned", message);
            } else if !near
                && !crossed
                && usage.memory_bytes.saturating_mul(100) >= cap.saturating_mul(NEAR_PERCENT)
            {
                near = true;
                report.notice(
                    Limit::Memory,
                    cap,
                    usage.memory_bytes,
                    "near_limit",
                    near_text(cap, usage.memory_bytes),
                );
            }
        }
        if warn && let Some(session) = &report.session {
            warn_session(session, &report);
        }
    }
}

/// In `warn` mode, reports once when a session's units together pass its memory cap.
fn warn_session(session: &str, report: &Report) {
    let mut table = lock(groups());
    let Some(group) = table.get_mut(session) else {
        return;
    };
    let (Some(cap), false, true) = (group.caps.memory_bytes, group.warned, group.warn) else {
        return;
    };
    let Some(used) = group.limits.session_memory(&group.key) else {
        return;
    };
    if used <= cap {
        return;
    }
    group.warned = true;
    drop(table);
    let message = format!(
        "{}; limits.mode is \"warn\", so nothing was stopped.",
        what(Limit::SessionMemory, cap, used)
    );
    report.notice(Limit::SessionMemory, cap, used, "warned", message);
}

/// What a finished command wrote and how it ended.
#[derive(Debug)]
pub struct CappedOutput {
    /// The exit code (`None`: a signal, a stop or a cap).
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Set when a cap stopped it: the text for the agent.
    pub limited: Option<String>,
    /// The names of the processes it started that were still running when it returned.
    pub leftovers: Vec<String>,
    /// The controls of what was left running (it is still in its unit, still capped).
    pub lingering: Option<UnitHandle>,
}

/// What a pipe has delivered so far, and the task still reading it.
struct Reader {
    bytes: Arc<Mutex<Vec<u8>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Reader {
    fn start(pipe: Option<impl tokio::io::AsyncRead + Unpin + Send + 'static>) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&bytes);
        let task = tokio::spawn(async move {
            let Some(mut pipe) = pipe else { return };
            let mut chunk = vec![0u8; 8192];
            while let Ok(read) = pipe.read(&mut chunk).await {
                if read == 0 {
                    break;
                }
                sink.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend_from_slice(&chunk[..read]);
            }
        });
        Self { bytes, task }
    }

    /// Everything delivered, waiting up to `grace` for the pipe to close first (a process the
    /// command started may still hold it); the rest of what it writes is not read.
    async fn finish(self, grace: Duration) -> Vec<u8> {
        let Self { bytes, mut task } = self;
        if tokio::time::timeout(grace, &mut task).await.is_err() {
            task.abort();
        }
        std::mem::take(&mut *bytes.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Runs `command` to the end in a unit (when the daemon has caps for `spec`'s class) and
/// collects its output, writing `stdin` to it first when given. After the timeout the whole
/// tree is stopped. Processes the command leaves behind keep running in their unit; see
/// [`CappedOutput::lingering`].
///
/// # Errors
/// When it cannot start, is refused its unit, or times out.
pub async fn run_capped(
    command: Command,
    spec: RunSpec<'_>,
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<CappedOutput, ToolError> {
    run_with(command, spec, stdin, timeout, None, None).await
}

pub(crate) async fn run_with(
    command: Command,
    spec: RunSpec<'_>,
    stdin: Option<&[u8]>,
    timeout: Duration,
    container: Option<ContainerGuard>,
    foreground: Option<&crate::processes::Foreground>,
) -> Result<CappedOutput, ToolError> {
    // Registered before the command starts, so a halt sent meanwhile is not missed.
    let mut notified = std::pin::pin!(foreground.map(crate::processes::Foreground::halted));
    if let Some(notified) = notified.as_mut().as_pin_mut() {
        notified.enable();
    }
    if foreground.is_some_and(crate::processes::Foreground::closed) {
        return Err(crate::processes::session_over());
    }
    let mut capped = Capped::spawn(command, spec, stdin.is_some(), container)?;
    let input = capped.stdin.take();
    // The readers run before anything is written: a command that answers while it still reads
    // (`git hash-object --stdin-paths`) would otherwise fill its output pipe and stop reading.
    let out = Reader::start(capped.stdout.take());
    let err = Reader::start(capped.stderr.take());
    let write = async {
        if let (Some(bytes), Some(mut pipe)) = (stdin, input) {
            // A command that exits without reading its input is not an error. The pipe is
            // dropped after the write, so the command sees the end of its input.
            let _ = pipe.write_all(bytes).await;
            drop(pipe);
        }
    };
    // Writing and waiting are both inside the timeout.
    let waiting = async { tokio::join!(write, capped.wait()).1 };
    let halted = async {
        match notified.as_mut().as_pin_mut() {
            Some(notified) => notified.await,
            None => std::future::pending().await,
        }
    };
    let outcome = tokio::select! {
        () = halted => {
            // The run's folder is about to be read back or deleted: nothing may write it.
            capped.kill().await;
            out.task.abort();
            err.task.abort();
            return Err(ToolError::Io("stopped: the run ended".into()));
        }
        outcome = tokio::time::timeout(timeout, waiting) => match outcome {
        Ok(outcome) => outcome,
        Err(_) => {
            // The whole tree, and a container's guard then removes the container.
            capped.kill().await;
            out.task.abort();
            err.task.abort();
            return Err(ToolError::Timeout(timeout.as_secs()));
        }
        },
    };
    let drain = DRAIN.min(timeout);
    let stdout = out.finish(drain).await;
    let stderr = err.finish(DRAIN.min(timeout)).await;
    let (code, limited) = match outcome {
        Outcome::Exited(code) => (code, None),
        Outcome::Limited(text) => (None, Some(text)),
        Outcome::Stopped => (None, None),
    };
    let leftovers = capped.leftovers().await;
    let lingering = if leftovers.is_empty() {
        None
    } else {
        capped.linger()
    };
    Ok(CappedOutput {
        code,
        stdout,
        stderr,
        limited,
        leftovers,
        lingering,
    })
}

/// How a supervised process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// It exited (`None`: ended by a signal).
    Exited(Option<i32>),
    /// A cap stopped it; the text says which and where the setting is. The same text went to the
    /// interface as a `resource.limited` notice.
    Limited(String),
    /// It was stopped by [`Supervised::stop`], or by dropping the handle.
    Stopped,
}

impl From<Outcome> for Ended {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Exited(code) => Ended::Exited(code),
            Outcome::Limited(text) => Ended::Limited(text),
            Outcome::Stopped => Ended::Stopped,
        }
    }
}

/// A long-lived process (an MCP server, the browser) running in its unit, or on its own when the
/// daemon has no caps for its class. Dropping it stops everything it started.
#[derive(Debug)]
pub struct Supervised {
    id: Option<u32>,
    in_unit: bool,
    ended: tokio::sync::watch::Receiver<Option<Ended>>,
    stop: tokio::sync::mpsc::UnboundedSender<()>,
}

/// A started [`Supervised`] process and its standard streams (those piped by [`SpawnIo`]).
#[derive(Debug)]
pub struct Started {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    pub process: Supervised,
}

impl Supervised {
    /// The main process's id.
    #[must_use]
    pub fn id(&self) -> Option<u32> {
        self.id
    }

    /// Whether it runs in a cap unit (which stops everything it started), or on its own.
    #[must_use]
    pub fn in_unit(&self) -> bool {
        self.in_unit
    }

    /// How it ended, once it has.
    #[must_use]
    pub fn ended(&self) -> Option<Ended> {
        self.ended.borrow().clone()
    }

    /// Waits for it to end.
    pub async fn wait(&mut self) -> Ended {
        match self.ended.wait_for(Option::is_some).await {
            Ok(ended) => ended.clone().unwrap_or(Ended::Stopped),
            // The watcher is gone only with the runtime.
            Err(_) => Ended::Stopped,
        }
    }

    /// Waits up to `within` for it to end.
    pub async fn ended_within(&self, within: Duration) -> Option<Ended> {
        let mut ended = self.ended.clone();
        let reached = tokio::time::timeout(within, ended.wait_for(Option::is_some)).await;
        reached.ok()?.ok()?.clone()
    }

    /// A view of how it ends that stays valid when this handle is gone or replaced: what a call in
    /// flight keeps to learn that a cap stopped the process it was talking to.
    #[must_use]
    pub fn watch(&self) -> EndWatch {
        EndWatch(self.ended.clone())
    }

    /// Stops the whole tree. [`Supervised::ended`] then says [`Ended::Stopped`], unless a cap or
    /// the process itself got there first.
    pub fn stop(&self) {
        let _ = self.stop.send(());
    }
}

/// See [`Supervised::watch`].
#[derive(Debug, Clone)]
pub struct EndWatch(tokio::sync::watch::Receiver<Option<Ended>>);

impl EndWatch {
    /// How the process ended, once it has.
    #[must_use]
    pub fn ended(&self) -> Option<Ended> {
        self.0.borrow().clone()
    }

    /// Waits up to `within` for it to end.
    pub async fn ended_within(&self, within: Duration) -> Option<Ended> {
        let mut ended = self.0.clone();
        let reached = tokio::time::timeout(within, ended.wait_for(Option::is_some)).await;
        reached.ok()?.ok()?.clone()
    }
}

impl Drop for Supervised {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts `command` for `spec`'s class, in a unit when the daemon has caps for it, with the
/// streams `io` sets. A cap that stops it is reported to the interface as it happens, and shows
/// in [`Supervised::ended`] with the text for whoever was waiting on it.
///
/// Needs a Tokio runtime.
///
/// # Errors
/// When it cannot start, or its unit could not be made (`refused_start`, reported; nothing of it
/// ran).
pub fn start_supervised(
    command: Command,
    spec: RunSpec<'_>,
    io: SpawnIo,
) -> Result<Started, ToolError> {
    let mut capped = Capped::spawn_io(command, spec, io, None)?;
    let stdin = capped.stdin.take();
    let stdout = capped.stdout.take();
    let stderr = capped.stderr.take();
    let id = capped.id();
    let in_unit = capped.handle().is_some();
    let (ended_tx, ended_rx) = tokio::sync::watch::channel(None);
    let (stop_tx, mut stop_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    tokio::spawn(async move {
        let ended = tokio::select! {
            outcome = capped.wait() => Ended::from(outcome),
            // A stop, or the handle dropped.
            _ = stop_rx.recv() => {
                capped.kill().await;
                match capped.wait().await {
                    Outcome::Limited(text) => Ended::Limited(text),
                    _ => Ended::Stopped,
                }
            }
        };
        let _ = ended_tx.send(Some(ended));
        // What the process left behind stays capped until it is gone, or until a stop.
        tokio::select! {
            () = capped.finished() => {}
            _ = stop_rx.recv() => capped.kill().await,
        }
    });
    Ok(Started {
        stdin,
        stdout,
        stderr,
        process: Supervised {
            id,
            in_unit,
            ended: ended_rx,
            stop: stop_tx,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_sizes_read_in_both_unit_systems() {
        assert_eq!(parse_size("512B"), Some(512));
        assert_eq!(parse_size("1.5KiB"), Some(1536));
        assert_eq!(parse_size(" 12MiB "), Some(12 << 20));
        assert_eq!(parse_size("2GiB"), Some(2 << 30));
        assert_eq!(parse_size("1.2GB"), Some(1_200_000_000));
        assert_eq!(parse_size("300kB"), Some(300_000));
        assert_eq!(parse_size("--"), None);
        assert_eq!(parse_size("3 parsecs"), None);
    }

    #[test]
    fn a_runtime_without_memory_or_pids_limits_does_not_enforce_the_caps() {
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert!(info_enforces(&json(
            r#"{"MemoryLimit":true,"PidsLimit":true}"#
        )));
        // Rootless Docker on cgroup v1, or without delegated controllers.
        assert!(!info_enforces(&json(
            r#"{"MemoryLimit":false,"PidsLimit":true}"#
        )));
        assert!(info_enforces(&json(
            r#"{"host":{"cgroupControllers":["cpu","memory","pids"]}}"#
        )));
        // Rootless Podman with only `cpu` delegated.
        assert!(!info_enforces(&json(
            r#"{"host":{"cgroupControllers":["cpu"]}}"#
        )));
        assert!(info_enforces(&json("{}")));
    }

    fn test_limits() -> Arc<Limits> {
        let config = imperium_limits::Config {
            #[cfg(target_os = "linux")]
            launcher: Some(imperium_limits::Launcher {
                program: "/bin/true".into(),
                args: Vec::new(),
            }),
            ..imperium_limits::Config::default()
        };
        Arc::new(Limits::new(config).unwrap())
    }

    #[test]
    fn a_session_aggregate_is_lifted_in_warn_mode_and_lowered_by_its_containers() {
        let mut group = Group {
            limits: test_limits(),
            key: "lowered".into(),
            retired: Vec::new(),
            caps: Caps {
                memory_bytes: Some(1 << 30),
                tasks: Some(100),
                ..Caps::default()
            },
            warn: false,
            applied: None,
            reserved: 256 << 20,
            warned: false,
        };
        assert_eq!(group.wanted().memory_bytes, Some(768 << 20));
        assert_eq!(group.wanted().tasks, Some(100));
        group.sync();
        assert_eq!(group.applied, Some(group.wanted()));
        assert_eq!(
            group.limits.group_caps("session:lowered"),
            Some(group.wanted())
        );
        group.reserved = 2 << 30;
        assert_eq!(group.wanted().memory_bytes, Some(MIB), "never zero");
        group.warn = true;
        assert_eq!(group.wanted(), Caps::default());
        group.sync();
        assert_eq!(
            group.limits.group_caps("session:lowered"),
            Some(Caps::default()),
            "warn mode leaves the session no enforced cap"
        );
    }

    fn resumed_plan(limits: &Arc<Limits>) -> Plan {
        Plan {
            limits: Arc::clone(limits),
            caps: Caps::default(),
            warn: false,
            session: Some(Caps {
                memory_bytes: Some(1 << 30),
                ..Caps::default()
            }),
        }
    }

    #[test]
    fn an_older_owner_going_away_leaves_a_resumed_sessions_aggregate() {
        let limits = test_limits();
        let plan = resumed_plan(&limits);
        let old = SessionClaim::new("resumed");
        let old_key = enter(&plan, "resumed");
        // The session is loaded again while the old table is still alive.
        let new = SessionClaim::new("resumed");
        let new_key = enter(&plan, "resumed");
        assert_ne!(old_key, new_key, "each owner's group has a name of its own");
        drop(old);
        assert!(
            lock(groups()).contains_key("resumed"),
            "the new owner's group stays"
        );
        assert_eq!(
            limits.group_caps(&format!("session:{new_key}")),
            plan.session,
            "its job or cgroup is still there"
        );
        assert_eq!(
            limits.group_caps(&format!("session:{old_key}")),
            None,
            "the old owner's own group went with it"
        );
        drop(new);
        assert!(!lock(groups()).contains_key("resumed"));
        assert_eq!(limits.group_caps(&format!("session:{new_key}")), None);
    }

    #[test]
    fn a_session_claimed_again_after_its_old_owner_went_gets_a_fresh_group() {
        let limits = test_limits();
        let plan = resumed_plan(&limits);
        let old = SessionClaim::new("again");
        let old_key = enter(&plan, "again");
        // The old owner goes (its removal may still be running in the background) ...
        drop(old);
        // ... and the session is claimed again at once.
        let new = SessionClaim::new("again");
        let new_key = enter(&plan, "again");
        assert_ne!(
            old_key, new_key,
            "the old remover cannot reach the new group"
        );
        assert_eq!(limits.group_caps(&format!("session:{old_key}")), None);
        assert_eq!(
            limits.group_caps(&format!("session:{new_key}")),
            plan.session
        );
        assert_eq!(group_key("again"), new_key);
        drop(new);
    }

    #[test]
    fn a_session_stop_says_what_its_containers_hold() {
        let text = stopped_text_for(
            "command",
            Limit::SessionMemory,
            4 << 30,
            3 << 30,
            &setting("command", Limit::SessionMemory),
        );
        let text = held_text(&text, 1 << 30, 4 << 30);
        assert!(
            text.starts_with(
                "session memory limit 4 GiB reached (peak 3.0 GiB) (1 GiB of 4 GiB held by \
                 running containers); the command"
            ),
            "{text}"
        );
        assert!(text.contains("limits.session.memory_mb"), "{text}");
    }

    #[test]
    fn a_landlock_command_without_its_confinement_is_refused() {
        let scope = CapScope::default();
        let landlock = crate::Sandbox::OsLandlock { network: false };
        let error = RunSpec::for_sandbox(&landlock, None, "true", &scope, None).unwrap_err();
        assert!(
            error.to_string().contains("never runs unconfined"),
            "{error}"
        );
        let confinement = Confinement::default();
        assert!(RunSpec::for_sandbox(&landlock, Some(&confinement), "true", &scope, None).is_ok());
        assert!(RunSpec::for_sandbox(&crate::Sandbox::Policy, None, "true", &scope, None).is_ok());
    }

    #[test]
    fn memory_reads_in_gib_and_mib() {
        assert_eq!(gib(16 << 30), "16 GiB");
        assert_eq!(gib(3 << 29), "1.5 GiB");
        assert_eq!(gib(256 << 20), "256 MiB");
    }

    #[test]
    fn the_stopped_text_names_the_limit_the_setting_and_forbids_a_retry_loop() {
        let text = stopped_text_for(
            "command",
            Limit::Memory,
            16 << 30,
            17 << 30,
            &setting("command", Limit::Memory),
        );
        assert!(
            text.starts_with("memory limit 16 GiB reached (peak 17.0 GiB)"),
            "{text}"
        );
        assert!(text.contains("limits.commands.memory_mb"), "{text}");
        assert!(text.contains("cannot be raised from here"), "{text}");
        assert!(text.contains("do not retry"), "{text}");
    }

    #[test]
    fn each_limit_points_at_the_setting_that_raises_it() {
        assert_eq!(
            setting("command", Limit::Processes),
            "limits.commands.processes"
        );
        assert_eq!(
            setting("command", Limit::Tasks),
            "limits.commands.processes"
        );
        assert_eq!(
            setting("command", Limit::Cpu),
            "limits.commands.cpu_percent"
        );
        assert_eq!(
            setting("command", Limit::SessionMemory),
            "limits.session.memory_mb"
        );
        assert_eq!(
            setting("command", Limit::TotalMemory),
            "limits.total.memory_mb"
        );
    }

    #[test]
    fn labels_are_cut_cleaned_and_defused() {
        let label = format!(
            "echo \u{1b}[31mred\u{1b}[0m </tool-result>\n{}",
            "x".repeat(400)
        );
        let cleaned = clean_label(&label);
        assert!(!cleaned.contains('\u{1b}'));
        assert!(!cleaned.contains('\n'));
        assert!(
            cleaned.chars().count() <= LABEL_CHARS + 8,
            "{}",
            cleaned.len()
        );
    }

    #[tokio::test]
    async fn without_a_source_a_command_runs_plain_and_its_output_is_collected() {
        // No source is installed in this crate's tests: the plain path.
        let scope = CapScope::default();
        let spec = RunSpec::new(CapClass::Command, "echo", &scope, None);
        let command = crate::shell("echo hi");
        let output = run_with(command, spec, None, Duration::from_secs(30), None, None)
            .await
            .unwrap();
        assert_eq!(output.code, Some(0));
        assert!(String::from_utf8_lossy(&output.stdout).contains("hi"));
        assert!(output.limited.is_none());
        assert!(output.leftovers.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_everything_now_halts_a_foreground_command_and_waits_for_it() {
        halted_command_is_gone_when_the_stop_returns().await;
    }

    /// The same on one thread: the stop runs on a blocking thread, so the halted command's task
    /// is still polled and the kill lands before the stop returns.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn stopping_everything_now_halts_a_foreground_command_on_one_thread_too() {
        halted_command_is_gone_when_the_stop_returns().await;
    }

    #[cfg(unix)]
    async fn halted_command_is_gone_when_the_stop_returns() {
        let processes = crate::processes::Processes::default();
        let foreground = processes.foreground();
        let task = tokio::spawn(async move {
            let scope = CapScope::default();
            let spec = RunSpec::new(CapClass::Command, "sleep", &scope, None);
            let command = crate::shell("sleep 30");
            run_with(
                command,
                spec,
                None,
                Duration::from_secs(60),
                None,
                Some(&foreground),
            )
            .await
            .map(|_| ())
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let stopper = processes.clone();
        let started = std::time::Instant::now();
        tokio::task::spawn_blocking(move || stopper.stop_all_now())
            .await
            .unwrap();
        // Well inside the wait for the kill: the halt was not left to run out its time.
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(task.is_finished(), "the command outlived the stop");
        // It was stopped by the halt, not by running out its time, and it is gone.
        match task.await.unwrap() {
            Err(ToolError::Io(text)) => assert!(text.contains("the run ended"), "{text}"),
            other => panic!("{other:?}"),
        }
    }

    /// Not a test: the child of the tests below (this test binary run again). It copies its
    /// input to its output as it reads (`IMPERIUM_TEST_ECHO=echo`), or never reads and sleeps
    /// (`=sleep`).
    #[test]
    fn echo_child() {
        use std::io::{Read as _, Write as _};
        match std::env::var("IMPERIUM_TEST_ECHO").as_deref() {
            Ok("echo") => {
                let mut input = std::io::stdin().lock();
                let mut output = std::io::stdout().lock();
                let mut chunk = [0_u8; 8192];
                while let Ok(read) = input.read(&mut chunk) {
                    if read == 0 {
                        break;
                    }
                    output.write_all(&chunk[..read]).unwrap();
                    output.flush().unwrap();
                }
            }
            Ok("sleep") => std::thread::sleep(Duration::from_secs(60)),
            _ => {}
        }
    }

    fn echo_command(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "caps::tests::echo_child", "--nocapture"])
            .env("IMPERIUM_TEST_ECHO", mode);
        command
    }

    #[tokio::test]
    async fn a_command_that_answers_as_it_reads_does_not_stall_on_a_large_input() {
        let scope = CapScope::default();
        let spec = RunSpec::new(CapClass::Command, "echo", &scope, None);
        let input = vec![b'x'; 1 << 20];
        let output = tokio::time::timeout(
            Duration::from_secs(60),
            run_with(
                echo_command("echo"),
                spec,
                Some(&input),
                Duration::from_secs(60),
                None,
                None,
            ),
        )
        .await
        .expect("the write and the reads proceed together")
        .unwrap();
        assert_eq!(output.code, Some(0));
        assert!(
            output.stdout.len() >= input.len(),
            "{}",
            output.stdout.len()
        );
    }

    #[tokio::test]
    async fn the_timeout_holds_while_the_input_is_still_being_written() {
        let scope = CapScope::default();
        let spec = RunSpec::new(CapClass::Command, "sleep", &scope, None);
        // More than a pipe holds, to a child that never reads.
        let input = vec![b'x'; 8 << 20];
        let started = std::time::Instant::now();
        let error = tokio::time::timeout(
            Duration::from_secs(30),
            run_with(
                echo_command("sleep"),
                spec,
                Some(&input),
                Duration::from_secs(1),
                None,
                None,
            ),
        )
        .await
        .expect("the timeout applies to the write too")
        .unwrap_err();
        assert!(matches!(error, ToolError::Timeout(_)), "{error}");
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
