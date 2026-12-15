//! Starting the browser with its debugger on a pipe instead of a TCP port
//! (`--remote-debugging-pipe`). A port on `127.0.0.1` can be reached by every process on the
//! machine, other users' included, and whatever attaches can read the signed-in profile's
//! cookies; an inherited pipe reaches only the daemon.
//!
//! - **Linux and macOS**: Chromium reads commands from fd 3 and writes to fd 4. Two pipes are
//!   made close-on-exec, and only in the child, between `fork` and `exec`, are their browser ends
//!   placed at 3 and 4 (which clears close-on-exec for those two alone).
//! - **Windows**: there are no numbered descriptors to inherit, so the browser is told the
//!   handle values instead (`--remote-debugging-io-pipes=<read>,<write>`, which Chrome and Edge
//!   read when `--remote-debugging-pipe` is set). The handles are anonymous pipes (`CreatePipe`),
//!   which no other process can open by name, and they are never inheritable in the daemon, so no
//!   other process the daemon starts can inherit them, whatever the route (Rust's own `Command`
//!   inherits every inheritable handle). Their inheritable copies are made in a holder: the
//!   browser's program created suspended, inheriting nothing, never run. The browser is created
//!   with the holder as its parent (`PROC_THREAD_ATTRIBUTE_PARENT_PROCESS`) and
//!   `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` naming only those copies and the log file's, so it
//!   inherits exactly them; then the holder is ended (docs/05-tools-and-isolation.md).

use std::ffi::OsString;
use std::fs::File;
use std::path::Path;

use crate::cdp::Pipe;

pub(crate) use platform::Process;

/// Whether a process with this id runs: a signal of 0 (it is sent to nobody) says so on Unix. On
/// Windows no lock file names a process, so this is never asked and answers false.
pub(crate) fn process_alive(pid: u32) -> bool {
    platform::alive(pid)
}

/// The name of the program a process runs, where the system can say (Linux: `/proc`; macOS:
/// `proc_pidpath`).
pub(crate) fn process_name(pid: u32) -> Option<String> {
    platform::name(pid)
}

/// This machine's host name, where the system can say.
pub(crate) fn host_name() -> Option<String> {
    platform::host()
}

/// Starts `program` with `args` (which name `--remote-debugging-pipe`), its output going to
/// `log`, and returns the process and the daemon's ends of its debugging pipe.
pub(crate) fn spawn(
    program: &Path,
    args: &[OsString],
    log: File,
) -> std::io::Result<(Process, Pipe)> {
    // What the browser reads (its commands) and what it writes (answers and events).
    let (browser_reads, daemon_writes) = std::io::pipe()?;
    let (daemon_reads, browser_writes) = std::io::pipe()?;
    let process = platform::spawn(program, args, log, browser_reads, browser_writes)?;
    // The browser's ends were closed here once it held its own copies, so the daemon's reader
    // sees the pipe end when the browser goes.
    let pipe = Pipe::over(daemon_reads, daemon_writes)?;
    Ok((process, pipe))
}

#[cfg(unix)]
#[allow(unsafe_code)]
mod platform {
    use std::ffi::OsString;
    use std::fs::File;
    use std::io::{PipeReader, PipeWriter};
    use std::os::fd::{AsRawFd, OwnedFd, RawFd};
    use std::path::Path;
    use std::process::Stdio;

    use imperium_tools::{Ended, SpawnIo, Supervised, start_supervised};

