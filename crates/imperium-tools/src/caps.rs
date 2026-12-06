//! Resource caps on the commands the tools start.
//!
//! A command (a foreground or background `run_command`, a scheduled or auto-fix command, an
//! environment runtime's client) starts inside a cap unit from `imperium-limits`: a memory cap, a
//! process cap and an optional CPU cap for the whole process tree, enforced by the OS where it
//! can and by a poll where it cannot. The daemon decides the caps and tells the interface; this
//! module only asks it (a [`CapSource`], installed at start) and reports what a cap did.
//!
//! Without a source (a library user, a test) commands start as they always did, with no unit.
//! With `limits.mode = "off"` the source has no plan either. In `warn` mode the unit is made
//! with no cap (so the tree is still stopped as one) and a crossing is only reported.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use imperium_limits::{Caps, Class, Ending, Limit, Limits, Unit, UnitHandle, UnitSpec};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

use crate::ToolError;

/// How long a command's output is read after its main process ended: processes it started may
/// still hold the pipes.
const DRAIN: Duration = Duration::from_secs(2);
/// Longest label a notice carries, in characters.
const LABEL_CHARS: usize = 200;
/// How often a `warn`-mode unit's use is compared with its cap.
const WARN_POLL: Duration = Duration::from_millis(500);
/// Longest wait for a stopped unit's main process to end.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// What a command's caps count against: its session's aggregate and its environment's own
/// command cap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapScope {
    pub session: Option<String>,
    pub environment: Option<String>,
}

/// The class of unit a command runs as.
pub type CapClass = Class;

/// What the daemon decided for one unit.
#[derive(Clone)]
pub struct Plan {
    /// The daemon's units.
    pub limits: Arc<Limits>,
    /// The unit's caps (the session aggregate is set by the source).
    pub caps: Caps,
    /// `warn` mode: nothing is enforced, a crossing is reported.
    pub warn: bool,
    /// The memory the session aggregate allows in all, when it has a cap: a container's cap is
    /// counted against it at start, because the container's memory is not in the unit.
    pub session_memory_bytes: Option<u64>,
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("caps", &self.caps)
            .field("warn", &self.warn)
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
    /// `stopped`, `refused_start` or `warned`.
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

/// Installs the daemon's source. Only the first call counts.
pub fn install(source: Arc<dyn CapSource>) {
    let _ = SOURCE.set(source);
}

fn source() -> Option<&'static Arc<dyn CapSource>> {
    SOURCE.get()
}

/// What a container's flags are (`--memory`, `--pids-limit`, `--cpus`), or none when no cap is
/// enforced (`off` and `warn`, where nothing is set) or no source is installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ContainerCaps {
    pub(crate) flags: Vec<String>,
    memory_bytes: Option<u64>,
}

/// Memory the containers of each session have reserved (their caps, while they run).
fn reserved() -> &'static Mutex<HashMap<String, u64>> {
    static RESERVED: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    RESERVED.get_or_init(Mutex::default)
}

/// A running container's share of its session's memory, released when it is dropped.
#[derive(Debug)]
pub(crate) struct Reservation {
    session: String,
    bytes: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut table = reserved().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = table.get_mut(&self.session) {
            *held = held.saturating_sub(self.bytes);
            if *held == 0 {
                table.remove(&self.session);
            }
        }
    }
}

