//! `CreateProcessW` for a process in the AppContainer: security capabilities, a job list, the
//! child-process policy (no process creation), a handle list and an explicit environment block.

use std::ffi::OsString;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;

use windows_sys::Win32::Foundation::{FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Security::{
    ACL, GetSecurityDescriptorDacl, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
    SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_DEFAULT_DACL, TokenDefaultDacl,
};
use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
    GetProcessTimes, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    OpenProcessToken, PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};
use windows_sys::Win32::System::WindowsProgramming::PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;

use crate::windows::{Descriptor, current_user_sid};

use super::container::AppContainer;
use super::job::Job;
use super::{duplicate, environment_block, os_error, push_arg, raw, wide};

/// An anonymous pipe: `(read end, write end)`, neither inheritable.
pub fn pipe_pair() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: both out pointers are valid; the attributes are null, so the handles are not
    // inheritable; the size 0 asks for the default buffer.
    let ok = unsafe {
        CreatePipe(
            &mut read,
            &mut write,
            std::ptr::null::<SECURITY_ATTRIBUTES>(),
            0,
        )
    };
    if ok == 0 {
        return Err(os_error("CreatePipe"));
    }
    // SAFETY: CreatePipe succeeded, so both handles are new and owned by nothing else.
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    })
}

/// A copy of a handle that a child can inherit (and that only a child started with this exact
/// handle in its handle list does). Its value is the value the child sees.
#[derive(Debug)]
pub struct Inheritable(OwnedHandle);

impl Inheritable {
    /// An inheritable copy of `handle`.
    pub fn new(handle: &OwnedHandle) -> io::Result<Inheritable> {
        Ok(Inheritable(duplicate(handle, true)?))
    }

    /// The handle's value, the same in the child that inherits it.
    pub fn value(&self) -> usize {
        self.0.as_raw_handle() as usize
    }

    fn raw(&self) -> HANDLE {
        raw(&self.0)
    }
}

/// What to start.
#[derive(Debug)]
pub struct SpawnSpec<'a> {
    /// The AppContainer the process runs in.
    pub container: &'a AppContainer,
    /// The program, an absolute path.
    pub program: &'a Path,
    /// The arguments after the program's own name.
    pub args: &'a [OsString],
    /// The whole environment: nothing is inherited.
    pub env: &'a [(OsString, OsString)],
    /// The working folder, an absolute path.
    pub cwd: &'a Path,
    /// The jobs the process is put in before it runs an instruction, outermost first. The first
    /// is the job it is created in; it is then assigned to the others in order while it is still
    /// suspended, so each job becomes a child of the one before it. (A job list with several
    /// unrelated jobs is refused by `CreateProcessW` with `ERROR_NOT_SUPPORTED`. Assigning a
    /// process to another job nests that job in its current one, which Windows refuses when both
    /// jobs carry UI restrictions: only a job created `nested` (without them) can be assigned.)
    pub jobs: &'a [&'a Job],
    /// The standard input, output and error, or `None` for the null device.
    pub stdio: [Option<&'a Inheritable>; 3],
    /// Other handles the process inherits (the broker pipe for the front).
    pub inherit: &'a [&'a Inheritable],
}

/// A started process: its handle, id and what it can report. Dropping it leaves the process
/// running (its job decides its life).
#[derive(Debug)]
pub struct ConfinedChild {
    process: OwnedHandle,
    pid: u32,
}

/// The first four attributes the process starts with.
const ATTRIBUTES: u32 = 4;

/// Records `step` in the calling thread's launch trace (see [`take_spawn_trace`]); nothing in a
/// build without `test-support`.
#[cfg(feature = "test-support")]
fn note(step: &'static str) {
    TRACE.with(|trace| trace.borrow_mut().push(step));
}

