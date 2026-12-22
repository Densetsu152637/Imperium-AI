//! One running script: its state, startup and the request that opens the program.

use super::launcher::collect_stderr;
use super::types::{Limits, ScriptError, ScriptEvent};
use crate::process::Reader;
use crate::process::Spawned;
use crate::process::WorkerProcess;
use crate::process::Writer;
use crate::runner::BoxFuture;
use crate::runner::ScriptProgram;
use monty_proto::PROTOCOL_VERSION;
use monty_proto::pb;
use monty_types::MontyObject;
use monty_types::OsPolicy;
use monty_types::ResourceLimits;
use monty_types::SleepMode;
use std::any::Any;
use std::fmt;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::OwnedSemaphorePermit;
use tokio::task::JoinHandle;
use tokio::time::timeout;

#[derive(Debug, Clone, Copy)]
pub(super) enum Pending {
    Call(u32),
    Name,
}

pub(super) enum ReadFailure {
    Timeout,
    /// The caller's deadline passed first.
    Deadline,
    Eof,
    Io,
    Frame(String),
}

/// One program in one worker. Dropping it kills the worker (`kill_on_drop` on Unix, closing the
/// job on Windows; neither waits); [`ScriptRun::finish`] and the program's end wait for the OS
/// to confirm the exit.
pub struct ScriptRun {
    pub(super) process: WorkerProcess,
    pub(super) stdin: Writer,
    pub(super) stdout: Reader,
    pub(super) stderr_text: Arc<Mutex<String>>,
    pub(super) stderr_task: Option<JoinHandle<()>>,
    pub(super) limits: Limits,
    pub(super) request_timeout: Duration,
    pub(super) send_buf: Vec<u8>,
    pub(super) pending: Option<Pending>,
    /// The function name of the call waiting for an answer.
    pub(super) call_name: String,
    pub(super) suspensions: usize,
    pub(super) finished: bool,
    pub(super) startup: Duration,
    /// The wall deadline of the `next_until` call in progress, so `send` honours it too.
    pub(super) deadline: Option<Instant>,
    pub(super) _permit: OwnedSemaphorePermit,
    /// Kept as long as the run: the worker's working folder and, on Linux, its cgroup.
    pub(super) _keep: Vec<Box<dyn Any + Send + Sync>>,
    /// macOS: the memory (physical footprint) watchdog.
    #[cfg(target_os = "macos")]
    pub(super) watchdog: Option<crate::watchdog::Watchdog>,
}