/// The container tier's flags for a command in `scope`, and the memory reserved for it.
///
/// # Errors
/// `refused_start`: the container's cap does not fit in what its session has left.
pub(crate) fn container_caps(
    scope: &CapScope,
    owner: Option<&str>,
    label: &str,
) -> Result<(ContainerCaps, Option<Reservation>), ToolError> {
    let Some(source) = source() else {
        return Ok((ContainerCaps::default(), None));
    };
    let Some(plan) = source.plan(Class::Command, scope) else {
        return Ok((ContainerCaps::default(), None));
    };
    if plan.warn {
        return Ok((ContainerCaps::default(), None));
    }
    let mut flags = Vec::new();
    if let Some(bytes) = plan.caps.memory_bytes {
        // A swap limit equal to the memory limit means no swap.
        flags.push(format!("--memory={bytes}"));
        flags.push(format!("--memory-swap={bytes}"));
    }
    if let Some(tasks) = plan.caps.tasks.or(plan.caps.processes) {
        flags.push(format!("--pids-limit={tasks}"));
    }
    if let Some(percent) = plan.caps.cpu_percent {
        // The percentage is of the whole machine; `--cpus` counts cores.
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        flags.push(format!(
            "--cpus={:.2}",
            cores as f64 * f64::from(percent) / 100.0
        ));
    }
    let caps = ContainerCaps {
        flags,
        memory_bytes: plan.caps.memory_bytes,
    };
    let (Some(session), Some(bytes)) = (&scope.session, caps.memory_bytes) else {
        return Ok((caps, None));
    };
    let Some(allowed) = plan.session_memory_bytes else {
        return Ok((caps, None));
    };
    let mut table = reserved().lock().unwrap_or_else(PoisonError::into_inner);
    let held = table.get(session).copied().unwrap_or(0);
    if held.saturating_add(bytes) > allowed {
        drop(table);
        let message = format!(
            "refused_start: the container's memory cap ({}) does not fit in what this session's \
             memory cap ({}) has left ({} held by its other containers). The caps are the \
             user's settings (limits.commands.memory_mb, limits.session.memory_mb); they \
             cannot be raised from here.",
            gib(bytes),
            gib(allowed),
            gib(held)
        );
        source.notice(LimitNotice {
            session_id: Some(session.clone()),
            agent_id: owner.map(str::to_owned),
            class: "command",
            unit: clean_label(label),
            limit: "session_memory",
            value: allowed,
            peak: held.saturating_add(bytes),
            action: "refused_start",
            setting: "limits.session.memory_mb".into(),
            message: message.clone(),
        });
        return Err(ToolError::Io(message));
    }
    table.insert(session.clone(), held.saturating_add(bytes));
    drop(table);
    Ok((
        caps,
        Some(Reservation {
            session: session.clone(),
            bytes,
        }),
    ))
}