/// Records nothing: the launch trace exists only with `test-support`.
#[cfg(not(feature = "test-support"))]
fn note(_step: &'static str) {}

#[cfg(feature = "test-support")]
thread_local! {
    static TRACE: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The security-relevant steps of this thread's `spawn_confined` calls since the last call, in
/// the order they ran: `create_suspended`, `restrict_default_dacl`, one `assign_job` per inner
/// job, `resume`, or `terminate` when a step failed (the process then never ran). A test pins
/// that order with it.
#[cfg(feature = "test-support")]
#[must_use]
pub fn take_spawn_trace() -> Vec<&'static str> {
    TRACE.with(|trace| std::mem::take(&mut *trace.borrow_mut()))
}

/// Starts the program in the AppContainer, detached from any console (a console would start a
/// `conhost` process, which the jobs' process limits refuse: the process would then die with
/// `STATUS_DLL_INIT_FAILED`). The environment must hold `APPDATA`, `LOCALAPPDATA`, `TEMP`, `TMP`
/// and `USERPROFILE`: an AppContainer launch fails with `ERROR_ENVVAR_NOT_FOUND` without them,
/// and rewrites `LOCALAPPDATA`, `TEMP` and `TMP` to the container's own folders under the
/// `LOCALAPPDATA` it is given.
///
/// The process starts with no capability, in `spec.jobs` from its first instruction, unable to
/// create processes, with only the handles of `spec.stdio` and `spec.inherit`, and with
/// `spec.env` as its whole environment. The order is fixed: it is created suspended in the
/// outermost job, its default access list is restricted, it is assigned to the inner jobs, and
/// only then resumed; a failure in any of those steps terminates it unrun.
pub fn spawn_confined(spec: &SpawnSpec<'_>) -> io::Result<ConfinedChild> {
    let (outermost, inner) = checked_jobs(spec)?;
    let application = wide(spec.program.as_os_str())?;
    let mut line = command_line(spec)?;
    let env = environment_block(spec.env)?;
    let cwd = wide(spec.cwd.as_os_str())?;
    let owner_only = owner_only_descriptor()?;
    let protected = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: owner_only.0,
        bInheritHandle: 0,
    };
    let handles = StdioHandles::new(spec)?;

    let jobs: Vec<HANDLE> = vec![outermost.raw()];
    let mut capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: spec.container.sid_ptr(),
        Capabilities: std::ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let mut child_policy: u32 = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    // The locals above outlive the `CreateProcessW` call inside `create_suspended`, as the
    // attribute list requires.
    let attributes =
        build_attribute_list(&mut capabilities, &jobs, &mut child_policy, &handles.listed)?;
    let suspended = create_suspended(
        &CreateInputs {
            application: &application,
            env: &env,
            cwd: &cwd,
            protected: &protected,
            stdio: &handles.stdio,
        },
        &mut line,
        attributes,
    )?;
    let child = ConfinedChild {
        process: suspended.process,
        pid: suspended.pid,
    };
    let started = start_in_jobs(&child, &suspended.thread, inner, &owner_only);
    drop(owner_only);
    if let Err(error) = started {
        note("terminate");
        let _ = child.terminate(1);
        return Err(error);
    }
    drop(suspended.thread);
    Ok(child)
}

/// The jobs of `spec`, split into the outermost (the one the process is created in) and the inner
/// ones, after refusing a program path that is not absolute and an empty job list.
fn checked_jobs<'a>(spec: &SpawnSpec<'a>) -> io::Result<(&'a Job, &'a [&'a Job])> {
    if !spec.program.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the program must be an absolute path",
        ));
    }
    match spec.jobs.split_first() {
        Some((outermost, inner)) => Ok((outermost, inner)),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a confined process needs a job",
        )),
    }
}

/// The nul-terminated command line: the program, then each argument, quoted.
fn command_line(spec: &SpawnSpec<'_>) -> io::Result<Vec<u16>> {
    let mut line: Vec<u16> = Vec::new();
    push_arg(&mut line, spec.program.as_os_str())?;
    for arg in spec.args {
        line.push(u16::from(b' '));
        push_arg(&mut line, arg)?;
    }
    line.push(0);
    Ok(line)
}

