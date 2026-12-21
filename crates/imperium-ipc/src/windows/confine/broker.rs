//! The worker broker of the CAS plan's D3.
//!
//! The front, inside the AppContainer, cannot start processes. It asks this broker, which runs
//! outside the container, and which treats the front as hostile:
//!
//! - **Requests** are text lines of at most 64 bytes: `spawn`, `arm <worker>` and `kill <worker>`.
//!   Anything else (a longer line, another opcode, an extra field, a stray byte) refuses the
//!   front: [`Broker::serve`] returns [`BrokerEnd::Refused`] and closes the pipe, and the
//!   launcher then kills the server's job.
//! - **Nothing in a request names a path, an argument, a variable or a limit.** The worker's
//!   program, command line, environment and limits are the broker's own configuration.
//! - **Worker ids** are `w<counter>`. `arm` and `kill` take only an id issued for a worker that
//!   is still alive; a PID, an unknown id or an exited worker's id gets an `err` reply.
//! - **Creation.** A worker starts in the AppContainer, unable to create processes, in its own
//!   job nested in the server's, with default limits (the configured limit plus a warm-up
//!   allowance) from its first instruction, so it never runs unlimited. Its handle list holds
//!   its own pipe ends only, never the broker pipe.
//! - **`arm`** (once per worker, when the front hands it the call) sets the baseline: the CPU
//!   time used and the committed memory so far plus the configured limits, never above the
//!   defaults. A worker that is never armed keeps the defaults and has no wall clock, so a
//!   spare that spins is stopped at the default CPU limit.
//! - **Limits** are polled every 50 ms from `GetProcessTimes` (user plus kernel time, one second
//!   past the limit) and the committed memory; the job's own user-time and memory limits are the
//!   backstop. The wall clock counts from `arm`, plus one second so that the front's own limit,
//!   which counts from the call's arrival, always fires first.
//! - **Replies and events.** Each request gets one line: `ok spawn <worker> <pid> <stdin>
//!   <stdout>` (the handle values in the front), `ok arm`, `ok kill` or `err <reason>`. When a
//!   worker exits the broker sends `exit <worker> <code> <cpu|memory|wall|killed|none>`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::container::AppContainer;
use super::job::{Job, JobLimits};
use super::spawn::{
    ConfinedChild, Inheritable, SpawnSpec, committed_bytes, cpu_ticks, cpu_times, pipe_pair,
    spawn_confined,
};
use super::{os_error, raw};

/// A request is at most this many bytes, its newline included.
const MAX_REQUEST: usize = 64;
/// How often the broker reads a worker's CPU time and memory.
const POLL: Duration = Duration::from_millis(50);
/// How far past its CPU limit the poll lets a worker run (the poll, not the job, enforces it).
const CPU_GRACE: Duration = Duration::from_secs(1);
/// How far past `wall_seconds` the broker's own wall clock waits, so the front's fires first.
const WALL_GRACE: Duration = Duration::from_secs(1);
/// How far past its memory limit a worker's committed bytes may read before the poll kills it:
/// the job refuses the allocation first, so only a failed backstop gets here.
const MEMORY_SLACK: usize = 64 * 1024 * 1024;
/// ERROR_NOT_ENOUGH_QUOTA: the exit status of a process a job stopped for its CPU time.
const CPU_EXIT: u32 = 1816;
const TICKS_PER_SECOND: u64 = 10_000_000;
/// Workers alive at once. The server job's active-process limit is the real bound.
const MAX_LIVE: usize = 8;
/// Lines queued for the front. A front that stops reading fills this and is refused.
const QUEUE: usize = 64;