impl fmt::Debug for ScriptRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptRun")
            .field("process", &self.process)
            .field("pending", &self.pending)
            .field("suspensions", &self.suspensions)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl ScriptRun {
    pub(super) fn new(spawned: Spawned, limits: &Limits, permit: OwnedSemaphorePermit) -> Self {
        let Spawned {
            process,
            stdin,
            stdout,
            stderr,
            keep,
        } = spawned;
        let stderr_text = Arc::new(Mutex::new(String::new()));
        let stderr_task = tokio::spawn(collect_stderr(stderr, Arc::clone(&stderr_text)));
        Self {
            process,
            stdin,
            stdout,
            stderr_text,
            stderr_task: Some(stderr_task),
            limits: limits.clone(),
            request_timeout: limits.request_timeout(),
            send_buf: Vec::new(),
            pending: None,
            call_name: String::new(),
            suspensions: 0,
            finished: false,
            startup: Duration::ZERO,
            deadline: None,
            _permit: permit,
            _keep: keep,
            #[cfg(target_os = "macos")]
            watchdog: None,
        }
    }

    /// The worker's process id while it runs.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.process.id()
    }

    /// Time from spawning the worker to its answer to `Configure`: the cold start.
    #[must_use]
    pub fn startup(&self) -> Duration {
        self.startup
    }

    /// Suspensions answered so far (calls, name lookups and OS calls).
    #[must_use]
    pub fn suspensions(&self) -> usize {
        self.suspensions
    }

    /// Test hook: leaves `deadline` behind as a cancelled [`next_until`](Self::next_until)
    /// would, so a test can check that an answer is not bound by it.
    #[cfg(feature = "test-support")]
    pub fn leave_stale_deadline(&mut self, deadline: Instant) {
        self.deadline = Some(deadline);
    }

    /// Kills the worker and waits for the OS to confirm it is gone.
    pub async fn finish(mut self) {
        self.kill_and_wait().await;
    }

    pub(super) async fn kill_and_wait(&mut self) {
        // The watchdog stops before the worker is reaped, so it never signals a reused id.
        #[cfg(target_os = "macos")]
        drop(self.watchdog.take());
        self.process.start_kill();
        let _ = self.process.wait().await;
        self.finished = true;
    }

    pub(super) async fn stderr_snapshot(&mut self) -> String {
        if let Some(task) = self.stderr_task.take() {
            let _ = timeout(Duration::from_secs(1), task).await;
        }
        self.stderr_text
            .lock()
            .map(|text| text.trim().to_owned())
            .unwrap_or_default()
    }

    /// `Configure`, wait for `Ok`, then `Feed`.
    pub(super) async fn open(&mut self, code: &str, started: Instant) -> Result<(), ScriptError> {
        let limits = ResourceLimits::default()
            .max_memory(
                usize::try_from(self.limits.memory_mb.saturating_mul(1024 * 1024))
                    .unwrap_or(usize::MAX),
            )
            .max_feed_duration(self.limits.exec)
            .max_suspensions(self.limits.suspensions)
            // Sleeping does nothing in a program, so the budget for it is nothing.
            .max_total_sleep(Duration::ZERO);
        // Keep the worker-side clock and entropy (datetime.now() and random work without
        // suspending); time.sleep() returns at once.
        let os_policy = OsPolicy {
            sleep: SleepMode::Zero,
            ..OsPolicy::default()
        };
        let configure = pb::Configure {
            script_name: "program.py".to_owned(),
            limits: Some((&limits).into()),
            os_policy: Some((&os_policy).into()),
            protocol_version: PROTOCOL_VERSION,
            monty_version: "imperium-script".to_owned(),
            ..Default::default()
        };
        let reason = match self
            .send(pb::client_request::Kind::Configure(configure))
            .await
        {
            Err(err) => Some(format!(
                "the worker did not accept its configuration: {err}"
            )),
            Ok(()) => match self.read_event(None).await {
                Ok(event) => match event.kind {
                    Some(pb::worker_event::Kind::Ok(_)) => None,
                    Some(pb::worker_event::Kind::SessionRefused(refused)) => Some(format!(
                        "the worker refused its configuration: {}",
                        refused.message
                    )),
                    _ => {
                        Some("the worker answered its configuration with something else".to_owned())
                    }
                },
                Err(ReadFailure::Timeout | ReadFailure::Deadline) => {
                    Some("the worker did not answer its configuration".to_owned())
                }
                Err(ReadFailure::Eof | ReadFailure::Io | ReadFailure::Frame(_)) => {
                    Some("the worker exited before it was configured".to_owned())
                }
            },
        };
        if let Some(mut reason) = reason {
            #[cfg(target_os = "macos")]
            drop(self.watchdog.take());
            // A worker that exited by itself says how; anything else is killed first.
            if reason.contains("exited")
                && let Ok(Some(exit)) = timeout(Duration::from_secs(2), self.process.wait()).await
            {
                reason = format!("{reason} ({})", exit.text);
            }
            self.kill_and_wait().await;
            let stderr = self.stderr_snapshot().await;
            let reason = if stderr.is_empty() {
                reason
            } else {
                format!("{reason}: {stderr}")
            };
            return Err(ScriptError::Unavailable(reason));
        }
        self.startup = started.elapsed();

        let feed = pb::Feed {
            code: code.to_owned(),
            skip_type_check: true,
            ..Default::default()
        };
        if let Err(err) = self.send(pb::client_request::Kind::Feed(feed)).await {
            self.kill_and_wait().await;
            return Err(ScriptError::Crashed(format!(
                "could not send the program: {err}"
            )));
        }
        Ok(())
    }
}

impl ScriptProgram for ScriptRun {
    fn next_until(&mut self, deadline: Option<Instant>) -> BoxFuture<'_, ScriptEvent> {
        Box::pin(ScriptRun::next_until(self, deadline))
    }

    fn resume_value(&mut self, value: MontyObject) -> BoxFuture<'_, Result<(), ScriptError>> {
        Box::pin(ScriptRun::resume_value(self, value))
    }

    fn resume_error(&mut self, message: String) -> BoxFuture<'_, Result<(), ScriptError>> {
        Box::pin(async move { ScriptRun::resume_error(self, &message).await })
    }

    fn resume_not_found(&mut self) -> BoxFuture<'_, Result<(), ScriptError>> {
        Box::pin(ScriptRun::resume_not_found(self))
    }

    fn resume_name(&mut self, function: Option<String>) -> BoxFuture<'_, Result<(), ScriptError>> {
        Box::pin(async move { ScriptRun::resume_name(self, function.as_deref()).await })
    }

    fn finish(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(ScriptRun::finish(*self))
    }
}
