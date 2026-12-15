//! Starting the terminal's process: its argv, the pseudo terminal it runs on, and its unit.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use imperium_limits::{Adopted, Caps, Class, LimitError, UnitSpec};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

#[cfg(target_os = "linux")]
use crate::DaemonRef;
#[cfg(target_os = "linux")]
use crate::supervisor;
#[cfg(unix)]
use crate::sweep;
use crate::{SpawnError, Spec, UnitRequest, spawner};

/// Puts the PTY's child in its `terminal` unit with no caps (S2), if a unit was requested.
pub(crate) fn adopt(
    request: Option<&UnitRequest>,
    pid: Option<u32>,
) -> Result<Option<Arc<Adopted>>, LimitError> {
    let Some(request) = request else {
        return Ok(None);
    };
    let pid = pid.ok_or_else(|| LimitError {
        stage: "adopt",
        message: "the terminal's process has no id".to_owned(),
    })?;
    let spec = UnitSpec {
        class: Class::Terminal,
        caps: Caps::default(),
        session: request.session.clone(),
        label: request.label.clone(),
    };
    request
        .limits
        .adopt(spec, pid)
        .map(|unit| Some(Arc::new(unit)))
}

/// Ends a child that could not be placed in its unit, and closes its pseudo console on a thread
/// of its own (closing it can block until its output is read).
pub(crate) fn abandon(
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    pid: Option<u32>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
) {
    let _ = child.kill();
    let _ = thread::Builder::new()
        .name("imperium-pty-close".into())
        .spawn(move || {
            #[cfg(unix)]
            if let Some(sid) = pid
                .and_then(|pid| i32::try_from(pid).ok())
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = sweep::sweep(sid, false);
            }
            #[cfg(not(unix))]
            let _ = pid;
            drop(reader);
            drop(writer);
            drop(master);
        });
}

/// The argv the PTY's child is started with.
pub(crate) fn launch_argv(spec: &Spec) -> Result<Vec<OsString>, SpawnError> {
    #[cfg(target_os = "linux")]
    {
        supervisor::check_host().map_err(|reason| SpawnError::MissingSyscall {
            syscall: "pidfd_open",
            reason,
        })?;
        #[cfg(feature = "test-support")]
        {
            if FORCE_MISSING_SYSCALL.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(SpawnError::MissingSyscall {
                    syscall: "pidfd_open",
                    reason: "forced by a test".into(),
                });
            }
        }
        let daemon = match spec.daemon {
            Some(daemon) => daemon,
            None => {
                let pid = std::process::id();
                let start_time = supervisor::process_start_time(pid).map_err(|error| {
                    SpawnError::Start(format!("cannot read our start time: {error}"))
                })?;
                DaemonRef { pid, start_time }
            }
        };
        let (exe, mut argv) = match &spec.supervisor {
            Some(supervisor) => (supervisor.exe.clone(), supervisor.args.clone()),
            // `/proc/self/exe` is resolved by the forked child at `exec`, to this very executable,
            // even if the file on disk was replaced or deleted since (an update).
            None => (
                PathBuf::from("/proc/self/exe"),
                vec![OsString::from(supervisor::SUBCOMMAND)],
            ),
        };
        argv.insert(0, exe.into_os_string());
        argv.push("--daemon".into());
        argv.push(format!("{}:{}", daemon.pid, daemon.start_time).into());
        if let Some(supervisor) = &spec.supervisor {
            argv.extend(supervisor.flags.iter().cloned());
        }
        argv.push("--".into());
        argv.push(spec.program.clone());
        argv.extend(spec.args.iter().cloned());
        Ok(argv)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut argv = vec![spec.program.clone()];
        argv.extend(spec.args.iter().cloned());
        Ok(argv)
    }
}

/// Makes `pidfd_open` look missing to [`Pty::spawn`] (the supervisor's own check has the
/// `--test-no-pidfd` flag). Process-wide, so only a test binary of its own should set it.
#[cfg(feature = "test-support")]
pub(crate) static FORCE_MISSING_SYSCALL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Test support: makes every later [`Pty::spawn`] on Linux fail as a host without `pidfd_open`.
#[cfg(feature = "test-support")]
pub fn force_missing_syscall(missing: bool) {
    FORCE_MISSING_SYSCALL.store(missing, std::sync::atomic::Ordering::SeqCst);
}

pub(crate) type Started = (Box<dyn MasterPty + Send>, PtyChild);