/// The limits of a worker's call, and the allowance that covers its start-up. The defaults of a
/// worker are the limit plus the allowance; arming sets the baseline from what it has used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerLimits {
    /// CPU seconds a call may use once armed.
    pub cpu_seconds: u32,
    /// Committed memory a call may add once armed, in MiB.
    pub memory_mib: u32,
    /// Wall-clock seconds a call may take once armed.
    pub wall_seconds: u32,
    /// CPU time the worker may use before it is armed (importing SymPy).
    pub warmup_cpu_seconds: u32,
    /// Committed memory the worker may add before it is armed.
    pub warmup_memory_mib: u32,
}

/// What a broker starts and how. All of it comes from the launcher's own command line.
#[derive(Debug)]
pub struct BrokerConfig {
    /// The AppContainer the workers run in.
    pub container: Arc<AppContainer>,
    /// The job the workers' jobs nest in (the server's), outermost.
    pub server_job: Option<Arc<Job>>,
    /// The worker's program, an absolute path, and its whole command line after it.
    pub program: PathBuf,
    /// The worker's arguments after the program.
    pub args: Vec<OsString>,
    /// The worker's whole environment.
    pub env: Vec<(OsString, OsString)>,
    /// The worker's working folder.
    pub cwd: PathBuf,
    /// The limits every worker starts with.
    pub limits: WorkerLimits,
}

/// The process the worker's pipe ends are handed to.
#[derive(Debug)]
pub struct FrontProcess(OwnedHandle);

impl FrontProcess {
    /// A handle on the front just started.
    pub fn from_child(child: &ConfinedChild) -> io::Result<FrontProcess> {
        Ok(FrontProcess(super::duplicate(child.handle(), false)?))
    }

    /// This process itself (for a test in which the test is the front).
    pub fn current() -> io::Result<FrontProcess> {
        let mut copy: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo handle of this process is valid for the call and `copy` is a valid
        // out pointer; the result is wrapped at once.
        let ok = unsafe {
            let current = GetCurrentProcess();
            DuplicateHandle(
                current,
                current,
                current,
                &mut copy,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 {
            return Err(os_error("DuplicateHandle"));
        }
        // SAFETY: DuplicateHandle succeeded, so `copy` is a new handle nothing else owns.
        Ok(FrontProcess(unsafe { OwnedHandle::from_raw_handle(copy) }))
    }

    /// Moves `handle` into the front and returns the value it has there. The broker's own copy
    /// is closed.
    fn hand_over(&self, handle: OwnedHandle) -> io::Result<usize> {
        let mut out: HANDLE = std::ptr::null_mut();
        // SAFETY: the source process is this one and the target is the front's handle, both
        // valid for the call; `handle` is a valid handle this process owns; `out` is a valid
        // out pointer (its value is meaningful in the front only, so it is never used here).
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                raw(&handle),
                raw(&self.0),
                &mut out,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 {
            return Err(os_error("DuplicateHandle (hand-over)"));
        }
        Ok(out as usize)
    }
}

/// Why [`Broker::serve`] returned.
#[derive(Debug, PartialEq, Eq)]
pub enum BrokerEnd {
    /// The front closed its end of the pipe.
    Closed,
    /// The front broke the contract; the pipe was closed on it and every worker killed.
    Refused(String),
}

/// A worker that is alive.
struct Worker {
    child: ConfinedChild,
    job: Job,
    /// Committed bytes a call may reach and CPU the call may use, as polled (user plus kernel).
    memory_limit: usize,
    cpu_stop_ticks: u64,
    /// The job's user-time limit now, in ticks.
    user_limit_ticks: i64,
    armed_at: Option<Instant>,
    killed_for: Option<&'static str>,
}

struct Shared {
    workers: BTreeMap<u64, Worker>,
    next_id: u64,
}

struct Context {
    config: BrokerConfig,
    front: FrontProcess,
    shared: Mutex<Shared>,
    out: SyncSender<String>,
    poisoned: Arc<AtomicBool>,
}

/// The broker. [`Broker::serve`] runs it on a request pipe and a reply pipe.
pub struct Broker {
    context: Arc<Context>,
    receiver: mpsc::Receiver<String>,
}

impl Broker {
    /// A broker for `config` that hands pipe ends to `front`.
    pub fn new(config: BrokerConfig, front: FrontProcess) -> Broker {
        let (out, receiver) = mpsc::sync_channel(QUEUE);
        Broker {
            context: Arc::new(Context {
                config,
                front,
                shared: Mutex::new(Shared {
                    workers: BTreeMap::new(),
                    next_id: 1,
                }),
                out,
                poisoned: Arc::new(AtomicBool::new(false)),
            }),
            receiver,
        }
    }

    /// Set when the broker had to refuse the front from its own side (the front stopped reading
    /// its replies): the launcher kills the server's job when it sees it.
    pub fn poison_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.context.poisoned)
    }