/// The descriptor for the new process and its threads: open to the launcher's user and the
/// system, and to no AppContainer. By default Windows also lets the process's own AppContainer
/// open it, so the front and every worker (one SID) could open each other with
/// `PROCESS_DUP_HANDLE` and take any handle they hold, the broker pipe among them. An
/// AppContainer is checked against the list a second time, as its own SID and `ALL APPLICATION
/// PACKAGES`, so leaving both out refuses it everything, whatever the user's entry grants. The
/// same list becomes the process's default for what it creates later (`restrict_default_dacl`):
/// its later threads most of all, which would otherwise be open to the shared AppContainer.
///
/// The front and the workers also share an owner, the launcher's user.
/// Windows lets an object's owner read and change its access list whatever the list says, unless
/// the list has an entry for `OWNER RIGHTS` (`OW`, S-1-3-4). A process in an AppContainer was
/// refused that in a test, but Microsoft does not document it, so the entry here leaves an owner
/// only the reading. The launcher keeps every right through the user's own entry.
fn owner_only_descriptor() -> io::Result<Descriptor> {
    Descriptor::from_sddl(&format!(
        "D:P(A;;RC;;;OW)(A;;GA;;;{})(A;;GA;;;SY)",
        current_user_sid()?
    ))
}

/// The handles the process starts with: its three standard handles and the handle list.
struct StdioHandles {
    /// Keeps the null device open while its handle stands in for a missing standard handle.
    _null: Option<Inheritable>,
    /// Standard input, output and error, in that order.
    stdio: Vec<HANDLE>,
    /// Every handle the process inherits (the standard ones and `spec.inherit`), sorted and
    /// without duplicates.
    listed: Vec<HANDLE>,
}

impl StdioHandles {
    /// The null device stands in for a missing standard handle, opened inheritable once here.
    fn new(spec: &SpawnSpec<'_>) -> io::Result<StdioHandles> {
        let null = if spec.stdio.iter().any(Option::is_none) {
            Some(null_device()?)
        } else {
            None
        };
        let stdio: Vec<HANDLE> = spec
            .stdio
            .iter()
            .map(|slot| match (slot, &null) {
                (Some(handle), _) => handle.raw(),
                (None, Some(null)) => null.raw(),
                (None, None) => std::ptr::null_mut(),
            })
            .collect();
        let mut listed: Vec<HANDLE> = stdio.clone();
        listed.extend(spec.inherit.iter().map(|handle| handle.raw()));
        listed.sort_by_key(|handle| *handle as usize);
        listed.dedup();
        Ok(StdioHandles {
            _null: null,
            stdio,
            listed,
        })
    }
}

/// The attribute list with its four attributes: the AppContainer, the outermost job, the
/// child-process policy and the handle list. The values behind the pointers must outlive the
/// list's use in `CreateProcessW`.
fn build_attribute_list(
    capabilities: &mut SECURITY_CAPABILITIES,
    jobs: &[HANDLE],
    child_policy: &mut u32,
    listed: &[HANDLE],
) -> io::Result<AttributeList> {
    let mut size = 0usize;
    // SAFETY: a null list with a size out pointer only asks how many bytes the list needs; the
    // call fails with ERROR_INSUFFICIENT_BUFFER by design, so its result is ignored.
    unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), ATTRIBUTES, 0, &mut size) };
    if size == 0 {
        return Err(os_error("InitializeProcThreadAttributeList (size)"));
    }
    // `usize` elements give the list the alignment it needs.
    let mut memory = vec![0usize; size.div_ceil(size_of::<usize>())];
    let list: LPPROC_THREAD_ATTRIBUTE_LIST = memory.as_mut_ptr().cast();
    // SAFETY: `list` points at `size` writable bytes, suitably aligned, that outlive every use
    // of the list (the guard below owns them and deletes the list before freeing them).
    if unsafe { InitializeProcThreadAttributeList(list, ATTRIBUTES, 0, &mut size) } == 0 {
        return Err(os_error("InitializeProcThreadAttributeList"));
    }
    let attributes = AttributeList {
        list,
        _memory: memory,
    };
    attributes.set(
        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
        std::ptr::from_mut(capabilities).cast(),
        size_of::<SECURITY_CAPABILITIES>(),
        "UpdateProcThreadAttribute (security capabilities)",
    )?;
    attributes.set(
        PROC_THREAD_ATTRIBUTE_JOB_LIST,
        jobs.as_ptr().cast(),
        std::mem::size_of_val(jobs),
        "UpdateProcThreadAttribute (job list)",
    )?;
    attributes.set(
        PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
        std::ptr::from_mut(child_policy).cast(),
        size_of::<u32>(),
        "UpdateProcThreadAttribute (child process policy)",
    )?;
    attributes.set(
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        listed.as_ptr().cast(),
        std::mem::size_of_val(listed),
        "UpdateProcThreadAttribute (handle list)",
    )?;
    Ok(attributes)
}