pub(crate) fn start(
    argv: Vec<OsString>,
    cwd: PathBuf,
    env: Vec<(OsString, OsString)>,
    size: PtySize,
) -> Result<Started, String> {
    let pair = native_pty_system()
        .openpty(size)
        .map_err(|error| format!("could not open a pseudo terminal: {error}"))?;
    let mut command = CommandBuilder::from_argv(argv);
    command.env_clear();
    for (key, value) in env {
        command.env(key, value);
    }
    command.cwd(cwd);
    let child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| format!("could not start the program: {error}"))?;
    // Our copy of the slave must go, or the reader never sees the end of the output.
    drop(pair.slave);
    Ok((pair.master, child))
}

#[cfg(windows)]
pub(crate) fn assign_job(child: &dyn portable_pty::Child) -> Result<win32job::Job, String> {
    let handle = child
        .as_raw_handle()
        .ok_or_else(|| "the shell has no process handle".to_owned())?;
    let mut limits = win32job::ExtendedLimitInfo::new();
    limits.limit_kill_on_job_close();
    let job = win32job::Job::create_with_limit_info(&limits)
        .map_err(|error| format!("could not create a job: {error}"))?;
    job.assign_process(handle as isize)
        .map_err(|error| format!("could not put the shell in its job: {error}"))?;
    Ok(job)
}

/// The child of a pseudo terminal.
pub(crate) type PtyChild = Box<dyn portable_pty::Child + Send + Sync>;

/// A running child with its pseudo terminal's ends, placed in its unit (or job), before any
/// thread of the terminal has started.
pub(crate) struct Launched {
    pub(crate) master: Box<dyn MasterPty + Send>,
    pub(crate) child: PtyChild,
    pub(crate) reader: Box<dyn Read + Send>,
    pub(crate) writer: Box<dyn Write + Send>,
    pub(crate) pid: Option<u32>,
    pub(crate) unit: Option<Arc<Adopted>>,
    /// The job holding the shell and its descendants, when it has no unit.
    #[cfg(windows)]
    pub(crate) job: Option<win32job::Job>,
    /// A pidfd of the supervisor, opened before anything could reap it.
    #[cfg(target_os = "linux")]
    pub(crate) pidfd: Option<rustix::fd::OwnedFd>,
}

/// Starts `spec`'s program on a new pseudo terminal and puts it in its unit.
pub(crate) fn launch(spec: Spec) -> Result<Launched, SpawnError> {
    if spec.cols == 0 || spec.rows == 0 {
        return Err(SpawnError::BadSize);
    }
    if !spec.cwd.is_dir() {
        return Err(SpawnError::NotAFolder(spec.cwd.clone()));
    }
    let argv = launch_argv(&spec)?;
    let size = PtySize {
        rows: spec.rows,
        cols: spec.cols,
        pixel_width: 0,
        pixel_height: 0,
    };
    let (cwd, env, limits) = (spec.cwd, spec.env, spec.limits);
    let (master, child) =
        spawner::run(move || start(argv, cwd, env, size))?.map_err(SpawnError::Start)?;
    let reader = master
        .try_clone_reader()
        .map_err(|error| SpawnError::Start(format!("no reader: {error}")))?;
    let writer = master
        .take_writer()
        .map_err(|error| SpawnError::Start(format!("no writer: {error}")))?;
    let pid = child.process_id();
    // Fail closed: a shell that cannot be put in its unit (or, with no unit requested, its
    // job) could not be ended reliably, so it is killed and the terminal refused.
    let unit = match adopt(limits.as_ref(), pid) {
        Ok(unit) => unit,
        Err(error) => {
            abandon(child, pid, reader, writer, master);
            return Err(error.into());
        }
    };
    #[cfg(windows)]
    let job = if unit.is_some() {
        None
    } else {
        match assign_job(child.as_ref()) {
            Ok(job) => Some(job),
            Err(reason) => {
                abandon(child, pid, reader, writer, master);
                return Err(SpawnError::Start(reason));
            }
        }
    };
    #[cfg(target_os = "linux")]
    let pidfd = pid
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(rustix::process::Pid::from_raw)
        .and_then(|pid| {
            rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).ok()
        });
    Ok(Launched {
        master,
        child,
        reader,
        writer,
        pid,
        unit,
        #[cfg(windows)]
        job,
        #[cfg(target_os = "linux")]
        pidfd,
    })
}