/// Memory as `16 GiB` or `512 MiB`.
fn gib(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    if bytes >= GIB {
        if bytes % GIB == 0 {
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

/// The text the agent reads when a cap stopped its command.
fn stopped_text(limit: Limit, value: u64, peak: u64, setting: &str) -> String {
    format!(
        "{}; the command and everything it started were stopped. The cap is the user's setting \
         {setting}; it cannot be raised from here, so do not retry the same thing in a loop.",
        what(limit, value, peak)
    )
}

/// A label from outside, cleaned and cut for a notice.
fn clean_label(label: &str) -> String {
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
    /// The command carries a `pre_exec` hook that must run in the process that becomes the
    /// command (the Landlock tier restricts itself there). On Linux a unit starts through a
    /// launcher that cannot carry such a hook, so the command starts with no unit rather than
    /// unconfined; elsewhere a unit keeps the hook.
    pub hooked: bool,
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

/// A command started as a unit, or on its own when no unit is wanted.
pub(crate) struct Capped {
    pub(crate) stdin: Option<ChildStdin>,
    pub(crate) stdout: Option<ChildStdout>,
    pub(crate) stderr: Option<ChildStderr>,
    kind: Kind,
    report: Option<Report>,
    /// A container's share of its session's memory, held until the command is gone.
    reservation: Option<Reservation>,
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
    /// When it cannot start, or the unit refuses it (`refused_start`, nothing of it ran).
    pub(crate) fn spawn(
        mut command: Command,
        spec: RunSpec<'_>,
        stdin: bool,
        reservation: Option<Reservation>,
    ) -> Result<Self, ToolError> {
        let plan =
            source().and_then(|source| source.plan(spec.class, spec.scope).map(|p| (source, p)));
        let Some((source, plan)) = plan else {
            command
                .stdin(if stdin { Stdio::piped() } else { Stdio::null() })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            // Its own process group, so a stop reaches what it started.
            #[cfg(unix)]
            command.process_group(0);
            let mut child = command
                .spawn()
                .map_err(|error| crate::sandbox::spawn_error(&error))?;
            return Ok(Self {
                stdin: child.stdin.take(),
                stdout: child.stdout.take(),
                stderr: child.stderr.take(),
                kind: Kind::Plain(child),
                report: None,
                reservation,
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
        // Warn mode sets no enforced cap anywhere.
        let caps = if plan.warn {
            Caps::default()
        } else {
            plan.caps
        };
        let unit_spec = UnitSpec {
            class: spec.class,
            caps,
            session: spec.scope.session.clone(),
            label: report.label.clone(),
        };
        let refused = |error: &imperium_limits::LimitError| {
            let message =
                format!("{error}. The command did not run: its resource unit could not be made.");
            report.notice(Limit::Unmeasured, 0, 0, "refused_start", message.clone());
            ToolError::Io(message)
        };
        let mut wrapped = plan
            .limits
            .wrap(unit_spec, command)
            .map_err(|error| refused(&error))?;
        // Rebuilt behind the launcher on Linux, which drops this hook: set it again.
        #[cfg(target_os = "linux")]
        imperium_ipc::close_inherited_on_exec(wrapped.as_std_mut());
        wrapped
            .stdin(if stdin { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut unit = wrapped.spawn().map_err(|error| refused(&error))?;
        if plan.warn
            && let Some(bytes) = plan.caps.memory_bytes
        {
            tokio::spawn(warn_when_past(unit.handle(), bytes, report.clone()));
        }
        Ok(Self {
            stdin: unit.stdin.take(),
            stdout: unit.stdout.take(),
            stderr: unit.stderr.take(),
            kind: Kind::Unit(unit),
            report: Some(report),
            reservation,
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
        match &mut self.kind {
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
                    let text = stopped_text(limit, value, peak, &key);
                    if let Some(report) = &self.report {
                        report.notice(limit, value, peak, "stopped", text.clone());
                    }
                    Outcome::Limited(text)
                }
            },
        }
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

    /// Processes the main one started that still run (a unit counts them while it lives).
    pub(crate) fn leftovers(&self) -> u32 {
        match &self.kind {
            Kind::Unit(unit) => unit.usage().processes,
            Kind::Plain(_) => 0,
        }
    }

    /// Lets what the command left running go on in its unit, still capped, until none is left
    /// or the returned handle stops it.
    pub(crate) fn linger(self) -> Option<UnitHandle> {
        let Kind::Unit(mut unit) = self.kind else {
            return None;
        };
        let handle = unit.handle();
        let reservation = self.reservation;
        tokio::spawn(async move {
            let _ = unit.finished().await;
            drop(reservation);
        });
        Some(handle)
    }
}

/// Reports once, in `warn` mode, when the unit's memory passes `cap`.
async fn warn_when_past(handle: UnitHandle, cap: u64, report: Report) {
    while handle.alive() {
        tokio::time::sleep(WARN_POLL).await;
        let usage = handle.usage();
        if usage.memory_bytes > cap || usage.peak_memory_bytes > cap {
            let peak = usage.peak_memory_bytes.max(usage.memory_bytes);
            let message = format!(
                "{}; limits.mode is \"warn\", so nothing was stopped.",
                what(Limit::Memory, cap, peak)
            );
            report.notice(Limit::Memory, cap, peak, "warned", message);
            return;
        }
    }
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
    /// Processes it started that were still running when it returned.
    pub leftovers: u32,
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
    run_with(command, spec, stdin, timeout, None).await
}

pub(crate) async fn run_with(
    command: Command,
    spec: RunSpec<'_>,
    stdin: Option<&[u8]>,
    timeout: Duration,
    reservation: Option<Reservation>,
) -> Result<CappedOutput, ToolError> {
    let mut capped = Capped::spawn(command, spec, stdin.is_some(), reservation)?;
    if let (Some(bytes), Some(mut pipe)) = (stdin, capped.stdin.take()) {
        // A command that exits without reading its input is not an error.
        let _ = pipe.write_all(bytes).await;
        drop(pipe);
    }
    let out = Reader::start(capped.stdout.take());
    let err = Reader::start(capped.stderr.take());
    let outcome = match tokio::time::timeout(timeout, capped.wait()).await {
        Ok(outcome) => outcome,
        Err(_) => {
            capped.kill().await;
            out.task.abort();
            err.task.abort();
            return Err(ToolError::Timeout(timeout.as_secs()));
        }
    };
    let drain = DRAIN.min(timeout);
    let stdout = out.finish(drain).await;
    let stderr = err.finish(DRAIN.min(timeout)).await;
    let (code, limited) = match outcome {
        Outcome::Exited(code) => (code, None),
        Outcome::Limited(text) => (None, Some(text)),
        Outcome::Stopped => (None, None),
    };
    let leftovers = capped.leftovers();
    let lingering = if leftovers > 0 { capped.linger() } else { None };
    Ok(CappedOutput {
        code,
        stdout,
        stderr,
        limited,
        leftovers,
        lingering,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_reads_in_gib_and_mib() {
        assert_eq!(gib(16 << 30), "16 GiB");
        assert_eq!(gib(3 << 29), "1.5 GiB");
        assert_eq!(gib(256 << 20), "256 MiB");
    }

    #[test]
    fn the_stopped_text_names_the_limit_the_setting_and_forbids_a_retry_loop() {
        let text = stopped_text(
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
        let spec = RunSpec {
            class: CapClass::Command,
            label: "echo",
            scope: &scope,
            owner: None,
            hooked: false,
        };
        let command = crate::shell("echo hi");
        let output = run_with(command, spec, None, Duration::from_secs(30), None)
            .await
            .unwrap();
        assert_eq!(output.code, Some(0));
        assert!(String::from_utf8_lossy(&output.stdout).contains("hi"));
        assert!(output.limited.is_none());
        assert_eq!(output.leftovers, 0);
    }
}