/// The buffers and descriptor `CreateProcessW` reads, other than the command line it may edit.
struct CreateInputs<'a> {
    /// The program, wide and nul-terminated.
    application: &'a [u16],
    /// The environment block.
    env: &'a [u16],
    /// The working folder, wide and nul-terminated.
    cwd: &'a [u16],
    /// The owner-only descriptor for the process and its threads.
    protected: &'a SECURITY_ATTRIBUTES,
    /// Standard input, output and error.
    stdio: &'a [HANDLE],
}

/// A process created suspended: its handles and id.
struct Suspended {
    process: OwnedHandle,
    thread: OwnedHandle,
    pid: u32,
}

/// Creates the process suspended, in the outermost job (the job-list attribute), and consumes
/// the attribute list once the call returns.
fn create_suspended(
    inputs: &CreateInputs<'_>,
    line: &mut [u16],
    attributes: AttributeList,
) -> io::Result<Suspended> {
    // SAFETY: an all-zero STARTUPINFOEXW is valid (integers and null pointers); the fields the
    // call reads are set below.
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = inputs.stdio[0];
    startup.StartupInfo.hStdOutput = inputs.stdio[1];
    startup.StartupInfo.hStdError = inputs.stdio[2];
    startup.lpAttributeList = attributes.list;
    // SAFETY: an all-zero PROCESS_INFORMATION is valid; the call fills it.
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the application name, command line (writable, as the API may edit it), working
    // folder and environment block are nul-terminated buffers that outlive the call; the
    // startup structure points at an initialised attribute list whose values outlive the call;
    // every handle in the list is inheritable and valid; `protected` points at a descriptor that
    // the caller keeps alive past the call (Windows copies it into the new objects). The
    // process starts in its jobs.
    let ok = unsafe {
        CreateProcessW(
            inputs.application.as_ptr(),
            line.as_mut_ptr(),
            std::ptr::from_ref(inputs.protected),
            std::ptr::from_ref(inputs.protected),
            1,
            EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT
                | DETACHED_PROCESS
                | CREATE_SUSPENDED,
            inputs.env.as_ptr().cast(),
            inputs.cwd.as_ptr(),
            std::ptr::from_ref(&startup.StartupInfo),
            &mut info,
        )
    };
    drop(attributes);
    if ok == 0 {
        return Err(os_error("CreateProcessW"));
    }
    note("create_suspended");
    // SAFETY: CreateProcessW succeeded, so both handles are new and owned by nothing else.
    Ok(unsafe {
        Suspended {
            process: OwnedHandle::from_raw_handle(info.hProcess),
            thread: OwnedHandle::from_raw_handle(info.hThread),
            pid: info.dwProcessId,
        }
    })
}

/// Restricts what the suspended `child` creates, nests it in the `inner` jobs in order and only
/// then resumes its primary `thread`. On any failure the caller terminates it unrun.
fn start_in_jobs(
    child: &ConfinedChild,
    thread: &OwnedHandle,
    inner: &[&Job],
    owner_only: &Descriptor,
) -> io::Result<()> {
    note("restrict_default_dacl");
    restrict_default_dacl(&child.process, owner_only)?;
    for job in inner {
        note("assign_job");
        // SAFETY: both handles are valid; the process is suspended and in the job before this
        // one.
        if unsafe { AssignProcessToJobObject(job.raw(), raw(&child.process)) } == 0 {
            return Err(os_error("AssignProcessToJobObject"));
        }
    }
    note("resume");
    // SAFETY: the thread handle is the new process's primary thread, owned by the caller.
    if unsafe { ResumeThread(raw(thread)) } == u32::MAX {
        return Err(os_error("ResumeThread"));
    }
    Ok(())
}