    pub(super) fn name(pid: u32) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()
                .map(|name| name.trim().to_string())
        }
        #[cfg(target_os = "macos")]
        {
            let mut buffer = vec![0_u8; 4096];
            let pid = libc::c_int::try_from(pid).ok()?;
            // SAFETY: the buffer is writable for the length given.
            let length =
                unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
            let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
            let path = String::from_utf8_lossy(&buffer[..length]).into_owned();
            path.rsplit('/').next().map(str::to_string)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = pid;
            None
        }
    }

    pub(super) fn host() -> Option<String> {
        let mut buffer = vec![0_u8; 256];
        // SAFETY: the buffer is writable for the length given.
        let result = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        if result != 0 {
            return None;
        }
        let end = buffer.iter().position(|byte| *byte == 0)?;
        Some(String::from_utf8_lossy(&buffer[..end]).into_owned())
    }

    pub(super) fn alive(pid: u32) -> bool {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 only checks that the process exists and may be signalled.
        let result = unsafe { libc::kill(pid, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    /// The browser's process: in a cap unit (the `browser` class) when the daemon has caps for
    /// it, which stops everything it started; else the leader of a process group of its own
    /// that its helper processes share. Dropping it kills everything it started.
    pub(crate) struct Process {
        process: Supervised,
    }

    impl Process {
        /// How it exited, once it has.
        pub(crate) fn exited(&mut self) -> Option<String> {
            self.process.ended().map(|ended| match ended {
                Ended::Exited(Some(code)) => format!("exit status: {code}"),
                Ended::Exited(None) => "exit status: unknown".to_owned(),
                Ended::Limited(text) => format!("stopped: {text}"),
                Ended::Stopped => "stopped".to_owned(),
            })
        }

        pub(crate) fn id(&self) -> Option<u32> {
            self.process.id()
        }

        /// Kills the whole group (or unit), and waits up to `limit` for the leader to be gone,
        /// so what the browser held (its profile folder) is let go of when this returns.
        pub(crate) fn kill_and_wait(&mut self, limit: std::time::Duration) {
            self.kill_group();
            self.process.stop();
            let deadline = std::time::Instant::now() + limit;
            while self.exited().is_none() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }

        /// Outside a unit, the browser's helpers share its process group: a signal to it
        /// reaches them. Only while the leader has not ended (and so not been waited for), so
        /// its id still names it.
        fn kill_group(&self) {
            if self.process.in_unit() || self.process.ended().is_some() {
                return;
            }
            let Some(Ok(group)) = self.process.id().map(libc::pid_t::try_from) else {
                return;
            };
            // SAFETY: a plain signal to the process group this process leads; the leader has
            // not ended, so its id still names it.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            self.kill_group();
        }
    }

    pub(super) fn spawn(
        program: &Path,
        args: &[OsString],
        log: File,
        reads: PipeReader,
        writes: PipeWriter,
    ) -> std::io::Result<Process> {
        let reads = OwnedFd::from(reads);
        let writes = OwnedFd::from(writes);
        let (read_fd, write_fd) = (reads.as_raw_fd(), writes.as_raw_fd());
        let mut command = tokio::process::Command::new(program);
        command.args(args);
        // In a unit when the daemon has caps for the browser, else on its own. Either way the
        // browser's ends are placed at fd 3 and 4 by a hook that runs last: a unit starts
        // behind a launcher on Linux that drops hooks set on the command itself, and marks
        // every descriptor beyond stdio close-on-exec first.
        let scope = imperium_tools::CapScope::default();
        let run = imperium_tools::RunSpec::new(
            imperium_tools::CapClass::Browser,
            "the browser",
            &scope,
            None,
        );
        let io = SpawnIo::new(
            Stdio::null(),
            Stdio::from(log.try_clone()?),
            Stdio::from(log),
        )
        .after_wrap(move |command| {
            // SAFETY: the closure runs in the child between fork and exec and makes only
            // async-signal-safe calls (fcntl, dup2, close) on descriptors the caller owns,
            // which stay open until `spawn` has returned.
            unsafe {
                command.pre_exec(move || place(read_fd, write_fd));
            }
        });
        let started = start_supervised(command, run, io)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        drop((reads, writes));
        Ok(Process {
            process: started.process,
        })
    }

    /// In the child: the browser's ends at fd 3 (it reads) and fd 4 (it writes). Each is first
    /// copied above 4, so placing one cannot overwrite the other wherever they started.
    fn place(read: RawFd, write: RawFd) -> std::io::Result<()> {
        let check = |result: libc::c_int| {
            if result < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(result)
            }
        };
        // SAFETY: plain descriptor calls on descriptors the parent passed in.
        unsafe {
            let high_read = check(libc::fcntl(read, libc::F_DUPFD, 5))?;
            let high_write = check(libc::fcntl(write, libc::F_DUPFD, 5))?;
            check(libc::dup2(high_read, 3))?;
            check(libc::dup2(high_write, 4))?;
            libc::close(high_read);
            libc::close(high_write);
        }
        Ok(())
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use std::ffi::{OsStr, OsString, c_void};
    use std::fs::File;
    use std::io::{PipeReader, PipeWriter};
    use std::mem::{size_of, size_of_val};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
        InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_INFORMATION, ResumeThread,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };

    pub(super) fn alive(_pid: u32) -> bool {
        false
    }

    pub(super) fn name(_pid: u32) -> Option<String> {
        None
    }

    pub(super) fn host() -> Option<String> {
        None
    }

    /// The browser's process, in a job that ends every process in it when it is closed;
    /// dropping this ends them.
    pub(crate) struct Process {
        handle: OwnedHandle,
        pid: u32,
        /// `None` where the job could not be made or joined (the browser alone is ended).
        job: Option<OwnedHandle>,
    }

    impl Process {
        /// How it exited, once it has.
        pub(crate) fn exited(&mut self) -> Option<String> {
            let handle = self.handle.as_raw_handle();
            // SAFETY: a process handle this struct owns; a zero timeout only polls.
            if unsafe { WaitForSingleObject(handle, 0) } != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0_u32;
            // SAFETY: as above, with a valid out-pointer.
            if unsafe { GetExitCodeProcess(handle, &raw mut code) } == 0 {
                return Some("exit code unknown".into());
            }
            Some(format!("exit code {code:#x}"))
        }

        pub(crate) fn id(&self) -> Option<u32> {
            Some(self.pid)
        }

        /// Ends every process of the browser, and waits up to `limit` for the main one to be
        /// gone, so what the browser held (its profile folder) is let go of when this returns.
        pub(crate) fn kill_and_wait(&mut self, limit: std::time::Duration) {
            self.end();
            let millis = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
            // SAFETY: a process handle this struct owns.
            unsafe { WaitForSingleObject(self.handle.as_raw_handle(), millis) };
        }

        fn end(&self) {
            // SAFETY: handles this struct owns; ending what already exited fails harmlessly.
            unsafe {
                if let Some(job) = &self.job {
                    TerminateJobObject(job.as_raw_handle(), 1);
                }
                TerminateProcess(self.handle.as_raw_handle(), 1);
            }
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            self.end();
        }
    }

    pub(super) fn spawn(
        program: &Path,
        args: &[OsString],
        log: File,
        reads: PipeReader,
        writes: PipeWriter,
    ) -> std::io::Result<Process> {
        // The daemon's handles are never inheritable (`std` opens files and pipes that way), so
        // no process the daemon starts can inherit them, whatever the route.
        let reads = OwnedHandle::from(reads);
        let writes = OwnedHandle::from(writes);
        let log = OwnedHandle::from(log);
        let own: [HANDLE; 3] = [
            log.as_raw_handle(),
            reads.as_raw_handle(),
            writes.as_raw_handle(),
        ];
        // The inheritable copies live only in the holder, which starts nothing but the browser.
        let holder = Holder::start(program)?;
        let inherited: [HANDLE; 3] = [
            holder.copy(own[0])?,
            holder.copy(own[1])?,
            holder.copy(own[2])?,
        ];
        // An inherited handle has the same value in the child, so these are what it opens.
        let mut command = quote(program.as_os_str());
        command.push_str(&format!(
            " --remote-debugging-io-pipes={},{}",
            inherited[1] as usize, inherited[2] as usize
        ));
        for arg in args {
            command.push(' ');
            command.push_str(&quote(arg));
        }
        #[cfg(test)]
        tests::before_create(&own);
        let info = create(program, &command, &holder, &inherited)?;
        // SAFETY: both handles were just returned to us and are owned from here on.
        let (process, thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(info.hProcess),
                OwnedHandle::from_raw_handle(info.hThread),
            )
        };
        // In its job before it runs, so nothing it starts escapes the job.
        let job = join_job(&process);
        // SAFETY: the thread handle was just returned to us; it starts the suspended browser.
        unsafe { ResumeThread(thread.as_raw_handle()) };
        drop(thread);
        // The child holds its own copies now; ending the holder closes its copies, and the
        // daemon closes its own.
        drop(holder);
        drop((reads, writes, log));
        Ok(Process {
            handle: process,
            pid: info.dwProcessId,
            job,
        })
    }

    /// A job that ends all its processes when its handle closes, with `process` in it; `None`
    /// (with a warning) where that cannot be done.
    fn join_job(process: &OwnedHandle) -> Option<OwnedHandle> {
        // SAFETY: a new unnamed job; the handle is owned from here on.
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if raw.is_null() {
            tracing::warn!("could not make a job for the browser");
            return None;
        }
        // SAFETY: just returned to us.
        let job = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` is a valid structure of the size given, for the class named.
        let limited = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        };
        // SAFETY: both handles are open and owned here.
        let assigned =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) };
        if limited == 0 || assigned == 0 {
            tracing::warn!("could not put the browser in a job");
            return None;
        }
        Some(job)
    }

    /// The browser's stand-in parent: the browser's program, created suspended (it never runs)
    /// and inheriting nothing. The daemon copies the three handles into it as inheritable and
    /// creates the browser with it as the parent (`PROC_THREAD_ATTRIBUTE_PARENT_PROCESS`), so the
    /// browser inherits them from it. Were they inheritable in the daemon itself, even only for
    /// the moment of the browser's `CreateProcessW`, a process the daemon started meanwhile by
    /// another route (Rust's own `Command` inherits every inheritable handle) would inherit them
    /// too, and with them the debugger. Dropping it ends it, which closes its copies.
    struct Holder {
        process: OwnedHandle,
    }

    impl Holder {
        fn start(program: &Path) -> std::io::Result<Self> {
            let application = wide(program.as_os_str());
            let mut command = wide(OsStr::new(&quote(program.as_os_str())));
            let startup = STARTUPINFOW {
                cb: size_of::<STARTUPINFOW>() as u32,
                ..Default::default()
            };
            let mut info = PROCESS_INFORMATION::default();
            // SAFETY: every pointer is valid and outlives the call; `command` is writable as the
            // call requires. Nothing is inherited, and the process never runs.
            let created = unsafe {
                CreateProcessW(
                    application.as_ptr(),
                    command.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    CREATE_SUSPENDED | CREATE_NO_WINDOW,
                    ptr::null(),
                    ptr::null(),
                    &raw const startup,
                    &raw mut info,
                )
            };
            if created == 0 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: both handles were just returned to us and are owned from here on.
            let (process, thread) = unsafe {
                (
                    OwnedHandle::from_raw_handle(info.hProcess),
                    OwnedHandle::from_raw_handle(info.hThread),
                )
            };
            drop(thread);
            Ok(Self { process })
        }

        /// An inheritable copy of the daemon's `handle` in the holder; the value is the holder's.
        fn copy(&self, handle: HANDLE) -> std::io::Result<HANDLE> {
            let mut copy: HANDLE = ptr::null_mut();
            // SAFETY: `handle` is open in this process, the holder's handle has full access, and
            // `copy` is a valid out-pointer.
            let copied = unsafe {
                DuplicateHandle(
                    GetCurrentProcess(),
                    handle,
                    self.process.as_raw_handle(),
                    &raw mut copy,
                    0,
                    1,
                    DUPLICATE_SAME_ACCESS,
                )
            };
            if copied == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(copy)
        }
    }

    impl Drop for Holder {
        fn drop(&mut self) {
            let process = self.process.as_raw_handle();
            // SAFETY: a process handle this struct owns. Its handles, the copies included, are
            // closed as it ends, which the short wait lets finish.
            unsafe {
                TerminateProcess(process, 1);
                WaitForSingleObject(process, 1000);
            }
        }
    }

    /// `CreateProcessW` with `holder` as the parent, inheriting from it exactly `handles` (the
    /// log for standard output and error, then the two pipe ends), which are its values.
    fn create(
        program: &Path,
        command: &str,
        holder: &Holder,
        handles: &[HANDLE; 3],
    ) -> std::io::Result<PROCESS_INFORMATION> {
        let parent: HANDLE = holder.process.as_raw_handle();
        let mut size = 0_usize;
        // SAFETY: a size query with no list.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 2, 0, &raw mut size) };
        if size == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut list = vec![0_u64; size.div_ceil(8)];
        let list_ptr = list.as_mut_ptr().cast::<c_void>();
        // SAFETY: `list` holds `size` bytes, aligned.
        if unsafe { InitializeProcThreadAttributeList(list_ptr, 2, 0, &raw mut size) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let result = (|| {
            // SAFETY: the list was initialized for two attributes; `parent` and `handles` outlive
            // its use.
            let updated = unsafe {
                UpdateProcThreadAttribute(
                    list_ptr,
                    0,
                    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                    (&raw const parent).cast(),
                    size_of::<HANDLE>(),
                    ptr::null_mut(),
                    ptr::null(),
                ) != 0
                    && UpdateProcThreadAttribute(
                        list_ptr,
                        0,
                        PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                        handles.as_ptr().cast(),
                        size_of_val(handles),
                        ptr::null_mut(),
                        ptr::null(),
                    ) != 0
            };
            if !updated {
                return Err(std::io::Error::last_os_error());
            }
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = ptr::null_mut();
            startup.StartupInfo.hStdOutput = handles[0];
            startup.StartupInfo.hStdError = handles[0];
            startup.lpAttributeList = list_ptr;
            let application = wide(program.as_os_str());
            let mut command = wide(OsStr::new(command));
            let mut info = PROCESS_INFORMATION::default();
            // SAFETY: every pointer is valid and outlives the call; `command` is writable as the
            // call requires; the attribute list names the holder and only inheritable handles it
            // holds.
            let created = unsafe {
                CreateProcessW(
                    application.as_ptr(),
                    command.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    1,
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_SUSPENDED,
                    ptr::null(),
                    ptr::null(),
                    (&raw const startup).cast(),
                    &raw mut info,
                )
            };
            if created == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(info)
        })();
        // SAFETY: the list was initialized above and is deleted once.
        unsafe { DeleteProcThreadAttributeList(list_ptr) };
        result
    }

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Quotes one command-line argument the way the C runtime (and Chromium) parse it back.
    pub(super) fn quote(arg: &OsStr) -> String {
        let arg = arg.to_string_lossy();
        if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '"']) {
            return arg.into_owned();
        }
        let mut quoted = String::from('"');
        let mut backslashes = 0;
        for c in arg.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                    quoted.push('"');
                    backslashes = 0;
                }
                c => {
                    quoted.push_str(&"\\".repeat(backslashes));
                    quoted.push(c);
                    backslashes = 0;
                }
            }
        }
        quoted.push_str(&"\\".repeat(backslashes * 2));
        quoted.push('"');
        quoted
    }

    #[cfg(test)]
    mod tests {
        use super::quote;
        use std::cell::{Cell, RefCell};
        use std::ffi::{OsStr, OsString};
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        use std::path::PathBuf;
        use std::ptr;

        use windows_sys::Win32::Foundation::{
            CloseHandle, CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE,
        };
        use windows_sys::Win32::System::Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess,
        };

        thread_local! {
            /// Whether `before_create` starts its unrelated child (only for the test below, on
            /// its own thread; other tests launching browsers are not touched).
            static PROBING: Cell<bool> = const { Cell::new(false) };
            /// The daemon's handles it checked, and those the unrelated child also held.
            static CHECKED: Cell<usize> = const { Cell::new(0) };
            static LEAKED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
        }

        fn cmd() -> PathBuf {
            let root =
                std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
            PathBuf::from(root).join("System32").join("cmd.exe")
        }

        /// Called just before the browser's `CreateProcessW` with the daemon's handles to the
        /// browser's pipe ends and log: the moment another thread's spawn would race it. Starts
        /// an unrelated child the way the rest of the daemon does (Rust's `Command`, which
        /// inherits every inheritable handle), suspended, and records which of `handles` it
        /// holds: a handle it inherited has the same value and names the same object.
        pub(super) fn before_create(handles: &[HANDLE]) {
            if !PROBING.get() {
                return;
            }
            let mut child = std::process::Command::new(cmd())
                .args(["/c", "exit"])
                .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
                .spawn()
                .expect("the unrelated child starts");
            let process = child.as_raw_handle();
            for handle in handles {
                let mut copy: HANDLE = ptr::null_mut();
                // SAFETY: `process` is the child's handle (full access), `copy` a valid
                // out-pointer; a value the child does not hold fails harmlessly.
                let held = unsafe {
                    DuplicateHandle(
                        process,
                        *handle,
                        GetCurrentProcess(),
                        &raw mut copy,
                        0,
                        0,
                        DUPLICATE_SAME_ACCESS,
                    )
                } != 0;
                if held {
                    // SAFETY: two open handles.
                    let same = unsafe { CompareObjectHandles(copy, *handle) } != 0;
                    // SAFETY: `copy` was just made here and is closed once.
                    unsafe { CloseHandle(copy) };
                    if same {
                        LEAKED.with_borrow_mut(|leaked| leaked.push(*handle as usize));
                    }
                }
                CHECKED.set(CHECKED.get() + 1);
            }
            let _ = child.kill();
            let _ = child.wait();
        }

        #[test]
        fn a_child_started_while_the_browser_starts_inherits_none_of_its_pipe() {
            let dir = tempfile::tempdir().unwrap();
            let log = std::fs::File::create(dir.path().join("log")).unwrap();
            PROBING.set(true);
            let launched = super::super::spawn(&cmd(), &["/c".into(), "exit".into()], log);
            PROBING.set(false);
            let (process, pipe) = launched.expect("the stand-in browser starts");
            drop((process, pipe));
            assert_eq!(
                CHECKED.get(),
                3,
                "the probe did not run before the browser's start"
            );
            let leaked = LEAKED.take();
            assert!(
                leaked.is_empty(),
                "a child started meanwhile inherited the browser's pipe or log handles {leaked:?}"
            );
        }

        #[test]
        fn arguments_are_quoted_for_the_c_runtime() {
            assert_eq!(quote(OsStr::new("plain")), "plain");
            assert_eq!(quote(OsStr::new("two words")), "\"two words\"");
            assert_eq!(quote(OsStr::new(r"C:\a b\")), r#""C:\a b\\""#);
            assert_eq!(quote(OsStr::new(r#"say "hi""#)), r#""say \"hi\"""#);
            assert_eq!(quote(OsStr::new("")), "\"\"");
        }
    }
}