    /// Serves requests read from `reader`, writing replies and events to `writer`, until the
    /// front closes its end ([`BrokerEnd::Closed`]) or breaks the contract
    /// ([`BrokerEnd::Refused`]). Every worker is killed before it returns.
    pub fn serve<R: Read, W: Write + Send + 'static>(
        self,
        mut reader: R,
        writer: W,
    ) -> io::Result<BrokerEnd> {
        let Broker { context, receiver } = self;
        // Replies leave through their own thread, so a front that does not read cannot stall the
        // limits' poll (the queue fills instead and the front is refused).
        std::thread::Builder::new()
            .name("broker-writer".into())
            .spawn(move || write_lines(receiver, writer))?;
        let (stop, stopped) = mpsc::channel::<()>();
        let monitor = {
            let context = Arc::clone(&context);
            std::thread::Builder::new()
                .name("broker-monitor".into())
                .spawn(move || monitor(&context, &stopped))?
        };
        let end = loop {
            match read_request(&mut reader) {
                Ok(Some(request)) => match context.handle(&request) {
                    Ok(()) => {}
                    Err(reason) => break BrokerEnd::Refused(reason),
                },
                Ok(None) => break BrokerEnd::Closed,
                Err(RequestError::Refused(reason)) => break BrokerEnd::Refused(reason),
                Err(RequestError::Io) => break BrokerEnd::Closed,
            }
            if context.poisoned.load(Ordering::SeqCst) {
                break BrokerEnd::Refused("the front stopped reading its replies".into());
            }
        };
        drop(stop);
        let _ = monitor.join();
        context.kill_all();
        Ok(end)
    }
}

fn write_lines<W: Write>(lines: mpsc::Receiver<String>, mut writer: W) {
    for line in lines {
        if writer
            .write_all(line.as_bytes())
            .and_then(|()| writer.flush())
            .is_err()
        {
            return;
        }
    }
}

enum RequestError {
    Refused(String),
    Io,
}

enum Request {
    Spawn,
    Arm(u64),
    Kill(u64),
}

/// The next request line, `None` at the end of the pipe.
fn read_request<R: Read>(reader: &mut R) -> Result<Option<Request>, RequestError> {
    let mut line: Vec<u8> = Vec::with_capacity(MAX_REQUEST);
    loop {
        let mut byte = [0u8; 1];
        match reader.read(&mut byte) {
            Ok(0) => {
                return if line.is_empty() {
                    Ok(None)
                } else {
                    Err(RequestError::Refused(
                        "a request ended without a newline".into(),
                    ))
                };
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(RequestError::Io),
        }
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() >= MAX_REQUEST {
            return Err(RequestError::Refused("a request is over 64 bytes".into()));
        }
    }
    parse(&line).map(Some).map_err(RequestError::Refused)
}

/// Exactly `spawn`, `arm w<n>` or `kill w<n>`, in lower case, with single spaces.
fn parse(line: &[u8]) -> Result<Request, String> {
    let Ok(text) = std::str::from_utf8(line) else {
        return Err("a request is not text".into());
    };
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_graphic() || byte == b' ')
    {
        return Err("a request holds a stray character".into());
    }
    let mut parts = text.split(' ');
    let opcode = parts.next().unwrap_or_default();
    let argument = parts.next();
    if parts.next().is_some() {
        return Err("a request has an extra field".into());
    }
    match (opcode, argument) {
        ("spawn", None) => Ok(Request::Spawn),
        ("arm", Some(id)) => worker_id(id).map(Request::Arm),
        ("kill", Some(id)) => worker_id(id).map(Request::Kill),
        ("spawn", Some(_)) => Err("a spawn request has a field".into()),
        _ => Err("an unknown opcode".into()),
    }
}