/// Sets the default access list of `process`'s token (suspended, so it has created nothing yet)
/// to the access list of `descriptor`. Windows gives that default to every object the process
/// later creates without a descriptor of its own: its later threads above all, and also events,
/// anonymous pipes and the like. The default an AppContainer token starts with grants its own
/// package SID, which the front shares with every worker, so without this a worker could open a
/// thread the front starts after launch (the broker's reply reader, a run's watcher) with
/// `THREAD_SET_CONTEXT` and run code in the front. Files are not affected: one created in a
/// folder takes the folder's inheritable entries, as in the container's own folder.
fn restrict_default_dacl(process: &OwnedHandle, descriptor: &Descriptor) -> io::Result<()> {
    let mut present = 0;
    let mut defaulted = 0;
    let mut acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: the descriptor is a live self-relative descriptor from `from_sddl`; the three out
    // pointers are valid. The ACL pointer points into the descriptor, which outlives its use.
    let ok =
        unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut acl, &mut defaulted) };
    if ok == 0 {
        return Err(os_error("GetSecurityDescriptorDacl"));
    }
    if present == 0 || acl.is_null() {
        return Err(io::Error::other("the descriptor has no access list"));
    }
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the process handle is valid with full access (CreateProcessW's own handle);
    // `token` is a valid out pointer.
    if unsafe { OpenProcessToken(raw(process), TOKEN_ADJUST_DEFAULT, &mut token) } == 0 {
        return Err(os_error("OpenProcessToken"));
    }
    // SAFETY: OpenProcessToken succeeded, so the handle is new and owned by nothing else.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let default = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
    // SAFETY: the token handle has `TOKEN_ADJUST_DEFAULT`; `default` is a live
    // `TOKEN_DEFAULT_DACL` of the size given, whose ACL is valid for the call (Windows copies it).
    let ok = unsafe {
        SetTokenInformation(
            raw(&token),
            TokenDefaultDacl,
            std::ptr::from_ref(&default).cast(),
            size_of::<TOKEN_DEFAULT_DACL>() as u32,
        )
    };
    if ok == 0 {
        return Err(os_error("SetTokenInformation (default access list)"));
    }
    Ok(())
}

/// The attribute list and the memory behind it; the list is deleted on drop, before the memory
/// is freed.
struct AttributeList {
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    _memory: Vec<usize>,
}

impl AttributeList {
    /// Sets one attribute; `value` must point at `bytes` readable bytes that outlive the
    /// `CreateProcessW` call that uses the list.
    fn set(
        &self,
        attribute: u32,
        value: *const std::ffi::c_void,
        bytes: usize,
        what: &str,
    ) -> io::Result<()> {
        // SAFETY: `self.list` is an initialised attribute list; `value` points at `bytes`
        // readable bytes of a caller local that outlives the `CreateProcessW` call, as the API
        // requires.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                self.list,
                0,
                attribute as usize,
                value,
                bytes,
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if ok == 0 { Err(os_error(what)) } else { Ok(()) }
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: the list was initialised and is deleted once; the memory behind it is still
        // alive (a field, freed after this drop).
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

/// The null device, opened inheritable for read and write.
fn null_device() -> io::Result<Inheritable> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("NUL")?;
    let owned: OwnedHandle = file.into();
    Inheritable::new(&owned)
}

impl ConfinedChild {
    /// The process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub(super) fn handle(&self) -> &OwnedHandle {
        &self.process
    }

    /// The exit code, or `None` while the process runs.
    pub fn try_wait(&self) -> io::Result<Option<u32>> {
        process_status(&self.process, Duration::ZERO)
    }

