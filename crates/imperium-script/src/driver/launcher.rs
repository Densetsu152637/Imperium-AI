//! Launching a worker and reading its stderr.

use super::run::ScriptRun;
use super::types::{Limits, STDERR_KEEP, ScriptError, ScriptEvent};
use crate::process::Spawned;
use crate::runner::BoxFuture;
use crate::runner::ScriptProgram;
use crate::runner::ScriptRunner;
use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Instant;
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::Semaphore;

/// Starts workers. Cheap to clone; clones share the worker slots.
#[derive(Debug, Clone)]
pub struct Launcher {
    worker: PathBuf,
    extra_args: Vec<OsString>,
    slots: Arc<Semaphore>,
    /// Test hook: the stage of the daemon-side launch to fail (Windows).
    #[cfg(feature = "test-support")]
    #[cfg_attr(not(windows), allow(dead_code))]
    forced: Option<String>,
}

impl Launcher {
    /// A launcher for the worker binary at `worker`, allowing `max_workers` at once
    /// (`script_workers`).
    pub fn new(worker: impl Into<PathBuf>, max_workers: usize) -> Self {
        Self {
            worker: worker.into(),
            extra_args: Vec::new(),
            slots: Arc::new(Semaphore::new(max_workers)),
            #[cfg(feature = "test-support")]
            forced: None,
        }
    }

    /// Extra worker arguments (test hooks).
    #[must_use]
    pub fn with_args(mut self, args: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        self.extra_args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Test hook: fails the named stage of the daemon-side launch instead of applying it (on
    /// Windows `labels`, `token`, `job`, `folder`, `pipes`, `process`, `assign` or `resume`).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_forced_failure(mut self, stage: &str) -> Self {
        self.forced = Some(stage.to_owned());
        self
    }

    /// The worker binary this launcher starts.
    #[must_use]
    pub fn worker(&self) -> &Path {
        &self.worker
    }

    /// Worker slots free right now.
    #[must_use]
    pub fn free_slots(&self) -> usize {
        self.slots.available_permits()
    }

    /// Starts a confined worker, configures it and feeds it `code`. Waits for a free slot first.
    /// Fails with [`ScriptError::Refused`] when the program names `eval` or `exec` (before any
    /// worker starts), and with [`ScriptError::Unavailable`], naming why, when the worker cannot
    /// be confined.
    pub async fn start(&self, code: &str, limits: &Limits) -> Result<ScriptRun, ScriptError> {
        crate::scan::dynamic_code(code).map_err(ScriptError::Refused)?;
        let permit = Arc::clone(&self.slots)
            .acquire_owned()
            .await
            .map_err(|_| ScriptError::Unavailable("the worker slots were closed".to_owned()))?;
        self.launch(code, limits, permit).await
    }

    /// Whether code mode can run here: starts a worker on an empty program and ends it. `Err`
    /// is the reason it cannot, naming the stage that failed.
    pub async fn check(&self) -> Result<(), String> {
        let mut run = self
            .start("pass", &Limits::default())
            .await
            .map_err(|err| err.to_string())?;
        match run.next().await {
            ScriptEvent::Done(Ok(())) => Ok(()),
            ScriptEvent::Done(Err(err)) => Err(err.to_string()),
            other => {
                run.finish().await;
                Err(format!(
                    "the worker did not run an empty program: {other:?}"
                ))
            }
        }
    }

    async fn launch(
        &self,
        code: &str,
        limits: &Limits,
        permit: OwnedSemaphorePermit,
    ) -> Result<ScriptRun, ScriptError> {
        let started = Instant::now();
        let spawned = self.spawn(limits).await.map_err(ScriptError::Unavailable)?;
        let mut run = ScriptRun::new(spawned, limits, permit);
        // Linux: the worker joins its own memory-limited cgroup before it is sent a program.
        #[cfg(target_os = "linux")]
        if let (Some(cgroups), Some(pid)) = (crate::cgroup::delegated(), run.pid())
            && let Ok(lease) = cgroups.place(pid, limits.os_memory_bytes())
        {
            run._keep.push(Box::new(lease));
        }
        // macOS: no OS memory limit, so the daemon watches the worker's physical footprint.
        #[cfg(target_os = "macos")]
        if let Some(pid) = run.pid() {
            run.watchdog = Some(crate::watchdog::Watchdog::start(
                pid,
                limits.os_memory_bytes(),
            ));
        }
        run.open(code, started).await?;
        Ok(run)
    }

    /// Unix: the worker confines itself, so it starts as a plain child.
    #[cfg(unix)]
    async fn spawn(&self, limits: &Limits) -> Result<Spawned, String> {
        crate::process::spawn(&self.worker, limits.memory_mb, &self.extra_args)
    }

    /// Windows: the daemon confines the worker as it launches it.
    #[cfg(windows)]
    async fn spawn(&self, limits: &Limits) -> Result<Spawned, String> {
        #[cfg(feature = "test-support")]
        let forced = self.forced.as_deref();
        #[cfg(not(feature = "test-support"))]
        let forced = None;
        crate::process::spawn(&self.worker, limits.memory_mb, &self.extra_args, forced).await
    }
}

impl ScriptRunner for Launcher {
    fn start<'a>(
        &'a self,
        code: &'a str,
        limits: &'a Limits,
    ) -> BoxFuture<'a, Result<Box<dyn ScriptProgram>, ScriptError>> {
        Box::pin(async move {
            let run = Launcher::start(self, code, limits).await?;
            Ok(Box::new(run) as Box<dyn ScriptProgram>)
        })
    }
}

pub(super) async fn collect_stderr(mut stderr: impl AsyncRead + Unpin, into: Arc<Mutex<String>>) {
    let mut buf = [0_u8; 512];
    loop {
        match stderr.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                if let Ok(mut text) = into.lock()
                    && text.len() < STDERR_KEEP
                {
                    text.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        }
    }
}