/// `w` and 1 to 18 digits.
fn worker_id(text: &str) -> Result<u64, String> {
    let digits = text.strip_prefix('w').unwrap_or_default();
    if digits.is_empty() || digits.len() > 18 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("a worker id is `w` and digits".into());
    }
    digits
        .parse()
        .map_err(|_| "a worker id is `w` and digits".to_string())
}

impl Context {
    /// Handles one request: `Ok` when it was answered (an `err` reply included), `Err` when the
    /// front must be refused.
    fn handle(&self, request: &Request) -> Result<(), String> {
        let mut shared = self
            .shared
            .lock()
            .map_err(|_| "the broker failed".to_string())?;
        let reply = match request {
            Request::Spawn => match self.spawn(&mut shared) {
                Ok(line) => line,
                Err((code, message)) => {
                    // One line: the reply protocol is line based.
                    let message = message.replace(['\r', '\n'], " ");
                    format!("err spawn {code} {message}\n")
                }
            },
            Request::Arm(id) => match self.arm(&mut shared, *id) {
                Ok(()) => "ok arm\n".to_owned(),
                Err(reason) => format!("err {reason}\n"),
            },
            Request::Kill(id) => match shared.workers.get_mut(id) {
                Some(worker) => {
                    worker.kill("killed");
                    "ok kill\n".to_owned()
                }
                None => "err no such worker\n".to_owned(),
            },
        };
        self.out
            .try_send(reply)
            .map_err(|_| "the front stopped reading its replies".to_string())
    }

    fn spawn(&self, shared: &mut Shared) -> Result<String, (i32, String)> {
        if shared.workers.len() >= MAX_LIVE {
            return Err((-1, "too many live workers".to_owned()));
        }
        let code = |error: io::Error| (error.raw_os_error().unwrap_or(-1), error.to_string());
        let config = &self.config;
        let limits = &config.limits;
        let (stdin_read, stdin_write) = pipe_pair().map_err(code)?;
        let (stdout_read, stdout_write) = pipe_pair().map_err(code)?;
        let child_in = Inheritable::new(&stdin_read).map_err(code)?;
        let child_out = Inheritable::new(&stdout_write).map_err(code)?;
        let memory_limit = mib(limits.memory_mib + limits.warmup_memory_mib);
        let user_limit =
            i64::from(limits.cpu_seconds + limits.warmup_cpu_seconds) * TICKS_PER_SECOND as i64;
        let job = Job::create(JobLimits {
            active_processes: Some(1),
            process_memory: Some(memory_limit),
            job_memory: None,
            user_time_ticks: Some(user_limit),
            nested: config.server_job.is_some(),
        })
        .map_err(code)?;
        let mut jobs: Vec<&Job> = Vec::new();
        if let Some(server) = &config.server_job {
            jobs.push(server);
        }
        jobs.push(&job);
        let child = spawn_confined(&SpawnSpec {
            container: &config.container,
            program: &config.program,
            args: &config.args,
            env: &config.env,
            cwd: &config.cwd,
            jobs: &jobs,
            stdio: [Some(&child_in), Some(&child_out), None],
            inherit: &[],
        })
        .map_err(code)?;
        // The broker's copies of the worker's ends close, so the worker's exit ends the pipes.
        drop((child_in, child_out, stdin_read, stdout_write));
        let mut worker = Worker {
            child,
            job,
            memory_limit,
            cpu_stop_ticks: (u64::from(limits.cpu_seconds + limits.warmup_cpu_seconds)
                * TICKS_PER_SECOND)
                + CPU_GRACE.as_secs() * TICKS_PER_SECOND,
            user_limit_ticks: user_limit,
            armed_at: None,
            killed_for: None,
        };
        let handed = self.front.hand_over(stdin_write).and_then(|stdin| {
            self.front
                .hand_over(stdout_read)
                .map(|stdout| (stdin, stdout))
        });
        let Ok((stdin, stdout)) = handed else {
            worker.kill("killed");
            return Err((-2, "cannot hand the pipes to the front".to_owned()));
        };
        let id = shared.next_id;
        shared.next_id += 1;
        let line = format!("ok spawn w{id} {} {stdin} {stdout}\n", worker.child.pid());
        shared.workers.insert(id, worker);
        Ok(line)
    }