    /// Waits up to `timeout` for the process to exit and returns its exit code.
    pub fn wait_timeout(&self, timeout: Duration) -> io::Result<Option<u32>> {
        process_status(&self.process, timeout)
    }

    /// Terminates the process with `code`.
    pub fn terminate(&self, code: u32) -> io::Result<()> {
        // SAFETY: the handle is a valid process handle with terminate access for the call.
        if unsafe { TerminateProcess(raw(&self.process), code) } == 0 {
            return Err(os_error("TerminateProcess"));
        }
        Ok(())
    }

    /// User and kernel CPU time used so far, in 100 ns ticks.
    pub fn cpu_ticks(&self) -> io::Result<u64> {
        cpu_ticks(&self.process)
    }

    /// Committed (private) bytes now.
    pub fn committed_bytes(&self) -> io::Result<usize> {
        committed_bytes(&self.process)
    }
}

/// The exit code of `process` if it exits within `timeout`.
pub(super) fn process_status(process: &OwnedHandle, timeout: Duration) -> io::Result<Option<u32>> {
    let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
    // SAFETY: the handle is a valid process handle with synchronize access for the call.
    match unsafe { WaitForSingleObject(raw(process), millis) } {
        WAIT_OBJECT_0 => {
            let mut code = 0u32;
            // SAFETY: the handle is valid and `code` is a valid out pointer.
            if unsafe { GetExitCodeProcess(raw(process), &mut code) } == 0 {
                return Err(os_error("GetExitCodeProcess"));
            }
            Ok(Some(code))
        }
        WAIT_TIMEOUT => Ok(None),
        _ => Err(os_error("WaitForSingleObject")),
    }
}

/// User and kernel CPU time of `process`, in 100 ns ticks.
pub(super) fn cpu_times(process: &OwnedHandle) -> io::Result<(u64, u64)> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle is a valid process handle with query access and the four out pointers
    // are valid.
    let ok = unsafe {
        GetProcessTimes(
            raw(process),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return Err(os_error("GetProcessTimes"));
    }
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    Ok((ticks(user), ticks(kernel)))
}

/// User plus kernel CPU time of `process`, in 100 ns ticks.
pub(super) fn cpu_ticks(process: &OwnedHandle) -> io::Result<u64> {
    let (user, kernel) = cpu_times(process)?;
    Ok(user + kernel)
}

/// Committed (private) bytes of `process`.
pub(super) fn committed_bytes(process: &OwnedHandle) -> io::Result<usize> {
    // SAFETY: an all-zero value is valid (integers); `cb` is set before the call.
    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: the handle is valid with query access; the pointer and size describe one live
    // `PROCESS_MEMORY_COUNTERS_EX`, which starts with the `PROCESS_MEMORY_COUNTERS` the call
    // takes.
    let ok = unsafe {
        GetProcessMemoryInfo(
            raw(process),
            std::ptr::from_mut(&mut counters).cast(),
            counters.cb,
        )
    };
    if ok == 0 {
        return Err(os_error("GetProcessMemoryInfo"));
    }
    Ok(counters.PrivateUsage)
}

/// The access rights a confined process must not get on the front's process or threads, by name.
#[cfg(feature = "test-support")]
const PROCESS_RIGHTS: [(&str, u32); 12] = {
    use windows_sys::Win32::Storage::FileSystem::{WRITE_DAC, WRITE_OWNER};
    use windows_sys::Win32::System::Threading::{
        PROCESS_CREATE_THREAD, PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SET_INFORMATION, PROCESS_SUSPEND_RESUME, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
    };
    [
        ("dup_handle", PROCESS_DUP_HANDLE),
        ("vm_write", PROCESS_VM_WRITE),
        ("vm_read", PROCESS_VM_READ),
        ("vm_operation", PROCESS_VM_OPERATION),
        ("create_thread", PROCESS_CREATE_THREAD),
        ("set_information", PROCESS_SET_INFORMATION),
        ("suspend_resume", PROCESS_SUSPEND_RESUME),
        ("terminate", PROCESS_TERMINATE),
        ("query_limited", PROCESS_QUERY_LIMITED_INFORMATION),
        ("synchronize", PROCESS_SYNCHRONIZE),
        ("write_dac", WRITE_DAC),
        ("write_owner", WRITE_OWNER),
    ]
};