    fn arm(&self, shared: &mut Shared, id: u64) -> Result<(), &'static str> {
        let limits = &self.config.limits;
        let worker = shared.workers.get_mut(&id).ok_or("no such worker")?;
        if worker.armed_at.is_some() {
            return Err("already armed");
        }
        let (user, kernel) =
            cpu_times(worker.child.handle()).map_err(|_| "cannot read the worker")?;
        let committed =
            committed_bytes(worker.child.handle()).map_err(|_| "cannot read the worker")?;
        // The baseline: what the worker used so far plus the call's limits, never above the
        // defaults it started with.
        let user_limit = worker.user_limit_ticks.min(
            i64::try_from(user).unwrap_or(i64::MAX)
                + i64::from(limits.cpu_seconds) * TICKS_PER_SECOND as i64,
        );
        let memory_limit = worker.memory_limit.min(committed + mib(limits.memory_mib));
        let stop = (user
            + kernel
            + u64::from(limits.cpu_seconds) * TICKS_PER_SECOND
            + CPU_GRACE.as_secs() * TICKS_PER_SECOND)
            .min(worker.cpu_stop_ticks);
        worker
            .job
            .set_limits(JobLimits {
                active_processes: Some(1),
                process_memory: Some(memory_limit),
                job_memory: None,
                user_time_ticks: Some(user_limit),
                nested: false,
            })
            .map_err(|_| "cannot set the limits")?;
        worker.user_limit_ticks = user_limit;
        worker.memory_limit = memory_limit;
        worker.cpu_stop_ticks = stop;
        worker.armed_at = Some(Instant::now());
        Ok(())
    }

    fn kill_all(&self) {
        if let Ok(mut shared) = self.shared.lock() {
            for worker in shared.workers.values_mut() {
                worker.kill("killed");
            }
        }
    }

    /// One poll: report exits, stop workers over a limit.
    fn poll(&self) {
        let Ok(mut shared) = self.shared.lock() else {
            return;
        };
        let wall = Duration::from_secs(u64::from(self.config.limits.wall_seconds)) + WALL_GRACE;
        let mut gone: Vec<(u64, u32, &'static str)> = Vec::new();
        for (id, worker) in &mut shared.workers {
            match worker.child.try_wait() {
                Ok(Some(code)) => gone.push((*id, code, worker.why(code))),
                Ok(None) => worker.enforce(wall),
                Err(_) => worker.kill("killed"),
            }
        }
        for (id, code, why) in gone {
            shared.workers.remove(&id);
            if self
                .out
                .try_send(format!("exit w{id} {code} {why}\n"))
                .is_err()
            {
                self.poisoned.store(true, Ordering::SeqCst);
            }
        }
    }
}

impl Worker {
    fn kill(&mut self, why: &'static str) {
        if self.killed_for.is_none() {
            self.killed_for = Some(why);
        }
        // A failure leaves the worker alive; the job closes with the broker and the next poll
        // tries again.
        let _ = self.job.terminate(1);
    }