#[cfg(feature = "test-support")]
const THREAD_RIGHTS: [(&str, u32); 11] = {
    use windows_sys::Win32::Storage::FileSystem::{WRITE_DAC, WRITE_OWNER};
    use windows_sys::Win32::System::Threading::{
        THREAD_DIRECT_IMPERSONATION, THREAD_GET_CONTEXT, THREAD_IMPERSONATE,
        THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_CONTEXT, THREAD_SET_INFORMATION,
        THREAD_SUSPEND_RESUME, THREAD_SYNCHRONIZE, THREAD_TERMINATE,
    };
    [
        ("suspend_resume", THREAD_SUSPEND_RESUME),
        ("get_context", THREAD_GET_CONTEXT),
        ("set_context", THREAD_SET_CONTEXT),
        ("set_information", THREAD_SET_INFORMATION),
        ("impersonate", THREAD_IMPERSONATE),
        ("direct_impersonation", THREAD_DIRECT_IMPERSONATION),
        ("terminate", THREAD_TERMINATE),
        ("query_limited", THREAD_QUERY_LIMITED_INFORMATION),
        ("synchronize", THREAD_SYNCHRONIZE),
        ("write_dac", WRITE_DAC),
        ("write_owner", WRITE_OWNER),
    ]
};

/// The names of the rights in `rights` that `open` gets, each asked for on its own.
#[cfg(feature = "test-support")]
fn granted(rights: &[(&'static str, u32)], open: impl Fn(u32) -> HANDLE) -> Vec<&'static str> {
    use windows_sys::Win32::Foundation::CloseHandle;
    rights
        .iter()
        .filter(|(_, right)| {
            let handle = open(*right);
            if handle.is_null() {
                return false;
            }
            // SAFETY: `handle` is a live handle just opened here and not used again.
            unsafe { CloseHandle(handle) };
            true
        })
        .map(|(name, _)| *name)
        .collect()
}

/// The rights this process gets opening process `pid` (a confined worker must get none on the
/// front: `confine-probe`'s `--openprocess`).
#[cfg(feature = "test-support")]
#[must_use]
pub fn process_rights_on(pid: u32) -> Vec<&'static str> {
    use windows_sys::Win32::System::Threading::OpenProcess;
    // SAFETY: `OpenProcess` takes plain values; `granted` closes what it returns.
    granted(&PROCESS_RIGHTS, |right| unsafe {
        OpenProcess(right, 0, pid)
    })
}

/// The rights this process gets opening thread `tid` (a confined worker must get none on any
/// thread of the front, one it started after launch included: `confine-probe`'s
/// `--openthreads`).
#[cfg(feature = "test-support")]
#[must_use]
pub fn thread_rights_on(tid: u32) -> Vec<&'static str> {
    use windows_sys::Win32::System::Threading::OpenThread;
    // SAFETY: `OpenThread` takes plain values; `granted` closes what it returns.
    granted(&THREAD_RIGHTS, |right| unsafe { OpenThread(right, 0, tid) })
}

/// The calling thread's id.
#[cfg(feature = "test-support")]
#[must_use]
pub fn current_thread_id() -> u32 {
    // SAFETY: no arguments; it cannot fail.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// Whether this process can open `pid` with `PROCESS_DUP_HANDLE`: the right that would let it
/// take any handle the process holds. The confined front and its workers share one AppContainer
/// SID, so a worker must be refused this on the front (`confine-probe`'s `--openfront`).
#[cfg(feature = "test-support")]
#[must_use]
pub fn can_duplicate_handles_of(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_DUP_HANDLE};
    // SAFETY: `OpenProcess` takes plain values; a handle it returns is closed at once.
    let handle = unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: `handle` is a live handle just opened here and not used again.
    unsafe { CloseHandle(handle) };
    true
}