    /// Stops the worker when it is over a polled limit.
    fn enforce(&mut self, wall: Duration) {
        if self.killed_for.is_some() {
            return;
        }
        if cpu_ticks(self.child.handle()).is_ok_and(|ticks| ticks > self.cpu_stop_ticks) {
            self.kill("cpu");
        } else if committed_bytes(self.child.handle())
            .is_ok_and(|bytes| bytes > self.memory_limit + MEMORY_SLACK)
        {
            self.kill("memory");
        } else if self.armed_at.is_some_and(|armed| armed.elapsed() > wall) {
            self.kill("wall");
        }
    }

    /// Which limit ended a worker that has exited with `code`.
    fn why(&self, code: u32) -> &'static str {
        if let Some(why) = self.killed_for {
            return why;
        }
        if code == 0 {
            return "none";
        }
        let user = cpu_times(self.child.handle()).map_or(0, |(user, _)| user);
        if code == CPU_EXIT || i64::try_from(user).is_ok_and(|user| user >= self.user_limit_ticks) {
            return "cpu";
        }
        if self
            .job
            .peak_process_memory()
            .is_ok_and(|peak| peak + 16 * 1024 * 1024 >= self.memory_limit)
        {
            return "memory";
        }
        "none"
    }
}

fn monitor(context: &Context, stopped: &mpsc::Receiver<()>) {
    // The sender is dropped when `serve` ends, which disconnects the channel.
    while matches!(
        stopped.recv_timeout(POLL),
        Err(mpsc::RecvTimeoutError::Timeout)
    ) {
        context.poll();
    }
}

fn mib(count: u32) -> usize {
    usize::try_from(u64::from(count) * 1024 * 1024).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str) -> bool {
        parse(text.as_bytes()).is_err()
    }

    #[test]
    fn exactly_three_requests_parse() {
        assert!(matches!(parse(b"spawn"), Ok(Request::Spawn)));
        assert!(matches!(parse(b"arm w3"), Ok(Request::Arm(3))));
        assert!(matches!(parse(b"kill w12"), Ok(Request::Kill(12))));
    }

    #[test]
    fn anything_else_is_refused() {
        for text in [
            "spawn x",
            "spawn C:\\Windows\\System32\\cmd.exe",
            "spawn ",
            "SPAWN",
            "arm",
            "arm 3",
            "arm 4242",
            "arm w",
            "arm w3 w4",
            "arm  w3",
            "kill w3 ",
            "kill w3\r",
            "kill w-3",
            "kill w1234567890123456789",
            "quit",
            "",
            "spawn\tx",
        ] {
            assert!(refused(text), "{text:?}");
        }
        assert!(parse(&[b's', 0xff]).is_err());
        assert!(parse(b"spawn\0").is_err());
    }

    #[test]
    fn a_request_reads_to_the_newline_and_stops_there() {
        let mut input = std::io::Cursor::new(b"spawn\narm w1\n".to_vec());
        assert!(matches!(read_request(&mut input), Ok(Some(Request::Spawn))));
        assert!(matches!(
            read_request(&mut input),
            Ok(Some(Request::Arm(1)))
        ));
        assert!(matches!(read_request(&mut input), Ok(None)));
    }

    #[test]
    fn a_long_or_unfinished_request_is_refused() {
        let long = format!("{}\n", "a".repeat(64));
        assert!(matches!(
            read_request(&mut std::io::Cursor::new(long.into_bytes())),
            Err(RequestError::Refused(_))
        ));
        let unfinished = std::io::Cursor::new(b"spawn".to_vec());
        assert!(matches!(
            read_request(&mut { unfinished }),
            Err(RequestError::Refused(_))
        ));
        // 63 bytes and the newline (64) is the longest allowed.
        let edge = format!(
            "{}
",
            "a".repeat(63)
        );
        assert!(matches!(
            read_request(&mut std::io::Cursor::new(edge.into_bytes())),
            Err(RequestError::Refused(reason)) if reason.contains("unknown")
        ));
    }
}
